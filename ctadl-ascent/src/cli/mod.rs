/*! CLI support

This module implements the CLI interface for CTADL. After parsing command line arguments, the main
rust file should be a thin wrapper on this API. The CLI is defined in terms of two key concepts,
the [`ArtifactImport`] and the [`AnalysisProject`]. An import refers to the original artifact
(outside the CTADL store) and where its code gets imported into an IR program. A project is a
collection of such programs that are analyzed together. This module understands the layout of where
all the intermediate files should be stored; the API below this should be written with those paths
as parameters.
*/

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

pub mod diff_index;
mod model_check;
mod noreturn;
pub mod stub_natives;
pub use model_check::{ModelCheckOutcome, check_models, check_programs};

use itertools::Itertools;

use crate::codegen::{CallResolutionStrategy, codegen_program};
use crate::error::{Error, ErrorContext};
use crate::facts;
use crate::facts::FlowVariable;
use crate::index_engine::{
    IndexFacts, IndexResult, source_info::IndexSourceInfo, taint_index_with_config,
};
use crate::languages::{android_intent, android_manifest, jni};
use crate::project::{AnalysisProject, ArtifactImport, ArtifactLanguage};
use crate::query_engine;
use crate::query_engine::{QueryFactsBuilder, taint_analysis};
use ctadl_import::notifications::{self, Level, Notifications};
use ctadl_ir::ssa;

/// Writes an import to the store. Re-exported here, where the command-line code calls it. The
/// matching reader, [`ctadl_import::load_import`], is public next to it, so other code can read
/// an import through the format-version check instead of working out the store layout for
/// itself.
pub use ctadl_import::save_program_info;
use ctadl_import::{SourceInfoMode, load_import};

/// Picks a front end for an artifact and imports it. Re-exported here, where the command-line
/// code calls it. The code itself lives in [`ctadl_frontends`], because choosing a front end by
/// language is not the engine's job. Keeping it in a crate below the engine is what lets a
/// program that reads only Dex build neither the engine nor the other front ends.
pub use ctadl_frontends::{ImportOptions, import_artifact};

pub fn import(import: &ArtifactImport, opts: ImportOptions<'_>) -> Result<(), Error> {
    ctadl_frontends::import_and_save(import, opts)?;
    if import.language == ArtifactLanguage::Apk {
        match android_manifest::import_from_apk(import) {
            Ok(Some(manifest)) => log::info!(
                "{}: AndroidManifest.xml: {} node(s), {} attribute(s)",
                import.artifact_path.display(),
                manifest.nodes.len(),
                manifest.attrs.len()
            ),
            Ok(None) => {}
            Err(e) => log::warn!("{}: could not decode AndroidManifest.xml: {e}", import.name),
        }
    }
    Ok(())
}

/// How to perform one index, beyond the project and the model files.
///
/// Follows [`ImportOptions`]. [`Default`] is what `ctadl index` does
/// with no flags.
#[derive(Debug, Clone, Copy)]
pub struct IndexOptions {
    /// Suppress the automatic JNI link between Java `native` stubs and their native implementations
    /// (see [`crate::languages::jni`]). Suppresses the registry with it: the registry is one of the
    /// bridge's resolution tiers, not a separate feature.
    pub no_jni_bridge: bool,
    /// Ignore the `RegisterNatives` tables recovered at import time, leaving the bridge with the
    /// `Java_…` symbol convention alone. The clean A/B for what the registry contributes, with no
    /// re-import needed -- scanning happens at import time either way.
    pub no_jni_registry: bool,
    pub strategy: CallResolutionStrategy,
    /// How [`CallResolutionStrategy::Mixed`] classifies a call site. Ignored by every other
    /// strategy, and recorded in the index config either way.
    pub call_policy: crate::codegen::CallPolicy,
    pub prune_unreachable_cfg_nodes: bool,
    /// The threads the IR passes before the index engine (SSA and its cleanups) run on.
    pub threads: usize,
    /// The threads the index engine's fixpoint runs on; see
    /// [`crate::index_engine::IndexConfig::fixpoint_threads`].
    pub fixpoint_threads: usize,
    /// How stack slots are promoted before SSA; see [`ssa::Mem2Reg`]. `None` promotes none.
    pub mem2reg: Option<ssa::Mem2Reg>,
    /// The fixpoint's wall-clock limit (`--index-timeout`); see
    /// [`crate::index_engine::IndexConfig::index_timeout`].
    pub index_timeout: Option<std::time::Duration>,
    /// The fixpoint's limit on the process's memory footprint in bytes (`--index-memory-limit`);
    /// see [`crate::index_engine::IndexConfig::index_memory_limit`].
    pub index_memory_limit: Option<u64>,
    /// Test only; see [`crate::index_engine::IndexConfig::force_partial`].
    #[doc(hidden)]
    pub force_partial: Option<usize>,
    /// The engine that runs the fixpoint (`--index-engine`); see
    /// [`crate::index_engine::IndexConfig::engine`].
    pub engine: crate::index_engine::Engine,
    /// How the fixpoint represents a fact's conditions (`--conds`); see
    /// [`crate::index_engine::IndexConfig::cond_mode`].
    pub cond_mode: crate::index_engine::CondMode,
}

impl Default for IndexOptions {
    fn default() -> Self {
        Self {
            no_jni_bridge: false,
            no_jni_registry: false,
            strategy: CallResolutionStrategy::Mixed,
            call_policy: crate::codegen::CallPolicy::default(),
            prune_unreachable_cfg_nodes: true,
            threads: 1,
            fixpoint_threads: 1,
            mem2reg: ssa::Pipeline::index_default().mem2reg,
            index_timeout: None,
            index_memory_limit: None,
            force_partial: None,
            engine: crate::index_engine::Engine::default(),
            cond_mode: crate::index_engine::CondMode::default(),
        }
    }
}

/// A merged method counts as large from this many statements on.
const LARGE_MERGED_METHOD: usize = 50;
/// Call edges into large live merged methods above which the guardrail warns. With the split
/// working, the apps measured have 0-8; with merged methods left live, an estimated 195-1,073.
const MERGED_METHOD_CALL_EDGES: usize = 300;

/// The large merged methods of R8-merged classes that the dex frontend split but could not empty:
/// a function `LC;->m(..)` beside a clone `LC$r8id<k>;->m(..)`, with a body of at least
/// [`LARGE_MERGED_METHOD`] statements. Such a method is the union of every lambda merged into
/// the class.
fn large_live_merged_methods(program: &ctadl_ir::cir::Program) -> Vec<String> {
    let size: HashMap<&str, usize> = program
        .functions
        .iter()
        .map(|f| {
            let n = f
                .blocks
                .iter_enumerated()
                .map(|(_, b)| b.statements.len())
                .sum();
            (f.name.as_str(), n)
        })
        .collect();
    let mut out: BTreeSet<String> = BTreeSet::new();
    for name in size.keys() {
        let Some(at) = name.find("$r8id") else {
            continue;
        };
        let Some(end) = name[at..].find(';') else {
            continue;
        };
        let merged = format!("{}{}", &name[..at], &name[at + end..]);
        if size
            .get(merged.as_str())
            .is_some_and(|n| *n >= LARGE_MERGED_METHOD)
        {
            out.insert(merged);
        }
    }
    out.into_iter().collect()
}

/// Warns when many calls still reach large merged methods. A call resolved by class hierarchy
/// reaches every target, so one that lands on a live merged method takes on every lambda merged
/// into its class. Pushes a [`notifications::MERGED_METHOD_CALLS`] note with the counts when
/// `live` is not empty, and a [`notifications::MERGED_METHOD_CALLS_HIGH`] warning when the calls
/// are many.
fn merged_method_guardrail(
    live: &[String],
    call: &[(facts::PackedInsnSiteId, facts::FunctionId)],
    ids: &facts::IdMap,
    notes: &mut Notifications,
) {
    if live.is_empty() {
        return;
    }
    let targets: std::collections::HashSet<facts::FunctionId> = live
        .iter()
        .filter_map(|name| ids.get_function_id(facts::Function(name.as_str().into())))
        .collect();
    let edges = call.iter().filter(|(_, t)| targets.contains(t)).count();
    log::info!(
        "merged classes guardrail: {edges} of {} call edges reach one of {} large live merged \
         methods",
        call.len(),
        live.len()
    );
    let counts = std::collections::BTreeMap::from([
        ("edges".to_string(), serde_json::json!(edges)),
        ("callEdges".to_string(), serde_json::json!(call.len())),
        ("liveMethods".to_string(), serde_json::json!(live.len())),
    ]);
    notes.push(
        &notifications::MERGED_METHOD_CALLS,
        notifications::DEFAULT_MESSAGE,
        Level::Note,
        vec![
            edges.to_string(),
            call.len().to_string(),
            live.len().to_string(),
        ],
        counts.clone(),
    );
    if edges > MERGED_METHOD_CALL_EDGES {
        log::warn!(
            "merged classes: {edges} call edges reach {} large merged methods that the class split \
             left live; each such call takes on every lambda merged into the method's class",
            live.len()
        );
        notes.push(
            &notifications::MERGED_METHOD_CALLS_HIGH,
            notifications::DEFAULT_MESSAGE,
            Level::Warning,
            vec![edges.to_string(), live.len().to_string()],
            counts,
        );
    }
}

/// What a DSL load did, said once, for whichever phase just ran.
///
/// Three things, and they answer three different questions. The *counts* are the matched
/// model heads kept for that phase — the number to look at when a model should be matching
/// and is not. The *phase warning* separates a rule that belongs to the
/// other command from one that is broken. The *dead rules* are the ones that ran and selected
/// nothing, which is the failure mode that otherwise looks exactly like a clean program.
fn report_portcullis(report: &crate::models::PortcullisReport) {
    if report.is_empty() {
        return;
    }
    let totals = report.totals();
    log::info!(
        "Portcullis: {} source, {} sink, {} propagation, {} deep read, {} bridge, {} \
         access-path, {} dispatch, {} mode head(s) kept for this phase",
        totals.sources,
        totals.sinks,
        totals.propagations,
        totals.deep_propagations,
        totals.bridges,
        totals.declared_paths,
        totals.dispatch,
        totals.modes
    );
    if let Some(warning) = report.phase_warning() {
        log::warn!("{warning}");
    }
    let dead = report.dead_rules();
    if !dead.is_empty() {
        log::warn!(
            "{} model rule(s) are live for this phase and matched nothing: {}",
            dead.len(),
            dead.join(", ")
        );
    }
}

/// The [`notifications::STACK_SLOTS_PROMOTED_FULLY`] warning for `note`, with its escape counts
/// by kind as properties.
fn push_escape_note(notes: &mut Notifications, note: &ssa::EscapeNote) {
    let counts = note
        .kinds
        .iter()
        .map(|(kind, n)| {
            let key = match kind {
                ssa::EscapeKind::CallInput => "callInput",
                ssa::EscapeKind::Copied => "copied",
                ssa::EscapeKind::FieldAccess => "fieldAccess",
                ssa::EscapeKind::Returned => "returned",
                ssa::EscapeKind::Stored => "stored",
            };
            (key.to_string(), serde_json::json!(n))
        })
        .collect();
    notes.push(
        &notifications::STACK_SLOTS_PROMOTED_FULLY,
        notifications::DEFAULT_MESSAGE,
        Level::Warning,
        vec![note.function.clone(), note.kind_names()],
        counts,
    );
}

/// The calls that are zero assignments (S10 of `docs/ir.md`), collected after the fixpoint: one
/// [`notifications::UNRESOLVED_INDIRECT_CALL`] per function with an indirect call no target
/// reached, and one [`notifications::CALL_WITHOUT_BODY`] per function called with neither a body
/// nor a model ([`crate::index_engine::IndexResult::bodiless_callees`]). Each names the smallest
/// of its examples by the printed name, so neither the order codegen emits the calls in nor the
/// order the fixpoint resolves them in can change it.
fn push_zero_assignment_notes(
    notes: &mut Notifications,
    result: &crate::index_engine::IndexResult,
    static_calls: &[(crate::facts::PackedInsnSiteId, crate::facts::FunctionId)],
    indirect_calls: &[(crate::facts::PackedInsnSiteId, crate::facts::FlowVertex)],
    declared: &std::collections::BTreeSet<crate::facts::FunctionId>,
    sites: &crate::facts::IdMap,
) {
    use std::collections::{BTreeMap, BTreeSet};
    let final_call = result.final_call(static_calls);
    let called: BTreeSet<crate::facts::PackedInsnSiteId> =
        final_call.iter().map(|(site, _)| *site).collect();
    let name = |f| crate::index_engine::func_name(Some(sites), f).to_string();
    let mut unresolved: BTreeMap<String, (usize, String)> = BTreeMap::new();
    for (site, vertex) in indirect_calls {
        if called.contains(site) {
            continue;
        }
        let caller = crate::facts::InsnSiteId::try_from(*site)
            .map(|s| name(s.func_id))
            .unwrap_or_default();
        let path = crate::index_engine::vertex_str(&vertex.0, &vertex.1);
        let (count, example) = unresolved.entry(caller).or_insert((0, path.clone()));
        *count += 1;
        if path < *example {
            *example = path;
        }
    }
    for (caller, (count, example)) in unresolved {
        notes.push(
            &notifications::UNRESOLVED_INDIRECT_CALL,
            notifications::DEFAULT_MESSAGE,
            Level::Warning,
            vec![caller, count.to_string(), example],
            [("calls".to_string(), serde_json::json!(count))]
                .into_iter()
                .collect(),
        );
    }
    let bodiless = result.bodiless_callees(&final_call, declared);
    let mut bodyless_calls: BTreeMap<String, (usize, String)> = BTreeMap::new();
    for (site, callee) in &final_call {
        if !bodiless.contains(callee) {
            continue;
        }
        let caller = crate::facts::InsnSiteId::try_from(*site)
            .map(|s| name(s.func_id))
            .unwrap_or_default();
        let (count, example) = bodyless_calls
            .entry(name(*callee))
            .or_insert((0, caller.clone()));
        *count += 1;
        if caller < *example {
            *example = caller;
        }
    }
    for (callee, (count, example)) in bodyless_calls {
        notes.push(
            &notifications::CALL_WITHOUT_BODY,
            notifications::DEFAULT_MESSAGE,
            Level::Note,
            vec![callee, count.to_string(), example],
            [("calls".to_string(), serde_json::json!(count))]
                .into_iter()
                .collect(),
        );
    }
}

