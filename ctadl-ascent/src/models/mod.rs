/*! Model support

Loads model files and matches them against one program, appending what matched into a
[`ProgramModelMatches`]. That structure is the only thing a load produces; the loaders return
a [`ModelLoadReport`] alongside it for the Stage-1 counters the diagnostics need.
*/

use std::collections::BTreeMap;

use crate::error::{Error, ErrorContext};
use crate::facts::TaintDirection;
use crate::project::ArtifactLanguage;
use ctadl_ir::cir::call::{Dispatch, VirtualMethodTable};

pub mod codegen;
pub mod json_schema;
pub mod match_index;
pub mod matches;
pub mod portcullis;
pub mod spec;
pub mod stats;
#[doc(hidden)]
pub mod test_vmt;

pub use match_index::{DispatchKeys, ProgramMatchIndex};
pub use matches::{
    DeepPropagationMatch, DispatchKey, DispatchModel, DispatchPair, Disposition, EndpointMatch,
    ModelPort, ProgramModelMatches, PropagationMatch,
};
pub use portcullis::{
    Phase as PortcullisPhase, PortcullisFile, PortcullisMatcher, PortcullisModelSet,
    PortcullisReport, is_portcullis_path,
};
pub use spec::{
    BridgeSpec, Direction, ImportScope, PortPair, ProgramScope, ResolvedBridge, Severity, SideSpec,
};
pub use stats::{
    EndpointStats, IndexTimeModelCounts, MatchedFunctions, PropagationStats, UnmatchedReason,
};

#[cfg(test)]
mod tests;

/// The field the default models keep a mutated object's taint at, besides its own `#value`: no
/// source program can name it, and unlike `#value` it is memory, so a caller sees it
/// (`docs/portcullis.md`, "Object flow and taint flow"). Models name it `."#contents"`.
pub const CONTENTS_FIELD: &str = "#contents";

/// The built-in default model file for each [`VirtualMethodTable`] variant, as
/// `(name, source)`: what an index loads. `name` appears in error context and in provenance.
pub const DEFAULT_DSL_MODELS: &[(&str, &str)] = &[
    (
        "java-index.ctadl",
        include_str!("defaults/java-index.ctadl"),
    ),
    (
        "native-index.ctadl",
        include_str!("defaults/native-index.ctadl"),
    ),
    ("lua-index.ctadl", include_str!("defaults/lua-index.ctadl")),
    ("cil-index.ctadl", include_str!("defaults/cil-index.ctadl")),
    ("php-index.ctadl", include_str!("defaults/php-index.ctadl")),
];

/// Returns the built-in default models for the program `index` was built from, selected by its
/// import's language and its [`VirtualMethodTable`] variant.
///
/// The VMT decides for every language but C (see `native_code`): dex and jvm want the same file
/// and differ only in language, and `Unknown` gets nothing. An import never runs a match pass
/// over another language's generators.
///
/// This is deliberately *not* how a user's `in` scope is resolved. The pair is the right key for
/// "which shipped file"; `in` is the right key for "which import did the user mean", and it can
/// tell `dex` from `apk` from `jar`, which no shipped file distinguishes.
// TODO load summary parquet models as well as json. Such a decoder would build
// `PropagationMatch`es directly.
pub fn try_load_default_models(
    index: &ProgramMatchIndex<'_>,
    out: &mut ProgramModelMatches,
) -> Result<ModelLoadReport, Error> {
    log::trace!("load_models");
    let Some(set) = default_portcullis_models(index.scope.language, index.vmt())? else {
        return Ok(ModelLoadReport::default());
    };
    let facts = portcullis::program_facts(index, &set.needs());
    load_default_models_from_facts(set, &facts, out)
}

/// [`try_load_default_models`] over relations already built, for a caller that shares one
/// [`portcullis::relations::ProgramFacts`] between the defaults and the user's DSL files. `set` is
/// what [`default_portcullis_models`] returned for the program `facts` were built from, and the
/// facts must cover its [`portcullis::PortcullisModelSet::needs`].
pub fn load_default_models_from_facts(
    set: &portcullis::PortcullisModelSet,
    facts: &portcullis::relations::ProgramFacts,
    out: &mut ProgramModelMatches,
) -> Result<ModelLoadReport, Error> {
    let name = set
        .files
        .first()
        .map(|f| f.path.display().to_string())
        .unwrap_or_default();
    log::debug!("loading default models from {name}");
    // Both phases: the defaults are propagation-only, so `All` and `Index` name the same rules,
    // and a caller that hands them to a query gets what the file says rather than a phase
    // decision made here.
    let mut matcher = portcullis::PortcullisMatcher::new(set, portcullis::Phase::All);
    matcher.observe_facts(facts, out);
    matcher
        .finish(out)
        .map(ModelLoadReport::from_portcullis)
        .err_context(|| format!("loading default index models: {name}"))
}

/// The shipped DSL defaults, parsed and checked once per process rather than once per import.
/// Parallel to [`DEFAULT_DSL_MODELS`]. A file that does not parse keeps its rendered error.
static DEFAULT_DSL_SETS: std::sync::LazyLock<Vec<Result<portcullis::PortcullisModelSet, String>>> =
    std::sync::LazyLock::new(|| {
        DEFAULT_DSL_MODELS
            .iter()
            .map(|&(name, source)| {
                portcullis::PortcullisFile::from_text(name, source)
                    .map(|file| portcullis::PortcullisModelSet { files: vec![file] })
                    .map_err(|e| e.to_string())
            })
            .collect()
    });

/// The parsed DSL default an import of this language with this [`VirtualMethodTable`] selects;
/// see [`default_portcullis_model_file`]. An error only if a shipped file does not parse, which
/// is a build-time bug.
pub fn default_portcullis_models(
    language: Option<ArtifactLanguage>,
    vmt: &VirtualMethodTable,
) -> Result<Option<&'static portcullis::PortcullisModelSet>, Error> {
    let Some(index) = default_portcullis_index(language, vmt) else {
        return Ok(None);
    };
    match &DEFAULT_DSL_SETS[index] {
        Ok(set) => Ok(Some(set)),
        Err(message) => Err(Error::PortcullisModel(message.clone())).err_context(|| {
            format!(
                "loading default index models: {}",
                DEFAULT_DSL_MODELS[index].0
            )
        }),
    }
}

/// The DSL default an import of this language with this [`VirtualMethodTable`] selects: the one
/// [`try_load_default_models`] runs.
pub fn default_portcullis_model_file(
    language: Option<ArtifactLanguage>,
    vmt: &VirtualMethodTable,
) -> Option<(&'static str, &'static str)> {
    DEFAULT_DSL_MODELS
        .get(default_portcullis_index(language, vmt)?)
        .copied()
}

/// Which entry of [`DEFAULT_DSL_MODELS`] an import of this language with this
/// [`VirtualMethodTable`] selects.
fn default_portcullis_index(
    language: Option<ArtifactLanguage>,
    vmt: &VirtualMethodTable,
) -> Option<usize> {
    if native_code(language, vmt) {
        return Some(1);
    }
    // PHP and Python share Lua's name-based dispatch table, so only the language tells them
    // apart. Python has no default models.
    match language {
        Some(ArtifactLanguage::Php) => return Some(4),
        Some(ArtifactLanguage::Python) => return None,
        _ => {}
    }
    match &vmt.dispatch {
        Dispatch::Java { .. } => Some(0),
        Dispatch::Native => Some(1),
        Dispatch::Lua { .. } => Some(2),
        Dispatch::Cil { .. } => Some(3),
        Dispatch::Unknown => None,
    }
}

/// Whether an import is native code: what selects `native-index.ctadl` and what populates the
/// DSL's `allocator` relation, so the two always agree.
///
/// A `Dispatch::Native` table is a pcode import. A C import is native code too, but its table
/// stays `Dispatch::Unknown`: `Dispatch::Native` means the native half of a JNI bridge, and the
/// C frontend builds its table with [`VirtualMethodTable::named_by_ir`], as flowy does. The
/// table cannot tell C from flowy, so the language is consulted. A program with no import, such
/// as a synthesized one, has no language and falls back to the table alone.
pub(crate) fn native_code(language: Option<ArtifactLanguage>, vmt: &VirtualMethodTable) -> bool {
    matches!(vmt.dispatch, Dispatch::Native) || language == Some(ArtifactLanguage::C)
}