/// On a run that stopped before its fixpoint, one [`notifications::INDEX_STOPPED`], by the limit
/// that stopped it, then one [`notifications::HEAVY_FUNCTION`] per function the engine found
/// heavy, most rows first. A run that reached its fixpoint adds none. A run that `force_partial`
/// stopped reports a time stop, with `timeoutSecs` 0 when it has no time limit. A heavy
/// function's relation is `points`, whose rows the engine counted.
fn push_stop_notes(notes: &mut Notifications, stats: &crate::index_engine::IndexStats) {
    use crate::index_engine::stop::StopReason;
    let profile = &stats.profile;
    if profile.reached_fixpoint {
        return;
    }
    let fixpoint_secs = format!("{:.0}", profile.fixpoint_secs);
    let reason = profile.stop_reason.unwrap_or(StopReason::Timeout);
    let (arguments, mut properties): (_, std::collections::BTreeMap<String, serde_json::Value>) =
        match reason {
            StopReason::Timeout => {
                let limit = profile.timeout_secs.unwrap_or(0);
                (
                    vec![limit.to_string(), fixpoint_secs.clone()],
                    [("timeoutSecs".to_string(), serde_json::json!(limit))].into(),
                )
            }
            StopReason::MemoryLimit => {
                let limit = profile.memory_limit_bytes.unwrap_or(0);
                let footprint = profile.stop_footprint_bytes.unwrap_or(0);
                let gib = |bytes: u64| format!("{:.1}", bytes as f64 / (1u64 << 30) as f64);
                (
                    vec![gib(limit), gib(footprint), fixpoint_secs.clone()],
                    [
                        ("memoryLimitBytes".to_string(), serde_json::json!(limit)),
                        ("footprintBytes".to_string(), serde_json::json!(footprint)),
                    ]
                    .into(),
                )
            }
        };
    properties.insert("stopReason".to_string(), serde_json::json!(reason.as_str()));
    if stats.heavy_functions.is_empty() {
        properties.insert(
            "topSharePercent".to_string(),
            serde_json::json!(stats.top_share_percent.unwrap_or(0)),
        );
    }
    notes.push(
        &notifications::INDEX_STOPPED,
        reason.as_str(),
        Level::Warning,
        arguments,
        properties,
    );
    let relation = "points";
    let total = stats.points_total;
    for heavy in &stats.heavy_functions {
        let share = (heavy.rows as u128 * 100 / total as u128) as u64;
        let model = crate::models::portcullis::migrate::skip_analysis_line(&heavy.name);
        notes.push(
            &notifications::HEAVY_FUNCTION,
            notifications::DEFAULT_MESSAGE,
            Level::Note,
            vec![
                heavy.name.clone(),
                heavy.rows.to_string(),
                total.to_string(),
                share.to_string(),
                relation.to_string(),
                fixpoint_secs.clone(),
                model.clone(),
            ],
            [
                ("function", serde_json::json!(heavy.name)),
                ("relation", serde_json::json!(relation)),
                ("rows", serde_json::json!(heavy.rows)),
                ("totalRows", serde_json::json!(total)),
                ("sharePercent", serde_json::json!(share)),
                ("model", serde_json::json!(model)),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        );
    }
}

/// One [`notifications::ALLOCATOR_BY_SHAPE`] per function `facts` found to be an allocator by
/// its shape, saying whether the models skipped its body, with the measurements as properties.
fn push_allocator_notes(
    notes: &mut Notifications,
    facts: &crate::models::portcullis::relations::ProgramFacts,
    matches: &crate::models::ProgramModelMatches,
) {
    use crate::models::portcullis::allocator::Evidence;
    for row in &facts.allocators {
        let Evidence::Shape(shape) = row.by else {
            continue;
        };
        let skipped = matches.skip_analysis.contains(&row.function);
        notes.push(
            &notifications::ALLOCATOR_BY_SHAPE,
            if skipped { "skipped" } else { "analyzed" },
            if skipped { Level::Warning } else { Level::Note },
            vec![row.function.to_string(), row.kind.name().to_string()],
            [
                ("headerAccesses", shape.header_accesses),
                ("heapGlobals", shape.heap_globals),
                ("heapStores", shape.heap_stores),
                ("callSites", shape.call_sites),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), serde_json::json!(v)))
            .collect(),
        );
    }
}

/// Refuses `--index-memory-limit` on a platform with no footprint reading to check it against,
/// from one reading taken now. [`index`] runs it before loading any import.
pub fn check_memory_limit_supported() -> Result<(), Error> {
    crate::index_engine::stop::check_memory_limit_supported(crate::index_engine::footprint_bytes())
        .map_err(|context| Error::Context {
            context,
            source: Box::new(std::io::Error::from(std::io::ErrorKind::Unsupported)),
        })
}

/// Indexes a project
/// If summary_projects is provided, loads summaries from those projects and maps them into the
/// current project. Their imports' native halves (symbol tables and `RegisterNatives` tables, never
/// their IR) also feed the JNI bridge, so a Java `native` method implemented in a library indexed
/// only in a summary project is linked to it; see [`jni`].
/// `no_default_models` suppresses the built-in per-language defaults, leaving `models` as the
/// complete set. See [`IndexOptions`] for the rest.
pub fn index(
    project: &AnalysisProject,
    summary_projects: &[String],
    models: &[std::path::PathBuf],
    no_default_models: bool,
    opts: IndexOptions,
) -> Result<(), Error> {
    let IndexOptions {
        no_jni_bridge,
        no_jni_registry,
        strategy,
        call_policy,
        prune_unreachable_cfg_nodes,
        threads,
        fixpoint_threads,
        mem2reg,
        index_timeout,
        index_memory_limit,
        force_partial,
        engine,
        cond_mode,
    } = opts;
    if index_memory_limit.is_some() {
        check_memory_limit_supported()?;
    }
    use crate::index_engine::phys_footprint_mb;
    // From here rather than from the engine, so the peak covers loading the imports too.
    crate::index_engine::watch_peak_footprint();
    log::info!(
        "indexing project '{}' from {} import(s): {}",
        project.name,
        project.imports.len(),
        project.imports.join(", ")
    );
    log::debug!("[mem cp] index() start: {:.1} MB", phys_footprint_mb());
    // Opened once, and checked before the import loop so an unusable one fails fast. The JNI
    // bridge reads their imports' native halves and `load_and_map_summaries` their summaries.
    let summary_projects: Vec<AnalysisProject> = summary_projects
        .iter()
        .map(|name| {
            let summary_project = AnalysisProject::try_load_name(name)
                .err_context(|| format!("loading summary project: {name}"))?;
            summary_project.check_index_config()?;
            Ok(summary_project)
        })
        .collect::<Result<_, Error>>()?;
    let mut facts = IndexFacts::default();
    let mut source_info = IndexSourceInfo::default();

    let portcullis_models = crate::models::PortcullisModelSet::scan(models)?;
    let mut portcullis_matcher = crate::models::PortcullisMatcher::new(
        &portcullis_models,
        crate::models::PortcullisPhase::Index,
    );
    // The source/sink heads too, though index time does not analyse them: a matched endpoint
    // in a signature's target set is what refuses a dispatch model (see
    // `codegen::CodegenVisitor::key_facts`), so codegen has to see them as each import is
    // lowered. Not reported, since `ctadl query` reports on them. The sanitizers it matches too
    // are read by nothing here: codegen reads only the endpoints, so a sanitizer refuses no
    // dispatch model.
    let mut endpoint_matcher = crate::models::PortcullisMatcher::new(
        &portcullis_models,
        crate::models::PortcullisPhase::Query,
    );
    // Every matched model, instantiated against the IR being indexed. It persists across the import
    // loop and is codegen'd after it. Matches are a function of (artifact x models files) while the
    // import cache is a pure function of the artifact, and persisting them would let `ctadl index
    // --models a.json` poison the next `ctadl index --models b.json`.
    let mut model_matches = crate::models::ProgramModelMatches::default();
    // Source/sink models are inert at index time but for that refusal; warn once rather than
    // discarding them in silence. Keyed by file: declaring an endpoint is a property of the
    // file, not of what it matched.
    let files_declaring_endpoints: BTreeSet<&std::path::PathBuf> =
        portcullis_models.endpoint_files().collect();

    // Collects both halves of every JNI boundary as the imports go by; the link itself can only
    // happen after the loop, when one `IdMap` holds every program's functions.
    let mut jni_observer = jni::JniObserver::new();
    let mut android_intent_observer = android_intent::AndroidIntentObserver::default();

    // What phase 1 of codegen did, summed over the imports: skipped bodies, the call-site
    // bucket counts, and any dispatch model a matched endpoint refused.
    let mut codegen_report = crate::codegen::CodegenReport::default();
    // Saved next to the index as `notifications.sarif`.
    let mut notes = Notifications::new();
    // A summary project's notifications reach this index through its summaries.
    for summary_project in &summary_projects {
        let dir = summary_project.index_path()?;
        let loaded = Notifications::load(&dir)
            .err_context(|| format!("loading notifications from: {}", dir.display()))?;
        notes.extend(
            loaded,
            Some(notifications::Origin::SummaryProject(&summary_project.name)),
        );
    }
    let mut live_merged_methods: Vec<String> = Vec::new();
    for import in project.iter_imports() {
        let import = import?;
        let dir = import.import_path();
        let loaded = Notifications::load(&dir)
            .err_context(|| format!("loading notifications from: {}", dir.display()))?;
        notes.extend(loaded, Some(notifications::Origin::Import(&import.name)));
        // Everything codegen records from here to the next import belongs to this one. Source
        // spans are per-import indices, so this is what keeps them resolvable afterwards.
        source_info.begin_import(&import.name);
        log::info!("'{}': loading IR", import.name);
        let mut program_info = load_import(&import, SourceInfoMode::Skip)?;
        android_intent_observer.observe_import(&program_info);
        log::debug!(
            "[mem cp] loaded IR program (before SSA/codegen): {:.1} MB",
            phys_footprint_mb()
        );
        if !no_jni_bridge {
            jni_observer.observe(
                &program_info,
                jni::SlotModel::for_language(import.language),
                jni::NativeAbi::of(&import),
            );
            if !no_jni_registry {
                // The `RegisterNatives` tables this import's library was scanned for. Read from
                // the import directory rather than from the IR: they are a sidecar, so no
                // import format version moved and every older import simply has none.
                jni_observer.observe_registry(&import)?;
            }
        }

        // Match this import while its IR is in hand, and retain only the *matches*. The index
        // and the IR are both dropped before the next import is loaded, which is what keeps
        // the memory posture streaming rather than "every import's match index resident".
        {
            let scope = crate::models::ImportScope::new(import.language, &import.name);
            let defaults = if no_default_models {
                None
            } else {
                crate::models::default_portcullis_models(Some(import.language), &program_info.vmt)?
            };
            // Only when some generator asks for it: collecting the keys is a pass over every
            // statement, and the defaults are language-selected, so this is decided per import.
            let wants_dispatch =
                portcullis_models.uses_callsig() || defaults.is_some_and(|d| d.uses_callsig());
            let dispatch_keys = wants_dispatch
                .then(|| crate::models::DispatchKeys::from_program(&program_info.program));
            let match_index = crate::models::ProgramMatchIndex::new_with_dispatch(
                &program_info,
                scope,
                dispatch_keys.as_ref(),
            );
            // One set of DSL relations for the defaults and the user's rules both, covering
            // what either reads.
            let user_rules = !portcullis_matcher.is_empty() || !endpoint_matcher.is_empty();
            let portcullis_facts = (defaults.is_some() || user_rules).then(|| {
                let mut needs = portcullis_matcher.needs();
                if let Some(defaults) = defaults {
                    needs.union(defaults.needs());
                }
                crate::models::portcullis::program_facts(&match_index, &needs)
            });
            if let (Some(defaults), Some(facts)) = (defaults, &portcullis_facts) {
                crate::models::load_default_models_from_facts(defaults, facts, &mut model_matches)?;
            }
            if let Some(facts) = &portcullis_facts {
                portcullis_matcher.observe_facts(facts, &mut model_matches);
                endpoint_matcher.observe_facts(facts, &mut model_matches);
            }
            // Every rule that can claim a mode on this import's functions has run: a mode rule
            // is satisfied within one import. So the winners are final, and a tie is an error
            // before SSA reads them.
            model_matches.check_mode_conflicts()?;
            if let Some(facts) = &portcullis_facts {
                push_allocator_notes(&mut notes, facts, &model_matches);
            }
        }

        // Delete assigned-but-never-read temporaries, then fuse single-use
        // copy temporaries, both before SSA. Together they cut the statement /
        // variable count that SSA and the datalog fact base pay for. Dead-temp
        // elimination runs first: it removes defs that coalescing can't (a dead
        // temp has no use to fuse into) and shrinks the input coalescing scans.
        // Both are no-ops on programs already in SSA form.
        log::info!(
            "'{}': preprocessing {} function(s) (SSA) and generating facts",
            import.name,
            program_info.program.functions.len()
        );
        let noreturn_modes = model_matches
            .noreturn
            .iter()
            .map(|(f, noreturn)| (f.to_string(), *noreturn))
            .collect();
        let cut = noreturn::cut_noreturn(&mut program_info.program, &noreturn_modes);
        log::info!(
            "'{}': {} function(s) inferred to never return, {} call(s) cut",
            import.name,
            cut.inferred,
            cut.cut_calls
        );
        let modes = ssa::FunctionModes {
            mem2reg: model_matches
                .mem2reg_modes
                .iter()
                .map(|(f, mode)| (f.to_string(), *mode))
                .collect(),
        };
        if let Some(report) = ssa::run_pipeline_with(
            &mut program_info.program,
            ssa::Pipeline::index_default()
                .prune(prune_unreachable_cfg_nodes)
                .mem2reg(mem2reg),
            threads,
            &modes,
        ) {
            for note in &report.notes {
                push_escape_note(&mut notes, note);
            }
        }
        log::debug!(
            "[mem cp] after SSA transform: {:.1} MB",
            phys_footprint_mb()
        );
        live_merged_methods.extend(large_live_merged_methods(&program_info.program));
        // The match block above has already contributed every `modes: ["skip-analysis"]` name
        // this import can, so codegen can drop those bodies as it goes rather than lowering
        // facts the analysis would then have to ignore.
        codegen_report.merge(codegen_program(
            program_info,
            &mut facts,
            &mut source_info,
            strategy.for_language(import.language),
            call_policy,
            &model_matches,
        ));
        log::debug!(
            "[mem cp] after codegen_program (IR dropped, facts built): {:.1} MB",
            phys_footprint_mb()
        );
    }
    // Every import has been seen, so a rule whose two components matched in two different
    // programs can be joined. Index time keeps every head but `source` and `sink`, and says how
    // many rules declared only those.
    let portcullis_report = portcullis_matcher.finish(&mut model_matches)?;
    report_portcullis(&portcullis_report);
    endpoint_matcher.finish(&mut model_matches)?;

    // Streaming matching retains only the *matches* -- one interned name plus two
    // (tag, index, path) triples per propagation -- and drops each import's match index and IR
    // with the import, so memory here stays near the per-import peak rather than the sum, even
    // when an APK brings its native libraries in as pcode sub-imports (see
    // [`ctadl_frontends::apk_native`]).
    log::debug!(
        "[mem cp] after import loop ({} propagation match(es), {} deep read match(es), {} \
         declared path(s), {} bridge(s) retained): {:.1} MB",
        model_matches.propagations.len(),
        model_matches.deep_propagations.len(),
        model_matches.declared_paths.len(),
        model_matches.resolved_bridges.len(),
        phys_footprint_mb()
    );

    merged_method_guardrail(
        &live_merged_methods,
        &facts.call,
        &source_info.sites,
        &mut notes,
    );

    // Every import's functions are interned by now, which is what the bridge needs to resolve a
    // Java `native` stub and its `Java_…` implementation to two ids in the same map.
    let jni_targets = if no_jni_bridge {
        Default::default()
    } else {
        observe_summary_natives(
            project,
            &summary_projects,
            &mut jni_observer,
            no_jni_registry,
        )?;
        jni::link(&jni_observer, &mut facts, &mut source_info).targets
    };

    report_globals(&facts, &source_info);

    let model_report = crate::codegen::model_matches::codegen_model_matches(
        &model_matches,
        &mut facts,
        &mut source_info,
    );
    let android_intent_stats = android_intent::emit_phase2_facts(&mut facts, &source_info.sites);
    log::info!(
        "models: {} summary row(s), {} left out as no output of the formal they write, {} deep \
         summary row(s), {} declared access path(s), {} function body(ies) not analyzed",
        model_report.summaries,
        model_report.not_out,
        model_report.deep_summaries,
        model_report.declared_paths,
        codegen_report.skipped_bodies
    );
    if android_intent_stats.api_functions > 0 {
        log::info!(
            "android intent api: {} function(s), {} summary row(s), {} keyed extras site(s), {} lumped extras site(s)",
            android_intent_stats.api_functions,
            android_intent_stats.api_summary_rows,
            android_intent_stats.keyed_extra_sites,
            android_intent_stats.lumped_extra_sites,
        );
    }
    let android_phase3_stats = android_intent::emit_phase3_facts(
        project,
        &android_intent_observer,
        &mut facts,
        &mut source_info,
    )?;
    if android_phase3_stats.send_sites > 0 {
        log::info!(
            "android intent linking: {} send site(s)",
            android_phase3_stats.send_sites,
        );
    }
    // Unconditionally, at info: without this line a mis-scoped dispatch model silently swallows
    // a signature and the only symptom is a missing finding. The `super` row is not comparable
    // across frontends -- the jvm frontend lowers constructors and private calls to `Super`
    // where dex lowers them to a direct call.
    let totals = codegen_report.totals();
    if totals.java_sites > 0 {
        log::info!("calls: {totals}");
        for kind in ctadl_ir::cir::call::JavaDispatch::ALL {
            let b = &codegen_report.buckets[kind.index()];
            if b.java_sites == 0 {
                log::info!("  {kind}: 0 sites");
                continue;
            }
            log::info!(
                "  {kind}: {} sites: {} modelled, {} skipped, {} CHA, {} inlined",
                b.java_sites,
                b.modelled,
                b.skipped,
                b.cha,
                b.inlined
            );
        }
    }
    if !codegen_report.refused.is_empty() {
        // A refusal is what keeps a sink inside a modelled signature's targets reachable, so it
        // is a correct outcome rather than an error -- but it is also invisible otherwise, and
        // it means the shipped policy did not cover a signature the user may think it did.
        log::info!(
            "{} dispatch model(s) refused because a matched source or sink is in the \
             signature's target set; those sites take CHA instead",
            codegen_report.refused.len()
        );
        for (key, endpoint) in &codegen_report.refused {
            log::info!("  {key}: {endpoint}");
        }
    }
    // Unconditionally, at info, even when nothing went wrong: a bridge-only generator appears on
    // no other surface, and this line is what catches the mis-paired case (wrong slot, wrong
    // path, wrong function matched) that warn-on-empty cannot.
    for stats in &model_report.bridges {
        log::info!("bridge {stats}");
    }
    if !files_declaring_endpoints.is_empty() {
        // Not "pass them to query instead": an endpoint is not analysed at index time, but it
        // *gates* the dispatch models -- a signature whose targets hold a matched sink is not
        // modelled -- so the same file belongs to both commands. `ctadl query` warns about the
        // mirror case, a file declaring index-time models.
        log::warn!(
            "{} of the given model file(s) declare source/sink models, which `ctadl index` does \
             not analyse; it does use them to refuse a dispatch model whose targets hold one, so \
             pass the same file(s) to `ctadl query` as well: {}",
            files_declaring_endpoints.len(),
            files_declaring_endpoints
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    drop(model_matches);

    // Load and map summaries from multiple projects if specified. After the link, which is what
    // interns a summary-only native target and so lets its summaries through the filter.
    let mut mapped_per_function: HashMap<facts::FunctionId, usize> = HashMap::new();
    for summary_project in &summary_projects {
        load_and_map_summaries(
            summary_project,
            &mut facts,
            &source_info,
            &mut mapped_per_function,
        )?;
    }
    report_bridged_summaries(&jni_targets, &mapped_per_function);

    let path = project.index_path()?;
    project.clear_index_config()?;
    facts.try_save(&path)?;
    inspect_index_facts(&facts, Some(&source_info.sites)).unwrap();
    // Only the (small) site IdMap is needed after saving
    let sites = source_info.sites.clone();
    source_info.try_save(&path)?;
    log::debug!(
        "[mem cp] after facts.try_save: {:.1} MB",
        phys_footprint_mb()
    );
    // The native front ends deal in pointers, and every pointer may be dereferenced, so the
    // index admits `<path>.deref` for every program path (see `compute_paths`). Decided from the
    // imports' languages, not from whether some dereference happens to survive SSA. CIL joins
    // them: `T*` fields, `ref` fields and addresses stored through a pointer are pointers held
    // in memory, whose pointee's path the index otherwise never admits.
    let deref_paths = project.iter_imports().filter_map(Result::ok).any(|import| {
        matches!(
            import.language,
            ArtifactLanguage::C | ArtifactLanguage::Pcode | ArtifactLanguage::Cil
        )
    });
    let config = crate::index_engine::IndexConfig {
        deref_paths,
        index_timeout,
        index_memory_limit,
        force_partial,
        engine,
        fixpoint_threads,
        cond_mode,
    };
    log::info!("indexing (computing the flow relation) with the {engine} engine");
    // Kept for the zero-assignment notifications, which need the calls the fixpoint resolved.
    let static_calls = facts.call.clone();
    let indirect_calls: Vec<(crate::facts::PackedInsnSiteId, crate::facts::FlowVertex)> = facts
        .callee_info
        .iter()
        .map(|(site, vertex, _)| (*site, *vertex))
        .collect();
    let declared: std::collections::BTreeSet<crate::facts::FunctionId> =
        facts.formal_param.iter().map(|(f, _, _)| *f).collect();
    let result = taint_index_with_config(facts, config, Some(&sites));
    push_zero_assignment_notes(
        &mut notes,
        &result,
        &static_calls,
        &indirect_calls,
        &declared,
        &sites,
    );
    push_stop_notes(&mut notes, &result.stats);
    if !result.intent_pair.is_empty() {
        let explicit = result
            .intent_pair
            .iter()
            .filter(|(_, _, _, kind)| *kind == crate::facts::IntentPairKind::Explicit)
            .count();
        let implicit = result.intent_pair.len() - explicit;
        log::info!(
            "android intent pairs: {} explicit, {} implicit, {} total",
            explicit,
            implicit,
            result.intent_pair.len()
        );
    }

    // Slightly ugly special case for flowy artifacts. Since they have specific assertions at index
    // time, check them here.
    for import in project.iter_imports() {
        let import = import?;
        if import.language == ArtifactLanguage::Flowy {
            crate::codegen::flowy::index_check(&import, &result, &sites)?;
        }
    }

    // `try_save` consumes the result; the index record below states how the fixpoint ended.
    let profile = &result.stats.profile;
    let (timeout_secs, memory_limit_bytes, reached_fixpoint) = (
        profile.timeout_secs,
        profile.memory_limit_bytes,
        profile.reached_fixpoint,
    );
    let stop_reason = profile.stop_reason.map(|r| r.as_str().to_string());
    let path = project.index_path()?;
    result
        .try_save(&path)
        .err_context(|| format!("saving index: {}", path.display()))?;
    let warnings = notes
        .notifications()
        .iter()
        .filter(|n| n.level == Some(serde_json::json!("warning")))
        .count();
    if warnings > 0 {
        log::warn!(
            "{warnings} warning(s) about parts of the program analyzed in a way that may miss or \
             add flows; see {}",
            path.join(notifications::NOTIFICATIONS_FILE).display()
        );
    }
    notes
        .save(&path)
        .err_context(|| format!("saving notifications: {}", path.display()))?;
    // Last, so a run that dies partway through leaves no stamp claiming the index is readable.
    project.write_index_config(
        Some(call_policy_record(
            strategy,
            &call_policy,
            &files_declaring_endpoints,
        )?),
        Some(ctadl_import::project::EngineRecord {
            deref_paths,
            mem2reg: mem2reg.map_or_else(|| "off".to_string(), |m| m.tag()),
            timeout_secs,
            memory_limit_bytes,
            reached_fixpoint,
            stop_reason,
            engine: engine.to_string(),
            conds: cond_mode.to_string(),
        }),
    )?;
    log::info!("wrote index to {}", path.display());
    Ok(())
}

/// Says what call policy the index being queried was built under.
///
/// Reported, never enforced: an index built with `--strategy cha` answers a query perfectly
/// well, it just answers a different question. The one thing that warns is the endpoint digest,
/// checked separately once the query knows which of its model files declare endpoints (see
/// [`warn_on_endpoint_digest_mismatch`]).
fn report_call_policy(
    project: &AnalysisProject,
) -> Option<ctadl_import::project::CallPolicyRecord> {
    let policy = project.index_call_policy();
    match &policy {
        Some(policy) => log::info!("index call policy: {policy}"),
        None => log::info!(
            "this index records no call policy; it was built before the policy was recorded, so \
             how it resolved calls is not known here"
        ),
    }
    policy
}

/// Warns when the sources and sinks this query is using are not the ones the index's dispatch
/// models were checked against.
///
/// A dispatch model is refused when the signature's CHA targets hold a matched source or sink,
/// so an index built against other endpoints may have modelled away a signature whose targets
/// hold one of *these* -- and the sink inside it will then never match.
fn warn_on_endpoint_digest_mismatch(
    policy: Option<&ctadl_import::project::CallPolicyRecord>,
    endpoint_files: &BTreeSet<&std::path::PathBuf>,
) -> Result<(), Error> {
    let Some(policy) = policy else {
        return Ok(());
    };
    let files: Vec<std::path::PathBuf> = endpoint_files.iter().map(|p| (*p).clone()).collect();
    if ctadl_import::project::hash_file_contents(&files)? != policy.endpoint_model_digest {
        log::warn!(
            "this index's dispatch models were checked against a different set of sources and \
             sinks; a sink inside a modelled signature's targets will not match. Re-index with \
             the same --models."
        );
    }
    Ok(())
}

/// The call policy an index was built under, for the on-disk stamp.
///
/// The flags are recorded as given even under a strategy that ignores them: what the user
/// asked for is what makes a later run reproducible, and `ctadl index` warns separately when
/// the two disagree.
fn call_policy_record(
    strategy: CallResolutionStrategy,
    policy: &crate::codegen::CallPolicy,
    endpoint_files: &BTreeSet<&std::path::PathBuf>,
) -> Result<ctadl_import::project::CallPolicyRecord, Error> {
    let files: Vec<std::path::PathBuf> = endpoint_files.iter().map(|p| (*p).clone()).collect();
    Ok(ctadl_import::project::CallPolicyRecord {
        strategy: match strategy {
            CallResolutionStrategy::Cha => "cha",
            CallResolutionStrategy::Hi => "hi",
            CallResolutionStrategy::Mixed => "mixed",
            CallResolutionStrategy::LegacyMixed => "legacy-mixed",
        }
        .to_string(),
        cha_threshold: policy.cha_threshold,
        cha_threshold_interface: policy.cha_threshold_interface,
        dispatch_models: policy.dispatch_models,
        dispatch_models_interface: policy.dispatch_models_interface,
        order: match policy.order {
            crate::codegen::DispatchOrder::ModelFirst => "model-first",
            crate::codegen::DispatchOrder::ThresholdFirst => "threshold-first",
        }
        .to_string(),
        endpoint_model_digest: ctadl_import::project::hash_file_contents(&files)?,
    })
}

/// What [`query`] concluded about the run as a whole, mirroring
/// `invocation.executionSuccessful` in the SARIF it just wrote. `false` means an
/// `error`-level notification was emitted — the query was vacuous — and per SARIF §3.58.6
/// the process should exit non-zero, *after* the SARIF file has been written.
#[derive(Debug, Clone, Copy)]
pub struct QueryStatus {
    pub execution_successful: bool,
    /// True when there was no index and the run reported on the model files alone. The SARIF
    /// says so in `CTADL0008`; this is so the caller can say it on the terminal too.
    pub model_check_only: bool,
    /// The reported paths the path check rejected ([`query_checking_paths`]); 0 when it did not
    /// run.
    pub paths_rejected: usize,
}

/// The sanitizer rules that cut nothing, each with the first reason that holds
/// ([`query_engine::sanitizer_rule_reason`]), in (file, rule) order. `rules` names the
/// sanitizers each rule emitted, and `bodiless` the callees with no body and no model
/// ([`IndexResult::bodiless_callees`]). Only the callees of the sites are tested for a model
/// that writes past their arguments, and only when there is a site.
fn sanitizers_without_site(
    built: &query_engine::BuiltSanitizers,
    rules: &BTreeMap<(std::path::PathBuf, usize), Vec<crate::models::matches::SanitizerMatch>>,
    bodiless: &BTreeSet<facts::FunctionId>,
    ids: &facts::IdMap,
) -> Vec<query_engine::formatter::SanitizerWithoutSite> {
    let callees: BTreeSet<facts::FunctionId> = built
        .site_callees
        .iter()
        .flat_map(|(_, callees)| callees.iter().copied())
        .collect();
    let kinds: HashMap<facts::FunctionId, query_engine::SiteCallee> = callees
        .iter()
        .map(|callee| {
            let name = crate::index_engine::func_name(Some(ids), *callee);
            let kind = query_engine::SiteCallee {
                writes_past_arguments: android_intent::is_rewritten_extras_call(name),
                bodiless: bodiless.contains(callee),
            };
            (*callee, kind)
        })
        .collect();
    let site_callees: HashMap<_, &[facts::FunctionId]> = built
        .site_callees
        .iter()
        .map(|(sanitizer, callees)| (*sanitizer, callees.as_slice()))
        .collect();
    let mut skipped: HashMap<_, Vec<query_engine::SkipReason>> = HashMap::new();
    for (sanitizer, _, reason) in &built.skipped {
        skipped.entry(*sanitizer).or_default().push(*reason);
    }
    rules
        .iter()
        .filter_map(|((file, generator), sanitizers)| {
            let callees: Vec<query_engine::SiteCallee> = sanitizers
                .iter()
                .filter_map(|s| site_callees.get(s))
                .flat_map(|callees| callees.iter().map(|c| kinds[c]))
                .collect();
            let skipped: Vec<query_engine::SkipReason> = sanitizers
                .iter()
                .filter_map(|s| skipped.get(s))
                .flatten()
                .copied()
                .collect();
            let reason = query_engine::sanitizer_rule_reason(&callees, &skipped)?;
            Some(query_engine::formatter::SanitizerWithoutSite {
                file: file.clone(),
                generator: *generator,
                reason,
            })
        })
        .collect()
}

/// The source, sink and sanitizer ports of `models` that name a field on none of `paths`, the
/// index's access paths, one per (file, rule, head kind, field), in that order. Each is listed
/// with the fields of `paths` a Dex or JVM front end spells for the same member name,
/// `<Lcls;->name:type>`.
///
/// One pass over the segments of `paths`, and none when no port names a field.
fn port_fields_off_index(
    models: &crate::models::PortcullisModelSet,
    paths: &[(facts::Path,)],
) -> Vec<query_engine::formatter::PortFieldOffIndex> {
    use crate::models::portcullis::ast::HeadKind;
    use ctadl_ir::cir::PathSegment;

    let mut ports = BTreeSet::new();
    for file in &models.files {
        for (rule, r) in file.program.rules.iter().enumerate() {
            for head in &r.heads {
                let (kind, port) = match &head.kind {
                    HeadKind::Source { port, .. } => ("source", port),
                    HeadKind::Sink { port, .. } => ("sink", port),
                    HeadKind::Sanitizer { port } => ("sanitizer", port),
                    _ => continue,
                };
                for segment in &port.port.path {
                    if let PathSegment::Field(name) = segment {
                        ports.insert((&file.path, file.label(rule), kind, name.to_string()));
                    }
                }
            }
        }
    }
    if ports.is_empty() {
        return Vec::new();
    }
    let mut missing: HashMap<String, Vec<String>> = ports
        .iter()
        .map(|(.., f)| (f.clone(), Vec::new()))
        .collect();
    let mut seen = std::collections::HashSet::new();
    for (path,) in paths {
        for segment in path.iter() {
            let PathSegment::Field(name) = segment else {
                continue;
            };
            if !seen.insert(name.clone()) {
                continue;
            }
            missing.remove(&**name);
            let member = name
                .split_once("->")
                .and_then(|(_, rest)| rest.split_once(':'))
                .map(|(member, _)| member);
            if let Some(fields) = member.and_then(|m| missing.get_mut(m)) {
                fields.push(name.to_string());
            }
        }
    }
    ports
        .into_iter()
        .filter_map(|(file, generator, head, field)| {
            let mut suggestions = missing.get(&field)?.clone();
            suggestions.sort();
            Some(query_engine::formatter::PortFieldOffIndex {
                file: file.clone(),
                generator,
                head,
                field,
                suggestions,
            })
        })
        .collect()
}

/// Runs a taint query and formats the results as SARIF.
///
/// Taint results are computed in memory and handed straight to the formatter; they are
/// not persisted. The SARIF reports the source -> sink paths and the matched endpoints (see
/// [`query_engine::formatter`]). It is written to `output`, compact unless `pretty`.
///
/// # Without an index
///
/// Model matching is decided per import and only half of it needs an index (see
/// [`model_check`]). So when the project has not been indexed -- or is *being* indexed, since
/// the version stamp is written last -- and model files were given, this reports what those
/// files match in the imported programs rather than failing outright. The SARIF is the ordinary
/// one, carrying the same notifications and saying in `CTADL0008` what it could not determine;
/// the run is still a failure, because the query asked for could not be answered.
pub fn query(
    project: &AnalysisProject,
    models: &[std::path::PathBuf],
    output: &Path,
    dump_taint_graph: Option<&Path>,
    pretty: bool,
) -> Result<QueryStatus, Error> {
    query_checking_paths(project, models, output, dump_taint_graph, pretty, false)
}

/// [`query`], and with `check_paths`, the path check after it: every path the query reports is
/// replayed in the path oracle's graph of the same facts and must be a consistent path of the
/// index ([`check_reported_paths`]). The rejected paths are counted in
/// [`QueryStatus::paths_rejected`], each logged with why. A debugging aid (`ctadl query
/// --check-paths`, hidden): it costs a second, naive graph of the facts.
pub fn query_checking_paths(
    project: &AnalysisProject,
    models: &[std::path::PathBuf],
    output: &Path,
    dump_taint_graph: Option<&Path>,
    pretty: bool,
    check_paths: bool,
) -> Result<QueryStatus, Error> {
    let start_time_utc = query_engine::formatter::utc_timestamp();
    log::info!("querying project '{}'", project.name);
    if !project.has_index() {
        if models.is_empty() {
            return Err(Error::from(ctadl_import::Error::MissingIndex {
                project: project.name.clone(),
            }));
        }
        return query_model_check(project, models, output, pretty, start_time_utc);
    }
    // Before touching a table: the parquet decoders panic on an encoding they cannot read, and
    // this is what turns that into an actionable "re-run `ctadl index`".
    project.check_index_config()?;
    let indexed_policy = report_call_policy(project);
    let index_path = project.index_path()?;
    let ids = facts::IdMap::try_load(&index_path)
        .err_context(|| format!("loading IdMap from index: {}", index_path.display()))?;
    // Load the index tables once; they seed the query and are reused to format the results.
    let index_facts = IndexFacts::try_load(&index_path)
        .err_context(|| format!("loading index facts from: {}", index_path.display()))?;
    let mut index_result = IndexResult::try_load(&index_path)
        .err_context(|| format!("loading index result from: {}", index_path.display()))?;
    let final_call = index_result.final_call(&index_facts.call);

    // Assembled alongside the query itself and handed to the SARIF writer, which turns it
    // into `run.invocations[0]`. See `formatter::QueryDiagnostics`.
    let mut diagnostics = query_engine::formatter::QueryDiagnostics {
        command_line: ctadl_import::sarif::command_line(),
        arguments: ctadl_import::sarif::arguments(),
        start_time_utc,
        index_notifications: Notifications::load(&index_path)
            .err_context(|| format!("loading notifications from: {}", index_path.display()))?,
        ..Default::default()
    };

    let facts = {
        // One accumulator across every (import x model file) pair. Endpoints carry their own
        // `facts::Path`, so accumulation is an append and there is nothing to renumber.
        let mut model_matches = crate::models::ProgramModelMatches::default();
        let portcullis_models = crate::models::PortcullisModelSet::scan(models)?;
        let query = portcullis_models.query_spec()?;
        // The callees with no body and no model, by the test `CTADL0111` uses: an absorbing
        // query's taint can end at one, and a sanitizer rule whose callees are all such cuts
        // nothing. The declared functions are the index's, not the formals query-time endpoints
        // add below.
        let absorbing = query.target == crate::models::portcullis::ast::Target::Absorbing;
        let mut bodiless: BTreeSet<facts::FunctionId> =
            if absorbing || portcullis_models.declares_sanitizer() {
                let declared: BTreeSet<facts::FunctionId> = index_facts
                    .formal_param
                    .iter()
                    .map(|(f, _, _)| *f)
                    .collect();
                index_result.bodiless_callees(&final_call, &declared)
            } else {
                BTreeSet::new()
            };
        if absorbing {
            diagnostics.bodiless_calls = final_call
                .iter()
                .filter(|(_, callee)| bodiless.contains(callee))
                .count();
        }
        diagnostics.target = query.target;
        // Nothing after this reads them.
        drop(std::mem::take(&mut index_result.summary));
        drop(std::mem::take(&mut index_result.deep_summary));
        drop(std::mem::take(&mut index_result.external_function));
        let mut portcullis_matcher = crate::models::PortcullisMatcher::new(
            &portcullis_models,
            crate::models::PortcullisPhase::Query,
        );
        // Which files declare endpoints, by the same test `ctadl index` applies, so the two
        // digests are over the same thing.
        let files_declaring_endpoints: BTreeSet<&std::path::PathBuf> =
            portcullis_models.endpoint_files().collect();
        if !models.is_empty() {
            for import in project.iter_imports() {
                let import = import?;
                let program_info = load_import(&import, SourceInfoMode::Skip)?;
                let match_index = crate::models::ProgramMatchIndex::new(
                    &program_info,
                    crate::models::ImportScope::new(import.language, &import.name),
                );
                portcullis_matcher.observe_import(&match_index, &mut model_matches);
            }
        }
        // Query time keeps the source/sink heads. The rules whose heads are all index-time are
        // counted and reported, so a query that drops a propagation says so rather than
        // looking exactly like one whose models did nothing.
        let portcullis_report = portcullis_matcher.finish(&mut model_matches)?;
        report_portcullis(&portcullis_report);
        // Re-keyed by file (see [`crate::models::portcullis_endpoint_stats`]).
        for file in &portcullis_report.files {
            for ((rule, direction), stats) in crate::models::portcullis_endpoint_stats(file) {
                diagnostics
                    .generator_stats
                    .entry((file.path.clone(), rule, direction))
                    .or_default()
                    .merge(&stats);
            }
            for (rule, stats) in crate::models::portcullis_sanitizer_stats(file) {
                diagnostics
                    .sanitizer_stats
                    .entry((file.path.clone(), rule))
                    .or_default()
                    .merge(&stats);
            }
        }
        let mut sanitizer_rules: BTreeMap<(std::path::PathBuf, usize), Vec<_>> = BTreeMap::new();
        for file in &portcullis_report.files {
            for (rule, sanitizer) in &file.sanitizers {
                sanitizer_rules
                    .entry((file.path.clone(), *rule))
                    .or_default()
                    .push(*sanitizer);
            }
        }
        log::debug!(
            "[mem cp] after query model accumulation ({} endpoint match(es), {} propagation \
             match(es) and {} deep read match(es) ignored): {:.1} MB",
            model_matches.endpoints.len(),
            model_matches.propagations.len(),
            model_matches.deep_propagations.len(),
            crate::index_engine::phys_footprint_mb()
        );
        warn_on_endpoint_digest_mismatch(indexed_policy.as_ref(), &files_declaring_endpoints)?;
        let mut builder = QueryFactsBuilder::default();
        let mut endpoints = Vec::new();
        // Slightly ugly special case for flowy artifacts. Since the query is built in, take it
        // into account here
        for import in project.iter_imports() {
            let import = import?;
            if import.language == ArtifactLanguage::Flowy {
                let eps = crate::codegen::flowy::get_endpoints(&import, &ids, &final_call)?;
                endpoints.extend(eps);
            }
        }
        // Flowy endpoints are already resolved, so they count as both declared and matched:
        // a flowy-only run configures endpoints without any `-m` and must not be reported
        // as having configured none.
        let flowy_sources = endpoints
            .iter()
            .filter(|(ep,)| ep.direction == crate::facts::TaintDirection::Forward)
            .count();
        let flowy_sinks = endpoints.len() - flowy_sources;

        let mut formal_params = index_facts.formal_param.clone();
        let mut wildcard_sinks = Vec::new();
        // Gated on having something to resolve, not merely on `-m` having been passed: Stage 2
        // scans the whole `assign_like` relation before it touches an endpoint, and a
        // model-less or flowy-only query must not pay for that.
        if !model_matches.endpoints.is_empty() {
            let built = query_engine::build_query_endpoints(
                &model_matches.endpoints,
                &index_facts,
                &ids,
                &index_result.assign_like,
                &final_call,
            );
            diagnostics.unresolved_functions = built.unresolved_functions;
            endpoints.extend(built.endpoints);
            formal_params.extend(built.formals);
            wildcard_sinks = built.wildcard_sinks;
        }
        let mut sanitizers = Vec::new();
        if !model_matches.sanitizers.is_empty() {
            let built = query_engine::build_sanitizer_sites(
                &model_matches.sanitizers,
                &ids,
                &index_facts.compute_arg_arity().into_iter().collect(),
                &final_call,
                &index_facts.actual_param,
            );
            diagnostics
                .unresolved_functions
                .extend(built.unresolved_functions.iter().cloned());
            diagnostics.sanitizers_without_site =
                sanitizers_without_site(&built, &sanitizer_rules, &bodiless, &ids);
            // A bodiless callee a sanitizer names, on any port, absorbs nothing. The reasons above
            // read the whole set.
            bodiless.retain(|f| !built.sanitized_functions.contains(f));
            diagnostics.sanitizer_sites = built.sites.len();
            sanitizers = built.sites;
        }
        diagnostics.port_fields_off_index =
            port_fields_off_index(&portcullis_models, &index_result.paths);
        for port in &diagnostics.port_fields_off_index {
            log::warn!("{}", port.message());
        }
        query_engine::merge_endpoints(&mut endpoints);
        query_engine::merge_endpoints(&mut wildcard_sinks);

        // Declared: model *ports* of that direction, plus flowy's already-resolved
        // endpoints (one port each). Matched: post-fan-out, merged `QueryEndpoint`s. Counting
        // (generator, direction) keys here instead would make `CTADL0100` compare a count of
        // generators against a count of endpoints.
        let count_declared = |direction| {
            diagnostics
                .generator_stats
                .iter()
                .filter(|((_, _, d), _)| *d == direction)
                .map(|(_, stats)| stats.ports_declared)
                .sum::<usize>()
        };
        diagnostics.sources_declared =
            count_declared(crate::facts::TaintDirection::Forward) + flowy_sources;
        diagnostics.sinks_declared =
            count_declared(crate::facts::TaintDirection::Backward) + flowy_sinks;

        let sources = endpoints
            .iter()
            .filter(|(ep,)| ep.direction == crate::facts::TaintDirection::Forward)
            .count();
        let sinks = endpoints
            .iter()
            .filter(|(ep,)| ep.direction == crate::facts::TaintDirection::Backward)
            .count();
        diagnostics.sources_matched = sources;
        diagnostics.sinks_matched = sinks;
        log::info!("matched {} sources and {} sinks", sources, sinks);
        // The line above reads the same whether an end is empty by accident or by design,
        // so say which it is rather than leaving the terminal silent about a vacuous query.
        if let Some(reason) = query_engine::formatter::empty_end_reason(&diagnostics) {
            log::warn!("{reason}; see the SARIF invocation for details");
        }

        let side_selects = |direction, side: &crate::models::portcullis::ast::Side| {
            endpoints
                .iter()
                .any(|(ep,)| ep.direction == direction && side.selects(&ep.labels))
        };
        diagnostics.query = Some(query_engine::formatter::RunQuery {
            source_selects: side_selects(crate::facts::TaintDirection::Forward, &query.source),
            sink_selects: side_selects(crate::facts::TaintDirection::Backward, &query.sink),
            spec: query.clone(),
        });

        // `actual_param` and `call` are also needed by `FormatFacts` below, so the
        // query facts take clones and the originals feed the formatter. `assign`,
        // `deep_assign` and `paths` are consumed only by the query engine, so they are moved.
        builder
            .query(query)
            .endpoints(endpoints)
            .wildcard_sinks(wildcard_sinks)
            .sanitizers(sanitizers)
            .formal_param(formal_params)
            .actual_param(index_facts.actual_param.clone())
            .call(final_call.clone())
            .bodiless(if absorbing {
                bodiless.into_iter().map(|f| (f,)).collect()
            } else {
                Vec::new()
            })
            .assign(index_result.assign_like)
            .deep_assign(index_result.deep_assign)
            .paths(index_result.paths)
            .cond_edge(index_result.cond_edge)
            .cond_call(index_result.cond_call)
            .cond_guard(index_result.cond_guard)
            .settle(index_result.settle);
        builder.build().unwrap()
    };

    let mut paths_rejected = 0;
    let result = if check_paths {
        let (result, facts) = query_engine::search::answer_query_keeping_facts(facts, Some(&ids));
        paths_rejected = check_reported_paths(&facts, &result.paths, &ids);
        result
    } else {
        taint_analysis(facts, Some(&ids))
    };

    let mut b = query_engine::formatter::FormatFactsBuilder::default();
    b.taint(result.taint)
        .taint_edge(result.taint_edge)
        .paths(result.paths)
        .index_actual_param(index_facts.actual_param)
        .call(final_call)
        .id_to_name(ids.get_id_to_name_map());
    let facts = b.build().unwrap();

    let execution_successful =
        query_engine::formatter::format_sarif(project, &facts, output, &diagnostics, pretty)
            .err_context(|| "formatting sarif")?;

    if let Some(dot_path) = dump_taint_graph {
        dump_taint_graph_dot(&facts, &index_path, dot_path)?;
    }

    if output.to_str() != Some("-") {
        log::info!("wrote {}", output.display());
    }
    Ok(QueryStatus {
        execution_successful,
        model_check_only: false,
        paths_rejected,
    })
}

/// The path check of [`query_checking_paths`]: replays each path in `paths` in the path oracle's
/// graph of `facts`, the facts the query answered, and judges it with the oracle's consistency
/// check ([`query_engine::path_oracle::path_failure`]). A path that ends at an absorption keeps
/// no steps, so it is skipped. Logs one `PATH_CHECK` line with the counts, and each rejected path
/// with why. Returns the number rejected.
fn check_reported_paths(
    facts: &query_engine::QueryFacts,
    paths: &[query_engine::QueryPath],
    ids: &facts::IdMap,
) -> usize {
    use query_engine::path_oracle::{Conditions, Graph, path_failure};
    let start = std::time::Instant::now();
    let graph = Graph::for_reported_paths(facts);
    let conds = Conditions::new(facts);
    let (mut checked, mut absorbed, mut rejected) = (0usize, 0usize, 0usize);
    for path in paths {
        if path.absorbed.is_some() {
            absorbed += 1;
            continue;
        }
        checked += 1;
        if let Some(why) = path_failure(&graph, &conds, path) {
            rejected += 1;
            let name = |f| crate::index_engine::func_name(Some(ids), f);
            let (sf, sv, sp, _, _) = path.start;
            let (tf, tv, tp) = path.sink;
            log::error!(
                "PATH_CHECK rejected {}({}):{sv}{sp} -> {}({}):{tv}{tp} ({} steps): {why}",
                name(sf),
                sf.id,
                name(tf),
                tf.id,
                path.steps.len()
            );
        }
    }
    let longest = paths.iter().map(|p| p.steps.len()).max().unwrap_or(0);
    log::info!(
        "PATH_CHECK paths={} checked={checked} absorbed={absorbed} rejected={rejected} \
         longest={longest} cond_edge={} cond_call={} cond_guard={} settle={} secs={:.3}",
        paths.len(),
        facts.cond_edge.len(),
        facts.cond_call.len(),
        facts.cond_guard.len(),
        facts.settle.len(),
        start.elapsed().as_secs_f64()
    );
    rejected
}

/// [`query`] for a project with no index: report what the model files match against the
/// imported programs, and say plainly that that is all this is.
///
/// The output is the ordinary SARIF, written by the ordinary writer, because the questions it
/// answers are the ones `ctadl query` always answers -- which generators matched nothing, which
/// declared ports produced no row -- asked of Stage 1 alone. What is different is stated in the
/// file: see `CTADL0008`.
fn query_model_check(
    project: &AnalysisProject,
    models: &[std::path::PathBuf],
    output: &Path,
    pretty: bool,
    start_time_utc: String,
) -> Result<QueryStatus, Error> {
    log::warn!(
        "project '{}' has no index, so no taint analysis can run. Checking what the given model \
         file(s) select in the imported program(s) instead -- partial feedback: call sites, \
         `Argument(*)` and wildcard sinks need the index. Run `ctadl index {}` for a real query",
        project.name,
        project.name
    );
    let outcome = model_check::check_models(project, models)?;
    // The counts, on the terminal; the SARIF is where each of them is named and explained.
    log::info!(
        "checked {} model file(s) against {} import(s): {} generator(s) matched something, {} \
         declaration(s) matched nothing, {} generator(s) admitted by no import",
        models.len(),
        outcome.check.imports.len(),
        outcome.check.matched.len(),
        outcome.dead_declarations(),
        outcome.check.scope_excluded.len(),
    );

    let has_file_errors = outcome.has_file_errors();
    let mut diagnostics = outcome.into_diagnostics();
    diagnostics.command_line = ctadl_import::sarif::command_line();
    diagnostics.arguments = ctadl_import::sarif::arguments();
    diagnostics.start_time_utc = start_time_utc;

    let execution_successful =
        query_engine::formatter::format_model_check_sarif(project, output, &diagnostics, pretty)
            .err_context(|| "formatting sarif")?;
    if output.to_str() != Some("-") {
        log::info!("wrote {}", output.display());
    }
    // A file error is reported in the SARIF (`CTADL0012`) rather than raised, so that one typo
    // does not cost the rest of the check. It still fails the run: `execution_successful` is
    // already false, since that notification is error-level.
    if has_file_errors {
        log::error!(
            "one or more model files have errors; see {}",
            output.display()
        );
    }
    Ok(QueryStatus {
        execution_successful,
        model_check_only: true,
        paths_rejected: 0,
    })
}

/// Renders the index (assign-like) graph to a Graphviz DOT file.
fn dump_index_graph_dot(
    assign_like: &[(
        facts::FunctionId,
        FlowVariable,
        facts::Path,
        FlowVariable,
        facts::Path,
    )],
    id_map: &facts::IdMap,
    dot_path: &Path,
) -> Result<(), Error> {
    let mut file = std::fs::File::create(dot_path)
        .err_context(|| format!("creating dot file: {}", dot_path.display()))?;
    // Embed the legend as a leading DOT comment so the file documents itself
    // (kept in sync with the log message below).
    {
        use std::io::Write as _;
        writeln!(
            file,
            "// Index (assign-like) graph. An edge `A -> B` is the assignment `B = A`;\n\
             // both directions appear for by-ref/aliased vertices.\n\
             //\n\
             // Node label grammar (two lines):\n\
             //   function(<name>)\n\
             //   <variable><access-path>\n\
             //\n\
             // The access path is a suffix of the second line, so a node is identified by\n\
             // the TRIPLE (function, variable, access path) -- `local(t)` and `local(t).x`\n\
             // are distinct nodes. The EMPTY access path renders as the empty string, so a\n\
             // label with no `.field` suffix means \"this vertex, empty path\" -- it does\n\
             // NOT mean paths are omitted from labels.\n"
        )
        .err_context(|| format!("writing index graph legend: {}", dot_path.display()))?;
    }
    crate::graphviz::render_index_graph(assign_like, id_map, &mut file)
        .err_context(|| format!("rendering index graph: {}", dot_path.display()))?;
    // Multi-line, with its own hanging indentation: the log formatter prepends nothing to
    // an info record, so the block below reaches the terminal as written.
    log::info!(
        "Wrote index graph to '{}'\n  \
         edge A -> B is the assignment B = A\n  \
         node label: `function(<name>)` / `<variable><access-path>`; nodes are keyed by\n  \
         (function, variable, access path), and an empty access path renders as nothing\n  \
         (a label with no `.field` suffix is the empty path, not an omitted one)",
        dot_path.display()
    );
    Ok(())
}

/// Renders the meet-in-the-middle taint graph to a Graphviz DOT file.
///
/// Classifies every tainted node by cone membership, orients each propagation
/// edge in data-flow direction (source → sink, matching `find_path`), then
/// renders the result with a self-documenting legend.
fn dump_taint_graph_dot(
    facts: &query_engine::formatter::FormatFacts,
    index_path: &Path,
    dot_path: &Path,
) -> Result<(), Error> {
    use crate::facts::TaintDirection;
    use crate::graphviz::Cone;

    // Classify every tainted node by cone membership: a node carrying a
    // Forward endpoint is in the forward cone, a Backward endpoint puts
    // it in the backward cone, and both makes it a "meet" (Cone::Both)
    // — exactly the nodes on a complete source→sink path.
    let mut node_cone: std::collections::BTreeMap<_, Cone> = std::collections::BTreeMap::new();
    for (func_id, _, var, path, ep) in &facts.taint {
        let cone = match ep.direction {
            TaintDirection::Forward => Cone::Forward,
            TaintDirection::Backward => Cone::Backward,
        };
        node_cone
            .entry((*func_id, *var, *path))
            .and_modify(|c| *c = c.join(cone))
            .or_insert(cone);
    }

    // The taint edges are already in data-flow (execution) order
    // (source → derived, matching `find_path`) and do not carry the
    // exploration direction, so draw each edge as-is and dedup. Approximate an
    // edge's cone from the cones its endpoints already carry (from the
    // authoritative `facts.taint` classification above); a `Call`/`Return`/`Intra`
    // label does not itself imply forward vs backward.
    let mut oriented: std::collections::BTreeMap<_, Cone> = std::collections::BTreeMap::new();
    for (_edge, sf, sv, sp, df, dv, dp) in &facts.taint_edge {
        let src = (*sf, *sv, *sp);
        let dst = (*df, *dv, *dp);
        let cone = match (node_cone.get(&src), node_cone.get(&dst)) {
            (Some(a), Some(b)) => a.join(*b),
            (Some(c), None) | (None, Some(c)) => *c,
            (None, None) => Cone::Both,
        };
        oriented
            .entry((src, dst))
            .and_modify(|c| *c = c.join(cone))
            .or_insert(cone);
    }
    // `oriented` iterates in handle order; the file wants content order.
    let mut oriented: Vec<_> = oriented.into_iter().collect();
    oriented.sort_unstable_by(|((s1, d1), _), ((s2, d2), _)| {
        crate::graphviz::index_vertex_cmp(s1, s2)
            .then_with(|| crate::graphviz::index_vertex_cmp(d1, d2))
    });
    let edges: Vec<_> = oriented
        .into_iter()
        .map(|((src, dst), cone)| (src.0, src.1, src.2, dst.0, dst.1, dst.2, cone))
        .collect();

    // The saved query taint is pruned to the relevant (content-level)
    // vertices, but the re-derived edges also touch pointer-level
    // intermediates. Declare every edge endpoint so none renders as an
    // uncolored auto-node. Nodes already classified from `facts.taint`
    // endpoints keep that authoritative (find_path-consistent) cone —
    // structural pointer edges must not promote a content node to a
    // false meet — while edge-only intermediates are colored by their
    // incident edges' cone(s).
    let from_taint: BTreeSet<_> = node_cone.keys().cloned().collect();
    for (sf, sv, sp, df, dv, dp, cone) in &edges {
        for n in [(*sf, *sv, *sp), (*df, *dv, *dp)] {
            if from_taint.contains(&n) {
                continue;
            }
            node_cone
                .entry(n)
                .and_modify(|c| *c = c.join(*cone))
                .or_insert(*cone);
        }
    }

    let sources: BTreeSet<_> = facts
        .taint
        .iter()
        .filter_map(|(_, _, _, _, ep)| {
            if ep.direction == TaintDirection::Forward {
                Some((ep.infunc, ep.vertex.0, ep.vertex.1))
            } else {
                None
            }
        })
        .collect();
    let sinks: BTreeSet<_> = facts
        .taint
        .iter()
        .filter_map(|(_, _, _, _, ep)| {
            if ep.direction == TaintDirection::Backward {
                Some((ep.infunc, ep.vertex.0, ep.vertex.1))
            } else {
                None
            }
        })
        .collect();
    let mut file = std::fs::File::create(dot_path)
        .err_context(|| format!("creating dot file: {}", dot_path.display()))?;
    // Embed the legend as a leading DOT comment so the file documents
    // itself (kept in sync with the log message below).
    {
        use std::io::Write as _;
        writeln!(
            file,
            "// Taint graph (meet-in-the-middle): a forward cone grows from each source,\n\
             // a backward cone from each sink. A \"meet\" lies in both cones -- i.e. on a\n\
             // complete source->sink path. Reading reachability is then visual: follow the\n\
             // forward cone out of a source diamond and see whether it reaches the meet.\n\
             //\n\
             // Nodes (shape = role, fill = cone):\n\
             //   diamond  = source vertex      (fill gold)\n\
             //   ellipse  = sink vertex        (fill orange)\n\
             //   box      = propagated vertex\n\
             //   fill lightblue = forward cone (reachable from a source)\n\
             //   fill mistyrose = backward cone (reaches a sink)\n\
             //   fill palegreen = meet (on a source->sink path)\n\
             //\n\
             // Edges (oriented in data-flow direction, source -> sink, matching find_path):\n\
             //   blue        = forward propagation\n\
             //   red dashed  = backward propagation\n\
             //   bold green  = meet edge (on a source->sink path)\n"
        )
        .err_context(|| format!("writing taint graph legend: {}", dot_path.display()))?;
    }
    let ids = facts::IdMap::try_load(index_path).err_context(|| {
        format!(
            "loading IdMap for taint graph from index: {}",
            index_path.display()
        )
    })?;
    crate::graphviz::render_taint_graph(node_cone, &edges, &sources, &sinks, &ids, &mut file)
        .err_context(|| format!("rendering taint graph: {}", dot_path.display()))?;
    // Multi-line; see the note in `dump_index_graph_dot`.
    log::info!(
        "Wrote taint graph to '{}'\n  \
         nodes: diamond=source, ellipse=sink, box=propagated; \
         fill lightblue=forward cone, mistyrose=backward cone, palegreen=meet (on a source→sink path)\n  \
         edges (data-flow oriented, source→sink): blue=forward, red dashed=backward, bold green=meet",
        dot_path.display()
    );
    Ok(())
}

/// Feeds the JNI observer the native half of every import of the `--summary` projects: each
/// import's symbol table, read without its program IR, and unless `no_jni_registry` its
/// `RegisterNatives` tables. Imports already observed are skipped; see [`summary_imports`].
fn observe_summary_natives(
    project: &AnalysisProject,
    summary_projects: &[AnalysisProject],
    jni_observer: &mut jni::JniObserver,
    no_jni_registry: bool,
) -> Result<(), Error> {
    for summary_project in summary_projects {
        check_summary_provenance(project, summary_project);
    }
    for (summary_project, name) in summary_imports(project, summary_projects) {
        let import = ArtifactImport::load_by_name(name).err_context(|| {
            format!("loading import '{name}' of summary project '{summary_project}'")
        })?;
        log::info!(
            "'{}': reading native symbols for the JNI bridge (summary project \
             '{summary_project}')",
            import.name,
        );
        let vmt = ctadl_import::load_vmt(&import)?;
        jni_observer.observe_native_vmt(
            &vmt,
            jni::NativeAbi::of(&import),
            jni::Origin::Summary(summary_project.to_string()),
        );
        if !no_jni_registry {
            jni_observer.observe_registry(&import)?;
        }
    }
    Ok(())
}

/// Something [`check_summary_provenance`] found wrong with a summary project. None of it stops
/// the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SummaryProvenance {
    /// The summary project's native library `import` is not one this project's imports were
    /// expanded from: another ABI, another app, or another version of this one.
    NotThisApp { project: String, import: String },
    /// `import` changed since the summary project was indexed, so its summaries describe
    /// another build of it.
    Stale { project: String, import: String },
    /// The summary project's index predates recorded import hashes, so staleness cannot be
    /// checked.
    NoHashes { project: String },
}

/// Warns when a `--summary` project may not describe this project's native libraries, and
/// returns what it found.
///
/// This project's libraries are its imports plus the `sub_imports` recorded on them. Those are
/// read from the import configs, so they are the full lists, before `--no-native-libs` filtered
/// the project.
pub fn check_summary_provenance(
    project: &AnalysisProject,
    summary_project: &AnalysisProject,
) -> Vec<SummaryProvenance> {
    let mut found = Vec::new();
    let mut ours: std::collections::HashSet<String> = project.imports.iter().cloned().collect();
    for import in project.iter_imports().filter_map(Result::ok) {
        ours.extend(import.sub_imports);
    }
    let recorded = summary_project
        .index_config()
        .map(|config| config.import_hashes)
        .unwrap_or_default();
    let name = &summary_project.name;
    let libraries = summary_project
        .iter_imports()
        .filter_map(Result::ok)
        .filter(|import| import.language == ArtifactLanguage::Pcode);
    for import in libraries {
        if !ours.contains(&import.name) {
            log::warn!(
                "summary provenance: '{}' in summary project '{name}' is not a native library of \
                 this project's imports ({}); it may be another ABI, another app, or another \
                 version of this one, and its natives may not be this app's",
                import.name,
                project.imports.join(", ")
            );
            found.push(SummaryProvenance::NotThisApp {
                project: name.clone(),
                import: import.name.clone(),
            });
        }
        if let (Some(current), Some(indexed)) = (&import.hash, recorded.get(&import.name))
            && current != indexed
        {
            log::warn!(
                "summary provenance: '{}' changed since summary project '{name}' was indexed, \
                 so its summaries describe another build of it; re-run `ctadl index {name}`",
                import.name
            );
            found.push(SummaryProvenance::Stale {
                project: name.clone(),
                import: import.name.clone(),
            });
        }
    }
    if recorded.is_empty() {
        log::info!(
            "summary provenance: summary project '{name}' records no import hashes (it was \
             indexed by an older build), so whether its summaries are stale cannot be checked"
        );
        found.push(SummaryProvenance::NoHashes {
            project: name.clone(),
        });
    }
    found
}

/// The `(summary project, import)` pairs [`observe_summary_natives`] reads, in order: each
/// summary project's imports, minus any this project or an earlier summary project already has.
fn summary_imports<'a>(
    project: &'a AnalysisProject,
    summary_projects: &'a [AnalysisProject],
) -> Vec<(&'a str, &'a str)> {
    let mut seen: std::collections::HashSet<&str> =
        project.imports.iter().map(String::as_str).collect();
    summary_projects
        .iter()
        .flat_map(|summary_project| {
            summary_project
                .imports
                .iter()
                .map(move |name| (summary_project.name.as_str(), name.as_str()))
        })
        .filter(|(_, name)| seen.insert(name))
        .collect()
}