/// Load models from a file, through the DSL engine. A `.ctadl` / `.dl` file is loaded as
/// written; any other is a JSON / JSON5 / JSONL file and is migrated first (see
/// [`portcullis::PortcullisFile::read`]).
///
/// Both phases' heads are kept. A caller that keeps only one phase drives [`PortcullisMatcher`]
/// itself.
///
/// Everything the file matched is *appended* to `out`, which is what lets a caller accumulate
/// across every (import x model file) pair without a merge step.
pub fn try_load_models<P: AsRef<std::path::Path>>(
    index: &ProgramMatchIndex<'_>,
    path: P,
    out: &mut ProgramModelMatches,
) -> Result<ModelLoadReport, Error> {
    let report = portcullis::try_load_portcullis_models(index, path, portcullis::Phase::All, out)?;
    Ok(ModelLoadReport::from_portcullis(report))
}

/// What one model-file load recorded *besides* the matches themselves.
///
/// The matches go into the caller's [`ProgramModelMatches`]; these are the Stage-1 counters
/// the diagnostics need, which belong to the load rather than to the accumulated match set.
#[derive(Debug, Default, Clone)]
pub struct ModelLoadReport {
    /// What each (generator index, direction) matched -- see [`EndpointStats`]. Key presence
    /// means the generator declared a port of that direction; a zero `endpoints_matched` means
    /// it matched nothing, which `cli::query` turns into a `CTADL0004` SARIF notification.
    ///
    /// Not keyed by model file; see [`portcullis_endpoint_stats`].
    pub endpoint_stats: BTreeMap<(usize, TaintDirection), EndpointStats>,
    /// [`Self::endpoint_stats`] for the generators that declare a sanitizer, keyed by generator
    /// index alone. See [`portcullis_sanitizer_stats`].
    pub sanitizer_stats: BTreeMap<usize, EndpointStats>,
    /// How many generators declared an index-time-only construct. Lets `ctadl query` say once
    /// that it is ignoring them instead of dropping them in silence.
    pub index_time_models: IndexTimeModelCounts,
    /// Per generator, what its `where` selected: the functions its rules' heads anchored at,
    /// with a capped sample of their names.
    pub matched: BTreeMap<usize, MatchedFunctions>,
    /// Per generator, what its `propagation` list declared and emitted.
    pub propagation_stats: BTreeMap<usize, PropagationStats>,
    /// Per generator, how many `model.access_paths` entries were registered.
    pub declared_path_stats: BTreeMap<usize, usize>,
    /// The DSL engine's own report, which every load is (a JSON file through its migration).
    /// The counters above are projected from it so every diagnostic surface reads one shape — a
    /// rule's label plays the part of a generator index, and is one for a migrated file — and
    /// this carries what has no JSON counterpart.
    pub portcullis: Option<portcullis::PortcullisReport>,
}

impl ModelLoadReport {
    /// Projects a DSL load onto the counters the diagnostics read.
    ///
    /// A rule index stands in for a generator index: both name "the *n*th thing in this file",
    /// which is what `CTADL0004` and the JSON error messages report.
    pub fn from_portcullis(report: portcullis::PortcullisReport) -> Self {
        let mut endpoint_stats: BTreeMap<(usize, TaintDirection), EndpointStats> = BTreeMap::new();
        let mut sanitizer_stats: BTreeMap<usize, EndpointStats> = BTreeMap::new();
        let mut matched: BTreeMap<usize, MatchedFunctions> = BTreeMap::new();
        let mut propagation_stats: BTreeMap<usize, PropagationStats> = BTreeMap::new();
        let mut declared_path_stats: BTreeMap<usize, usize> = BTreeMap::new();
        for file in &report.files {
            for (key, stats) in portcullis_endpoint_stats(file) {
                endpoint_stats.entry(key).or_default().merge(&stats);
            }
            for (key, stats) in portcullis_sanitizer_stats(file) {
                sanitizer_stats.entry(key).or_default().merge(&stats);
            }
            // Keyed by label, so a JSON generator migrated to several rules — one per disjunct
            // of its `where` — reports once, as the union of its rules.
            for (&i, stats) in file.labels.iter().zip(&file.rules) {
                if stats.propagation_heads > 0 {
                    propagation_stats
                        .entry(i)
                        .or_default()
                        .merge(&PropagationStats {
                            ports_declared: stats.propagation_heads,
                            rows: stats.propagations,
                            deep_rows: stats.deep_propagations,
                        });
                }
                if stats.declared_paths > 0 {
                    *declared_path_stats.entry(i).or_default() += stats.declared_paths;
                }
                // A rule's match set is the functions its heads anchored at: a rule with an
                // unconstrained `fun(F)` enumerates, so the count is exact and only the *names*
                // are capped. Over two rules of one generator the counts sum, so a function both
                // select counts twice.
                let rule_matched = MatchedFunctions {
                    total: stats.functions,
                    names: stats.matched_functions.clone(),
                };
                matched
                    .entry(i)
                    .or_default()
                    .merge(&rule_matched, portcullis::emit::MATCHED_SAMPLE_CAP);
            }
        }
        let totals = report.totals();
        Self {
            endpoint_stats,
            sanitizer_stats,
            index_time_models: IndexTimeModelCounts {
                propagations: report
                    .files
                    .iter()
                    .flat_map(|f| f.by_label())
                    .filter(|(_, rules)| rules.iter().any(|r| r.propagation_heads > 0))
                    .count(),
                bridges: totals.bridges,
                modes: report
                    .files
                    .iter()
                    .flat_map(|f| f.by_label())
                    .filter(|(_, rules)| rules.iter().any(|r| r.modes > 0))
                    .count(),
            },
            matched,
            propagation_stats,
            declared_path_stats,
            portcullis: Some(report),
        }
    }
}