/// Says how many of the summaries mapped in from `--summary` projects belong to natives the JNI
/// bridge linked to, and warns for each summary-sourced target that got none: its bridge carries
/// no flow, and nothing else would say so.
fn report_bridged_summaries(
    targets: &std::collections::BTreeMap<facts::FunctionId, jni::NativeTarget>,
    mapped_per_function: &HashMap<facts::FunctionId, usize>,
) {
    let mut from_summary = 0usize;
    let mut mapped = 0usize;
    for (id, target) in targets {
        let jni::Origin::Summary(summary_project) = &target.origin else {
            continue;
        };
        from_summary += 1;
        let count = mapped_per_function.get(id).copied().unwrap_or(0);
        mapped += count;
        if count == 0 {
            log::warn!(
                "jni bridge: '{}' is linked to summary project '{summary_project}', which has no \
                 summaries for it, so no flow will cross this bridge. Either the function has no \
                 flow CTADL can see (no parameters, or arguments read only through JNIEnv), or \
                 the project was indexed from another build of the library",
                target.function
            );
        }
    }
    if from_summary > 0 {
        log::info!(
            "jni bridge: {mapped} mapped summar{} belong to {from_summary} native function(s) \
             linked from summary projects",
            if mapped == 1 { "y" } else { "ies" }
        );
    }
}

/// Says how many globals each import declares, and which names more than one import declares:
/// a global is its name (G3), so those are one variable, and an unintended merge across
/// programs shows here.
fn report_globals(facts: &IndexFacts, source_info: &IndexSourceInfo) {
    let (per_import, shared) = facts.global_declarations();
    let name = |id: facts::ImportId| source_info.import_name(id).unwrap_or("?").to_string();
    for (import, n) in &per_import {
        log::info!("globals: '{}' declares {n} global(s)", name(*import));
    }
    if !shared.is_empty() {
        log::info!(
            "globals: {} name(s) declared by more than one import are one variable each",
            shared.len()
        );
    }
    for (g, imports) in &shared {
        log::debug!(
            "globals: {g} is declared by {}",
            imports
                .iter()
                .map(|i| format!("'{}'", name(*i)))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
}

/// Maps a previously indexed project's summaries and deep summaries into the current project.
///
/// A summary or deep summary is kept only when its function is in the current project's `IdMap`
/// by name. `mapped_per_function` counts the rows of both kept per function in the current
/// project.
///
/// Only unconditional `summary` rows are mapped; conditional ones and `critical_summary` are
/// not.
fn load_and_map_summaries(
    summary_project: &AnalysisProject,
    current_facts: &mut IndexFacts,
    current_source_info: &IndexSourceInfo,
    mapped_per_function: &mut HashMap<facts::FunctionId, usize>,
) -> Result<(), Error> {
    let summary_project_name = summary_project.name.as_str();
    log::info!("Loading summaries from project: {}", summary_project_name);

    let summary_index_path = summary_project.index_path()?;
    let source_summaries = crate::facts::schema::summary::try_load(&summary_index_path)
        .err_context(|| format!("loading source project summaries: {}", summary_project_name))?;

    let source_id_map = facts::IdMap::try_load(&summary_index_path)
        .err_context(|| format!("loading source project id map: {}", summary_project_name))?;

    let current_id_map = &current_source_info.sites;

    log::info!(
        "Found {} summaries in source project",
        source_summaries.len()
    );

    // Moves each row of `rows` whose function the current project has, by name, into `out`
    // under its current id. Returns how many it kept and how many it discarded.
    let mut map_rows =
        |rows: Vec<crate::index_engine::FunctionSummary>,
         out: &mut Vec<crate::index_engine::FunctionSummary>| {
            let (mut mapped, mut discarded) = (0usize, 0usize);
            for (source_func_id, dst_index, dst_path, src_index, src_path) in rows {
                let Some(source_func_name) = source_id_map.get_function(source_func_id) else {
                    log::warn!(
                        "Source function ID {} not found in source id map",
                        source_func_id.id
                    );
                    discarded += 1;
                    continue;
                };

                let Some(target_func_id) = current_id_map.get_function_id(source_func_name.clone())
                else {
                    log::trace!(
                        "Function {} not found in current project, discarding summary",
                        source_func_name
                    );
                    discarded += 1;
                    continue;
                };

                out.push((target_func_id, dst_index, dst_path, src_index, src_path));
                *mapped_per_function.entry(target_func_id).or_default() += 1;
                mapped += 1;
            }
            (mapped, discarded)
        };

    let (mapped, discarded) = map_rows(source_summaries, &mut current_facts.summary);
    log::info!(
        "Summary mapping complete: {} mapped, {} discarded",
        mapped,
        discarded
    );

    // An index written before deep summaries were saved has no such table, and none of them.
    let source_deep = crate::facts::schema::deep_summary::try_load_or_empty(&summary_index_path)
        .err_context(|| {
            format!(
                "loading source project deep summaries: {}",
                summary_project_name
            )
        })?;
    let (mapped, discarded) = map_rows(source_deep, &mut current_facts.deep_summary);
    log::info!(
        "Deep summary mapping complete: {} mapped, {} discarded",
        mapped,
        discarded
    );

    // A global is its name (G3), so the rows rooted at a global above need no mapping, and the
    // summary project's program-level flows between globals hold here as they are.
    let global_flow = crate::facts::schema::global_flow::try_load(&summary_index_path)
        .err_context(|| {
            format!(
                "loading source project global flows: {}",
                summary_project_name
            )
        })?;
    log::info!(
        "Loaded {} program-level global flows from source project",
        global_flow.len()
    );
    current_facts.global_flow.extend(global_flow);

    Ok(())
}

/// Pretty-print the imported IR. With `filter`, only functions whose name contains that
/// substring are printed; otherwise every function is printed. Uses the `Display` impls in
/// `ctadl_ir::cir`, so the output matches the in-memory AST the analysis consumes -- except that
/// locals are resolved to their source names through each function's `Locals` table
/// (`WithLocalNames`), since `%L7` on its own tells a reader nothing.
pub fn dump_ir(import: &ArtifactImport, filter: Option<&str>) -> Result<(), Error> {
    let subs = walk_sub_imports(import);
    let headers = !subs.is_empty();
    let mut matched = dump_one(
        &load_import(import, SourceInfoMode::Skip)?,
        &import.name,
        filter,
        headers,
    );

    for (name, loaded) in subs {
        let loaded =
            loaded.and_then(|child| load_import(&child, SourceInfoMode::Skip).map_err(Error::from));
        match loaded {
            Ok(info) => matched += dump_one(&info, &name, filter, headers),
            Err(e) => log::warn!("skipping sub-import '{name}': {e}"),
        }
    }

    if let Some(pat) = filter
        && matched == 0
    {
        log::warn!("no function name contains '{pat}'");
    }
    Ok(())
}

/// Prints one import's functions, and says how many it printed.
fn dump_one(
    program_info: &ctadl_ir::ProgramInfo,
    name: &str,
    filter: Option<&str>,
    header: bool,
) -> usize {
    let mut matched = 0usize;
    // A global prints as its name, which only the program's table knows.
    let _names = program_info.program.global_names_guard();
    for func in program_info.program.functions.iter() {
        if filter.is_none_or(|pat| func.name.contains(pat)) {
            if header && matched == 0 {
                println!("// ---- {name} ----");
            }
            matched += 1;
            println!("{}", ctadl_ir::cir::WithLocalNames(func));
        }
    }
    matched
}

/// What [`inspect`] measures for one import. Counts rather than printed lines, so a bundle's
/// sub-imports can be summed into a total.
#[derive(Default)]
struct ImportStats {
    /// Assignments per function, for the median and the function count.
    per_function: Vec<usize>,
    assignments: usize,
    call_styles: std::collections::BTreeMap<&'static str, usize>,
}

impl ImportStats {
    fn measure(program_info: &ctadl_ir::ProgramInfo) -> Self {
        let mut stats = Self::default();
        for func in program_info.program.functions.iter() {
            let mut func_assignments = 0;
            for block in func.blocks.iter() {
                for stmt in block.statements.iter() {
                    func_assignments += stmt.iter_dst_var().count();

                    if let ctadl_ir::StatementKind::CallAssign { style, .. } = &stmt.kind {
                        let style_name = match style {
                            ctadl_ir::call::CallStyle::Unknown => "Unknown",
                            ctadl_ir::call::CallStyle::DirectCall { .. } => "DirectCall",
                            ctadl_ir::call::CallStyle::FuncPtrCall { .. } => "FuncPtrCall",
                            ctadl_ir::call::CallStyle::JavaCall { .. } => "JavaCall",
                            ctadl_ir::call::CallStyle::LuaCall { .. } => "LuaCall",
                            ctadl_ir::call::CallStyle::CilCall { .. } => "CilCall",
                        };
                        *stats.call_styles.entry(style_name).or_insert(0) += 1;
                    }
                }
            }
            stats.assignments += func_assignments;
            stats.per_function.push(func_assignments);
        }
        stats
    }

    fn merge(&mut self, other: Self) {
        self.per_function.extend(other.per_function);
        self.assignments += other.assignments;
        for (style, count) in other.call_styles {
            *self.call_styles.entry(style).or_insert(0) += count;
        }
    }

    fn median(&self) -> f64 {
        if self.per_function.is_empty() {
            return 0.0;
        }
        let mut sorted = self.per_function.clone();
        sorted.sort_unstable();
        let mid = sorted.len() / 2;
        if sorted.len().is_multiple_of(2) {
            (sorted[mid - 1] + sorted[mid]) as f64 / 2.0
        } else {
            sorted[mid] as f64
        }
    }

    fn print(&self) {
        println!("  Number of functions: {}", self.per_function.len());
        println!("  Total number of assignments: {}", self.assignments);
        println!("  Median assignments per function: {:.1}", self.median());
        println!("  CallStyle Distribution:");
        if self.call_styles.is_empty() {
            println!("    None");
        } else {
            for (style, count) in &self.call_styles {
                println!("    {}: {}", style, count);
            }
        }
    }
}

/// Every import reachable from `root` through `sub_imports`, parent first and each one once,
/// paired with the error when its config will not load.
pub fn walk_sub_imports(root: &ArtifactImport) -> Vec<(String, Result<ArtifactImport, Error>)> {
    fn walk(
        names: &[String],
        seen: &mut std::collections::HashSet<String>,
        out: &mut Vec<(String, Result<ArtifactImport, Error>)>,
    ) {
        for name in names {
            if !seen.insert(name.clone()) {
                continue;
            }
            match ArtifactImport::load_by_name(name) {
                Ok(child) => {
                    let subs = child.sub_imports.clone();
                    out.push((name.clone(), Ok(child)));
                    walk(&subs, seen, out);
                }
                // Nothing to recurse into: its own sub-imports are in the config that will not
                // load.
                Err(e) => out.push((name.clone(), Err(Error::from(e)))),
            }
        }
    }

    let mut seen = std::collections::HashSet::from([root.name.clone()]);
    let mut out = Vec::new();
    walk(&root.sub_imports, &mut seen, &mut out);
    out
}

/// Reports an import's statistics, and those of every import derived from it.
pub fn inspect(import: &ArtifactImport) -> Result<(), Error> {
    // The subject of the command: a failure here is the answer, not a footnote.
    let stats = ImportStats::measure(&load_import(import, SourceInfoMode::Skip)?);
    print_import_header(import);
    stats.print();

    let mut total = ImportStats::default();
    total.merge(stats);
    let mut counted = 1usize;

    for (name, loaded) in walk_sub_imports(import) {
        println!();
        let measured = loaded.and_then(|child| {
            let info = load_import(&child, SourceInfoMode::Skip).map_err(Error::from)?;
            Ok((child, ImportStats::measure(&info)))
        });
        match measured {
            Ok((child, stats)) => {
                print_import_header(&child);
                stats.print();
                total.merge(stats);
                counted += 1;
            }
            // One sub-import that cannot be read is a line in the report, not the end of it.
            Err(e) => println!("Artifact: {name} -- {e}"),
        }
    }

    if counted > 1 {
        println!();
        println!("Total over {counted} imports:");
        total.print();
    }
    Ok(())
}

fn print_import_header(import: &ArtifactImport) {
    println!(
        "Artifact: {} ({})",
        import.name,
        import.artifact_path.display()
    );
}

/// What `ctadl inspect` says about an analysis project -- an index -- as opposed to the imported
/// artifact it was built from.
#[derive(Debug)]
pub struct ProjectSummary {
    pub name: String,
    /// One entry per import the project names, in project order (a parent before its
    /// sub-imports).
    pub imports: Vec<ImportStatus>,
    pub index: IndexStatus,
}

/// One of a project's imports, and whether the store can still read it.
#[derive(Debug)]
pub struct ImportStatus {
    pub name: String,
    /// `None` when the import reads back, otherwise why it does not.
    pub problem: Option<String>,
}

/// Whether a project's index is there, and readable by this build.
#[derive(Debug)]
pub enum IndexStatus {
    /// `ctadl index` has not run, or left nothing behind.
    Missing,
    /// Tables, but no stamp: an index run died partway, or the index predates the stamp.
    Unfinished { tables: Vec<TableSummary> },
    /// Stamped with a format this build cannot decode. The tables are still listed: how big the
    /// last index was is what decides whether to re-run `ctadl index`.
    Stale {
        found: String,
        expected: String,
        tables: Vec<TableSummary>,
    },
    /// Tables are on disk and this build can decode them.
    Ready { tables: Vec<TableSummary> },
}

/// One `*.parquet` table in a project's `index/`.
#[derive(Debug)]
pub struct TableSummary {
    /// The table name, which is the file stem: `assign.parquet` is `assign`.
    pub name: String,
    /// Rows, out of the parquet footer, or `None` if the footer could not be read.
    pub rows: Option<i64>,
    pub bytes: u64,
}

/// Collects what [`inspect_project`] prints.
///
/// # Errors
///
/// If the index's config file is there but cannot be read. A config that is *absent*, or that
/// names a format version this build does not speak, is [`IndexStatus::Stale`] rather than an
/// error: reporting that is the point of inspecting.
pub fn summarize_project(project: &AnalysisProject) -> Result<ProjectSummary, Error> {
    let imports = project
        .imports
        .iter()
        .map(|name| ImportStatus {
            name: name.clone(),
            problem: match ArtifactImport::load_by_name(name) {
                Ok(import) if !import.is_complete() => Some(format!(
                    "never finished; re-import '{}'",
                    import.artifact_path.display()
                )),
                Ok(_) => None,
                Err(e) if ArtifactImport::exists_by_name(name) => Some(e.to_string()),
                Err(_) => Some("missing from the store".to_string()),
            },
        })
        .collect();

    let tables = index_tables(&project.dir().join("index"));
    let index = if !project.has_index() {
        if tables.is_empty() {
            IndexStatus::Missing
        } else {
            IndexStatus::Unfinished { tables }
        }
    } else {
        match project.check_index_config() {
            Ok(()) => IndexStatus::Ready { tables },
            Err(ctadl_import::Error::IncompatibleIndex {
                found, expected, ..
            }) => IndexStatus::Stale {
                found,
                expected,
                tables,
            },
            Err(e) => return Err(Error::from(e)),
        }
    };

    Ok(ProjectSummary {
        name: project.name.clone(),
        imports,
        index,
    })
}

/// Every `*.parquet` in `dir`, by name, with its row count and size on disk. A directory that is
/// not there is an empty list: a project that was never indexed has no `index/`.
fn index_tables(dir: &Path) -> Vec<TableSummary> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut tables: Vec<TableSummary> = entries
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "parquet"))
        .map(|entry| {
            let path = entry.path();
            TableSummary {
                name: path
                    .file_stem()
                    .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned()),
                rows: parquet_rows(&path),
                bytes: entry.metadata().map_or(0, |meta| meta.len()),
            }
        })
        .collect();
    tables.sort_by(|a, b| a.name.cmp(&b.name));
    tables
}