/// The source/sink counters one DSL file's rules project onto, keyed `(label, direction)`: one
/// entry per direction a rule declares a head in. Two rules with one label — the disjuncts of
/// one JSON generator — yield two entries under one key, for the caller to
/// [`EndpointStats::merge`].
///
/// The key names a rule within this file only: two model files that number their rules the
/// same yield the same keys, so stats gathered across files have to be re-keyed by file.
pub fn portcullis_endpoint_stats(
    file: &portcullis::PortcullisFileReport,
) -> impl Iterator<Item = ((usize, TaintDirection), EndpointStats)> + '_ {
    file.labels.iter().zip(&file.rules).flat_map(|(&i, stats)| {
        [
            (stats.source_heads, stats.sources, TaintDirection::Forward),
            (stats.sink_heads, stats.sinks, TaintDirection::Backward),
        ]
        .into_iter()
        .filter(|&(declared, _, _)| declared > 0)
        .map(move |(declared, rows, direction)| ((i, direction), port_stats(declared, rows, stats)))
    })
}

/// [`portcullis_endpoint_stats`] for the rules that declare a sanitizer, keyed by label alone:
/// a sanitizer has no direction.
pub fn portcullis_sanitizer_stats(
    file: &portcullis::PortcullisFileReport,
) -> impl Iterator<Item = (usize, EndpointStats)> + '_ {
    file.labels
        .iter()
        .zip(&file.rules)
        .filter(|(_, stats)| stats.sanitizer_heads > 0)
        .map(|(&i, stats)| {
            (
                i,
                port_stats(stats.sanitizer_heads, stats.sanitizers, stats),
            )
        })
}

/// One rule's counters for the `declared` heads of one kind, which matched `rows` ports.
fn port_stats(declared: usize, rows: usize, stats: &portcullis::RuleStats) -> EndpointStats {
    let mut entry = EndpointStats {
        ports_declared: declared,
        endpoints_matched: rows,
        functions_matched: stats.functions,
        ..Default::default()
    };
    if rows == 0 && !stats.missed_globals.is_empty() {
        for name in &stats.missed_globals {
            entry
                .unmatched
                .insert(UnmatchedReason::GlobalNotFound(name.clone()));
        }
    } else if rows == 0 && stats.missed_locals.is_empty() {
        entry.unmatched.insert(UnmatchedReason::NoFunctionMatched);
    } else if rows == 0 {
        // The functions the `local` atom was asked about are the ones the rest of the
        // body selected; none of the heads anchored at one.
        for (name, functions) in &stats.missed_locals {
            entry.functions_matched = entry.functions_matched.max(*functions);
            entry
                .unmatched
                .insert(UnmatchedReason::LocalNotFound(name.clone()));
        }
    }
    entry
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FormalIndexTypeTag {
    /// Index of a formal for the builder
    Index,
    /// Return value
    Return,
    /// A global, by its name (`G::self`): a port that is a path rooted at the global, anchored at
    /// no function (G7).
    Global(crate::facts::GlobalId),
    /// Any parameter (excluding return and global)
    AnyArgument,
    /// A named local variable, selected by source name (`Variable(name)`). The resolved base
    /// `LocalIdx` is carried out-of-band in the endpoint's `local_index` column, not in `index`.
    Local,
}