/// Rows in a parquet file, read from its footer.
fn parquet_rows(path: &Path) -> Option<i64> {
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    let file = std::fs::File::open(path).ok()?;
    // `try_new` reads the footer. Row groups are read only once the reader is built and
    // iterated, which this never does.
    let builder = ParquetRecordBatchReaderBuilder::try_new(file).ok()?;
    Some(builder.metadata().file_metadata().num_rows())
}

/// Prints what the store knows about an analysis project. See [`ProjectSummary`] for why the
/// program-level numbers are not here.
///
/// # Errors
///
/// See [`summarize_project`].
pub fn inspect_project(project: &AnalysisProject) -> Result<(), Error> {
    let summary = summarize_project(project)?;

    println!("Index: {}", summary.name);
    if summary.imports.is_empty() {
        println!("  Imports: none");
    } else {
        println!("  Imports:");
        for import in &summary.imports {
            match &import.problem {
                None => println!("    {}", import.name),
                Some(problem) => println!("    {} -- {}", import.name, problem),
            }
        }
    }

    let tables = match &summary.index {
        IndexStatus::Missing => {
            println!(
                "  Status: not indexed; run `ctadl index {}` to build one",
                summary.name
            );
            &[][..]
        }
        IndexStatus::Unfinished { tables } => {
            println!(
                "  Status: unfinished -- tables but no stamp, so an index run died partway \
                 (or predates the stamp); re-run `ctadl index {}`",
                summary.name
            );
            tables
        }
        IndexStatus::Stale {
            found,
            expected,
            tables,
        } => {
            println!(
                "  Status: unreadable -- index format {found}, this build expects {expected}; \
                 re-run `ctadl index {}`",
                summary.name
            );
            tables
        }
        IndexStatus::Ready { tables } => {
            println!(
                "  Status: indexed (index format {})",
                crate::project::INDEX_FORMAT_VERSION
            );
            tables
        }
    };

    if !tables.is_empty() {
        println!("  Tables:");
        for table in tables {
            let rows = table
                .rows
                .map_or_else(|| "?".to_string(), |rows| rows.to_string());
            println!(
                "    {:<24}{:>12} rows{:>12}",
                table.name,
                rows,
                human_bytes(table.bytes)
            );
        }
    }

    Ok(())
}

/// Bytes as a short readable string, for a listing where the exact count is noise.
fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Renders a finished project's index (assign-like) graph to a Graphviz DOT file.
///
/// Reads `assign.parquet` and `function_id.parquet` out of the project's index directory -- the
/// rows `ctadl index` wrote -- so no re-index is needed. Sorts assigns for
/// stability.
///
/// # Errors
///
/// [`ctadl_import::Error::MissingIndex`] if the project was never indexed, and
/// [`ctadl_import::Error::IncompatibleIndex`] if the index was written by a build this one cannot
/// read.
pub fn inspect_index_graph(project: &AnalysisProject, dot_path: &Path) -> Result<(), Error> {
    if !project.has_index() {
        return Err(Error::from(ctadl_import::Error::MissingIndex {
            project: project.name.clone(),
        }));
    }
    // Before touching a table: the parquet decoders panic on an encoding they cannot read.
    project.check_index_config()?;
    let index_path = project.index_path()?;
    let ids = facts::IdMap::try_load(&index_path)
        .err_context(|| format!("loading IdMap from index: {}", index_path.display()))?;
    let mut assign_like = facts::schema::assign::try_load(&index_path)
        .err_context(|| format!("loading assign table from index: {}", index_path.display()))?;
    assign_like.sort_unstable_by(crate::graphviz::index_edge_cmp);
    dump_index_graph_dot(&assign_like, &ids, dot_path)
}

/// Measures a project's call graph and writes the result to `output` (or stdout for `-`).
pub fn report(
    project: &AnalysisProject,
    models: &[std::path::PathBuf],
    output: &Path,
    opts: crate::report::ReportOptions,
) -> Result<(), Error> {
    let report = crate::report::report(project, models, opts)?;
    crate::report::write(&report, opts, output)?;
    if output.to_str() != Some("-") {
        log::info!("wrote {}", output.display());
    }
    Ok(())
}

pub fn list_store_contents() -> Result<(), Error> {
    use crate::project::StorePaths;
    use std::fs;

    println!("Store root: {}", StorePaths::root().display());

    // List imports
    let import_path = StorePaths::import_path();
    println!("Imported artifacts:");
    let mut imports = Vec::new();
    if import_path.exists() {
        let entries = fs::read_dir(&import_path)
            .err_context(|| format!("listing imports: {}", import_path.display()))?;
        for entry in entries {
            let entry =
                entry.err_context(|| format!("listing imports: {}", import_path.display()))?;
            if entry.file_type()?.is_dir()
                && let Some(name) = entry.file_name().to_str()
            {
                imports.push(name.to_string());
            }
        }
    }
    if imports.is_empty() {
        println!("Found no imported artifacts. Use the `import` command to import one");
    } else {
        imports.sort();
        for name in imports {
            if let Ok(import) = ArtifactImport::load_by_name(&name) {
                println!("  {} ({})", name, import.artifact_path.display());
            } else {
                println!("  {}", name);
            }
        }
    }

    println!();

    // List projects
    let projects_path = StorePaths::projects_path();
    println!("Analysis projects:");
    let mut projects = Vec::new();
    if projects_path.exists() {
        let entries = fs::read_dir(&projects_path)
            .err_context(|| format!("listing projects: {}", projects_path.display()))?;
        for entry in entries {
            let entry =
                entry.err_context(|| format!("listing projects: {}", projects_path.display()))?;
            if entry.file_type()?.is_dir()
                && let Some(name) = entry.file_name().to_str()
            {
                projects.push(name.to_string());
            }
        }
    }
    if projects.is_empty() {
        println!("Found no analysis projects. Use the `index` command to create one");
    } else {
        projects.sort();
        for name in projects {
            if let Ok(project) = AnalysisProject::try_load_name(&name) {
                println!("  {} ({})", name, project.imports.join(", "));
            } else {
                println!("  {}", name);
            }
        }
    }

    Ok(())
}

pub fn inspect_parquet<P: AsRef<std::path::Path>>(path: P) -> Result<(), Error> {
    use crate::facts::schema::*;
    let path = path.as_ref();
    let filename =
        path.file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| ctadl_import::Error::Path {
                message: "invalid filename".to_string(),
            })?;

    let parent = path.parent().unwrap_or(std::path::Path::new("."));

    // The generic `Debug` dump below prints an interned name as its string id, which says
    // nothing about which function it is, so the IdMap prints its names instead.
    if filename == function_id::FILENAME {
        for (id, function) in function_id::try_load(parent)? {
            println!("{} {}", id.id, function);
        }
        return Ok(());
    }

    macro_rules! match_schema {
        ($($mod:ident),*) => {
            match filename {
                $($mod::FILENAME => {
                    let records = $mod::try_load(parent)?;
                    for record in records {
                        println!("{:?}", record);
                    }
                })*
                _ => return Err(Error::from(ctadl_import::Error::Path { message: format!("unrecognized parquet file: {}", filename) })),
            }
        }
    }

    match_schema!(
        formal_param,
        actual_param,
        call,
        assign,
        call_target_assign,
        callee_info,
        callee_resolvents,
        summary,
        paths,
        taint,
        index_source_map,
        import_id,
        external_function
    );

    Ok(())
}

/// Prints the `RegisterNatives` tables recovered from an import: one row per entry, with the
/// address it was found at, the function it resolved to, and its Java signature.
///
/// # Errors
///
/// If the file cannot be read or parsed.
pub fn inspect_jni_registry<P: AsRef<std::path::Path>>(path: P) -> Result<(), Error> {
    Ok(jni::registry::JniRegistry::print(path.as_ref())?)
}

pub fn inspect_bitcode<P: AsRef<std::path::Path>>(path: P) -> Result<(), Error> {
    let path = path.as_ref();
    let filename =
        path.file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| ctadl_import::Error::Path {
                message: "invalid filename".to_string(),
            })?;

    // Unlike every other reader of these files, this one is handed a raw path rather than an
    // `ArtifactImport` — deliberately, so a store can still be inspected when its import is
    // too old for `ArtifactImport::load` to accept. The cost is that nothing has checked
    // `IMPORT_FORMAT_VERSION` by the time we decode, and `bitcode::Error` is a zero-sized type
    // outside debug builds that renders as a bare "bitcode error". Read the version out of the
    // sibling config so the failure names the real cause instead of guessing at it.
    let decode_failed = |what: &str| {
        let expected = crate::project::IMPORT_FORMAT_VERSION;
        match crate::project::import_format_version_beside(path) {
            Some(found) if found != expected => format!(
                "decoding {what} '{}': it was written with import format {found}, but this \
                 build expects {expected}; re-import the artifact",
                path.display(),
            ),
            Some(_) => format!(
                "decoding {what} '{}': its import format ({expected}) matches this build, so \
                 the file is likely truncated or corrupt",
                path.display(),
            ),
            None => format!(
                "decoding {what} '{}': no readable '{}' beside it, so its import format is \
                 unknown; this build expects {expected}",
                path.display(),
                crate::project::IMPORT_CONFIG_FILE,
            ),
        }
    };
    let data = std::fs::read(path).err_context(|| format!("reading {}", path.display()))?;
    if filename == crate::project::PROGRAM_BITCODE_FILE {
        let program =
            ctadl_ir::encode::decode_program(&data).err_context(|| decode_failed("program"))?;
        // Resolve locals through each function's table: a dump full of `%L7` is unreadable,
        // since the name lives in `FunctionData::locals` rather than in the variable itself.
        println!("{}", ctadl_ir::cir::WithLocalNames(&program));
    } else if filename == crate::project::VMT_BITCODE_FILE {
        let vmt: ctadl_ir::call::VirtualMethodTable =
            bitcode::deserialize(&data).err_context(|| decode_failed("vmt"))?;
        println!("{}", vmt);
    } else {
        return Err(Error::from(ctadl_import::Error::Path {
            message: format!("unrecognized bitcode file: {}", filename),
        }));
    }

    Ok(())
}

pub fn inspect_index_facts(
    facts: &IndexFacts,
    id_map: Option<&facts::IdMap>,
) -> anyhow::Result<()> {
    log::debug!("IndexFacts Statistics:");
    log::debug!("  formal_param:   {}", facts.formal_param.len());
    log::debug!("  actual_param:   {}", facts.actual_param.len());
    log::debug!("  call:           {}", facts.call.len());
    log::debug!("  assign:         {}", facts.assign.len());
    log::debug!("  summary:        {}", facts.summary.len());
    log::debug!("  paths:          {}", facts.paths.len());
    log::debug!("  callee_info:    {}", facts.callee_info.len());
    log::debug!("  callee_resolvents: {}", facts.callee_resolvents.len());
    log::debug!("  call_target_assign:{}", facts.call_target_assign.len());
    log::debug!("  external_function: {}", facts.external_function.len());

    use crate::facts::InsnSiteId;

    let mut site_resolvents: Vec<_> = facts
        .call
        .iter()
        .sorted_by_key(|(s, _)| *s)
        .chunk_by(|(s, _)| *s)
        .into_iter()
        .map(|(site, group)| (site, group.map(|(_, r)| *r).unique().collect::<Vec<_>>()))
        .collect();

    site_resolvents.sort_by_key(|k| k.1.len());

    let top_n = 50;
    log::debug!("\nTop {top_n} busiest call sites (by number of unique targets):");
    for (site, resolvents) in site_resolvents.iter().rev().take(top_n) {
        let num_resolvents = resolvents.len();
        let InsnSiteId { func_id, insn_id } = InsnSiteId::try_from(*site).unwrap();

        let func_name = id_map
            .and_then(|m| m.get_function(func_id))
            .map(|f| f.0.as_ref())
            .unwrap_or("unknown");

        log::debug!(
            "  Site in {func_name} ({}):{} has {num_resolvents} targets",
            func_id.id,
            insn_id.id
        );
        for target_id in resolvents.iter().take(3) {
            let target_name = id_map
                .and_then(|m| m.get_function(*target_id))
                .map(|f| f.0.as_ref())
                .unwrap_or("unknown");
            log::debug!("    -> {target_name} ({target_id:?})");
        }
        if num_resolvents > 3 {
            log::debug!("    ... and {} more", num_resolvents - 3);
        }
    }

    let mut target_count_dist = HashMap::new();
    for (_, resolvents) in &site_resolvents {
        *target_count_dist.entry(resolvents.len()).or_insert(0) += 1;
    }
    let mut sorted_dist: Vec<_> = target_count_dist.into_iter().collect();
    sorted_dist.sort_by_key(|(count, _)| *count);
    log::debug!("\nCall site target count distribution:");
    for (count, num_sites) in sorted_dist {
        log::debug!("  {count} targets: {num_sites} sites");
    }

    // Assign analysis - which functions have most assigns?
    let mut func_assigns = HashMap::new();
    for (site, _, _) in &facts.assign {
        let InsnSiteId { func_id, .. } = InsnSiteId::try_from(*site).unwrap();
        *func_assigns.entry(func_id).or_insert(0) += 1;
    }
    let mut sorted_assigns: Vec<_> = func_assigns.into_iter().collect();
    sorted_assigns.sort_by_key(|(_, count)| *count);
    log::debug!("\nTop 20 functions by number of assigns:");
    for (func_id, count) in sorted_assigns.iter().rev().take(20) {
        let func_name = id_map
            .and_then(|m| m.get_function(*func_id))
            .map(|f| f.0.as_ref())
            .unwrap_or("unknown");
        log::debug!("  {func_name} ({func_id:?}): {count} assigns");
    }

    // Path analysis
    let mut path_len_dist = HashMap::new();
    let mut path_examples: HashMap<usize, Vec<String>> = HashMap::new();
    for (path,) in &facts.paths {
        let s = path.to_dot_string();
        let len = path.len();
        *path_len_dist.entry(len).or_insert(0) += 1;
        let examples = path_examples.entry(len).or_default();
        if examples.len() < 2 {
            examples.push(s.to_string());
        }
    }
    let mut sorted_path_lens: Vec<_> = path_len_dist.into_iter().collect();
    sorted_path_lens.sort_by_key(|(len, _)| *len);
    log::debug!("\nPath length distribution:");
    for (len, count) in sorted_path_lens {
        let examples = &path_examples[&len];
        log::debug!(
            "  length {len}: {count} paths (e.g., {})",
            examples.join(", ")
        );
    }

    // Actual param analysis
    let mut site_actuals = HashMap::new();
    for (site, _, _) in &facts.actual_param {
        *site_actuals.entry(*site).or_insert(0) += 1;
    }
    let mut actual_count_dist = HashMap::new();
    for count in site_actuals.values() {
        *actual_count_dist.entry(*count).or_insert(0) += 1;
    }
    let mut sorted_actual_dist: Vec<_> = actual_count_dist.into_iter().collect();
    sorted_actual_dist.sort_by_key(|(count, _)| *count);
    log::debug!("\nActual params per call site distribution:");
    for (count, num_sites) in sorted_actual_dist {
        log::debug!("  {count} actuals: {num_sites} sites");
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, imports: &[&str]) -> AnalysisProject {
        AnalysisProject {
            name: name.to_string(),
            project_dir: std::path::PathBuf::from("projects").join(name),
            imports: imports.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// An import in both this project and a summary project, or in two summary projects, is
    /// observed once. Observed twice, every one of its symbols would have two targets and the
    /// bridge would call each ambiguous.
    #[test]
    fn a_shared_import_is_observed_once() {
        let app = project("app", &["app", "app__x86__libshared"]);
        let summaries = [
            project("xproj", &["app__x86__libshared", "app__x86__libx"]),
            project("yproj", &["app__x86__libx", "app__x86__liby"]),
        ];
        assert_eq!(
            summary_imports(&app, &summaries),
            [("xproj", "app__x86__libx"), ("yproj", "app__x86__liby")]
        );
    }

    /// The guardrail records its counts as a note, and adds a warning once the calls are many.
    #[test]
    fn merged_method_guardrail_pushes_its_counts() {
        let mut ids = facts::IdMap::default();
        let merged = "LA;->run()V";
        let target = ids.get_or_add_function(facts::Function(merged.into()));
        let other = ids.get_or_add_function(facts::Function("LB;->run()V".into()));
        let edges = |n: u64, to: facts::FunctionId| -> Vec<_> {
            (0..n)
                .map(|i| {
                    let site =
                        facts::PackedInsnSiteId::try_from_parts(other, facts::InsnId::new(i))
                            .unwrap();
                    (site, to)
                })
                .collect()
        };
        let live = [merged.to_string()];

        let mut call = edges(2, target);
        call.extend(edges(1, other));
        let mut notes = Notifications::default();
        merged_method_guardrail(&live, &call, &ids, &mut notes);
        let note = notes
            .of(&notifications::MERGED_METHOD_CALLS)
            .next()
            .expect("the counts");
        assert_eq!(notifications::property_u64(note, "edges"), Some(2));
        assert_eq!(notifications::property_u64(note, "callEdges"), Some(3));
        assert_eq!(notifications::property_u64(note, "liveMethods"), Some(1));
        assert_eq!(
            notes.of(&notifications::MERGED_METHOD_CALLS_HIGH).count(),
            0
        );

        let call = edges(MERGED_METHOD_CALL_EDGES as u64 + 1, target);
        let mut notes = Notifications::default();
        merged_method_guardrail(&live, &call, &ids, &mut notes);
        assert_eq!(
            notes.of(&notifications::MERGED_METHOD_CALLS_HIGH).count(),
            1
        );
    }
}
