/*! Format taint results

The taint engine produces taint information for each vertex in the target program. The goal of
this module is to compute location information for each tainted vertex and instruction. Since
most frontends only store instruction location information (as opposed to locations for each
variable access), we focus on instruction locations.

The main entry point is [`format_sarif`]. It reads the last query and formats its results in SARIF.

Format has four profiles:
- Human (the default)
- Machine
- Agent
- Debug

The human profile is designed for loading results into a visualizer for a human to look at.
It emphasizes clarity and the important steps that explain the finding.
The agent profile is almost an extension of the human, including sources & sinks found &
details of exactly what is tainted in each place. It's intended to communicate high level
findings as well as how exactly to reason about the chain. It also includes functions that
absorb taint, which allows agents to produce their own models to further the analysis.
The machine profile contains explicit detail about each individual finding -- tainted
instructions -- while keeping the SARIF output compact for programmatic consumers.
The debug profile contains as much information as has been useful for debugging.

*/
use std::fs::File;
use std::path;
use std::sync::Arc;

use ctadl_ir::graph::{Annotation, DirectedGraph, LabeledSuccessors, find_annotated_path_to_set};
use datafusion::arrow::array::{StringViewArray, UInt8Array, UInt32Array, UInt64Array};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::datasource::MemTable;
use datafusion::prelude::*;
use derive_builder::Builder;
use memmap::MmapOptions;
use packed_struct::prelude::*;
use serde::{Deserialize, Serialize};
use serde_sarif::sarif::{
    Address, ArtifactLocation, CodeFlow, ConfigurationOverride, Invocation, Location,
    LogicalLocation, Message, MultiformatMessageString, Notification, PhysicalLocation,
    PropertyBag, Region, ReportingConfiguration, ReportingDescriptor, ReportingDescriptorReference,
    Result as SarifResult, ResultKind, ResultLevel, Run, ThreadFlow, ThreadFlowLocation, Tool,
};
use source_info::FileSpanId;
use source_info::{LineMap, offset_to_line_column};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

pub use ctadl_import::sarif::utc_timestamp;
use ctadl_import::sarif::{
    notification, notification_descriptor, notification_descriptor_multi,
    notification_with_message_id,
};

use crate::error::{Error, ErrorContext};
use crate::facts::schema;
use crate::facts::{
    CallArgId, FlowEdge, FlowVariable, FlowVertex, FormalIndex, FunctionId, ImportId, InsnId,
    InsnSiteId, Label, PackedInsnSiteId, Path, TaintDirection, TaintState,
};
use crate::models::{EndpointStats, UnmatchedReason};
use crate::project::{AnalysisProject, ArtifactLanguage};
use crate::query_engine::QueryEndpoint;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize, Deserialize, Default)]
pub enum SarifProfile {
    #[default]
    Human,
    Agent,
    Machine,
    Debug,
}

/// One instruction's source location, as the index recorded it.
///
/// The [`FileSpanId`] indexes the source-info database of `import` and of no other (see
/// [`crate::facts::ImportId`]); `(func, insn)` identify the instruction project-wide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceSpan {
    pub span: FileSpanId,
    pub import: ImportId,
    pub func: FunctionId,
    pub insn: InsnId,
}

impl SourceSpan {
    /// What identifies this location among the project's imports. Two imports number their
    /// spans independently, so the span alone is not a key: span 7 exists in each of them and
    /// denotes a different line in every one.
    pub fn key(&self) -> SpanKey {
        (self.import, self.span)
    }
}

/// A source span qualified by the import that numbered it. See [`SourceSpan::key`].
pub type SpanKey = (ImportId, FileSpanId);

/// One import of the project being formatted, as [`ImportId`] resolves it.
pub struct ImportSource {
    pub id: ImportId,
    /// Name in the store, as `ctadl index` recorded it.
    pub name: String,
    /// Directory holding this import's source-info parquet tables.
    pub source_info_dir: path::PathBuf,
    pub language: ArtifactLanguage,
    /// Base address the disassembler loaded the artifact at, if known. Used to
    /// emit `relativeAddress` (the section-relative offset) alongside the
    /// absolute instruction address in binary SARIF locations.
    pub image_base: Option<i64>,
    /// Absolute path of the artifact this import was made from, as `ctadl import` resolved it.
    /// It is what makes a source location's URI mean something to a reader: see
    /// [`Self::uri_base`]. `None` for an artifact that is not a filesystem path (a
    /// `ghidra://` project URL).
    pub artifact_path: Option<path::PathBuf>,
}

impl ImportSource {
    /// The directory this import's SARIF URIs are written relative to: the artifact's *parent*,
    /// so every URI leads with the artifact's own name.
    ///
    /// A URI is supposed to say where a finding is *within the thing that was scanned*, not
    /// where that thing happened to sit on the machine that scanned it. The absolute path is
    /// not thrown away: it is published once per import in `run.originalUriBaseIds`, under
    /// [`Self::uri_base_id`], which is exactly the indirection SARIF §3.4.4 defines for this.
    fn uri_base(&self) -> Option<&path::Path> {
        self.artifact_path.as_deref().and_then(|p| p.parent())
    }

    /// The `uriBaseId` symbol naming [`Self::uri_base`] in `run.originalUriBaseIds`. One per
    /// import: a project's imports are rooted in unrelated directories, so a single base
    /// would only be right for one of them.
    fn uri_base_id(&self) -> String {
        format!("IMPORT_{}", self.name)
    }
}

pub struct ProjectContext<'a, P: AsRef<path::Path>> {
    pub source_spans: &'a [SourceSpan],
    pub index_dir: P,
    /// Every import of the project, each holding the source-info database its own spans are
    /// numbered in. Results are rendered once, against the right one.
    pub imports: &'a [ImportSource],
    pub details_by_span: &'a BTreeMap<SpanKey, Vec<(Label, FunctionId, FlowVariable, Path)>>,
    pub facts: &'a FormatFacts,
    pub taint_results: &'a TaintAnalysisResults,
}

// SARIF rule identifier for any tainted path result
const TAINTED_PATH_RULE_ID: &str = "C0001.tainted-path";
const TAINTED_PATH_RULE_NAME: &str = "Tainted paths";
const TAINTED_PATH_RULE_DESCRIPTION: &str = "A path of tainted data flow";

// SARIF rule identifier for any tainted instruction result
const TAINTED_INSTRUCTION_RULE_ID: &str = "C0002.tainted-instruction";
const TAINTED_INSTRUCTION_RULE_NAME: &str = "Tainted instructions";
const TAINTED_INSTRUCTION_RULE_DESCRIPTION: &str = "An instruction with tainted data";

// SARIF rule identifiers for taint source and sink
const TAINT_SOURCE_RULE_ID: &str = "C0003.taint-source";
const TAINT_SOURCE_RULE_NAME: &str = "Tainted data sources";
const TAINT_SOURCE_RULE_DESCRIPTION: &str = "Tainted data source";

const TAINT_SINK_RULE_ID: &str = "C0004.taint-sink";
const TAINT_SINK_RULE_NAME: &str = "Tainted data sink";
const TAINT_SINK_RULE_DESCRIPTION: &str = "Tainted data sinks";

// SARIF rule identifiers for tainted data and almost-path functions
const TAINTED_DATA_RULE_ID: &str = "C0005.tainted-data";
const TAINTED_DATA_RULE_NAME: &str = "Tainted data";
const TAINTED_DATA_RULE_DESCRIPTION: &str = "Tainted variables and fields";

const ALMOST_PATH_FUNCTION_RULE_ID: &str = "C0006.almost-path-function";
const ALMOST_PATH_FUNCTION_RULE_NAME: &str = "Almost-path function";
const ALMOST_PATH_FUNCTION_RULE_DESCRIPTION: &str = "A function which contains source-tainted and sink-tainted data, which means there's 'almost' a path between them.";

const ABSORBING_FUNCTION_RULE_ID: &str = "C0007.absorbing-function";
const ABSORBING_FUNCTION_RULE_NAME: &str = "Absorbing functions";
const ABSORBING_FUNCTION_RULE_DESCRIPTION: &str = "An external function that receives tainted data";

// Notification descriptor ids (SARIF §3.19.24, referenced from
// `invocation.toolConfigurationNotifications` / `toolExecutionNotifications`). The
// `CTADL00xx` block describes how the query was *configured*; the `CTADL01xx` block
// describes what running it *did*. See `notification_descriptors` for the message
// strings, and `build_invocation` for the conditions. Ids from `CTADL0104` on belong to the
// index's notifications (`ctadl_import::notifications`).
const NOTIF_NO_ENDPOINTS: &str = "CTADL0001.no-endpoints-configured";
const NOTIF_NO_SOURCES_CONFIGURED: &str = "CTADL0002.no-sources-configured";
const NOTIF_NO_SINKS_CONFIGURED: &str = "CTADL0003.no-sinks-configured";
const NOTIF_GENERATOR_DEAD: &str = "CTADL0004.generator-matched-nothing";
const NOTIF_FUNCTION_NOT_INDEXED: &str = "CTADL0005.endpoint-function-not-indexed";
const NOTIF_NO_SOURCES_MATCHED: &str = "CTADL0006.no-sources-matched";
const NOTIF_NO_SINKS_MATCHED: &str = "CTADL0007.no-sinks-matched";
const NOTIF_NO_INDEX: &str = "CTADL0008.no-index-model-check-only";
const NOTIF_SCOPE_EXCLUDED: &str = "CTADL0009.generator-scope-excluded";
const NOTIF_BRIDGE_DIAGNOSIS: &str = "CTADL0010.bridge-model-diagnosis";
const NOTIF_GENERATOR_MATCHED: &str = "CTADL0011.generator-matched";
const NOTIF_MODEL_FILE_ERROR: &str = "CTADL0012.model-file-error";
const NOTIF_MATCH_SUMMARY: &str = "CTADL0100.endpoint-match-summary";
const NOTIF_PATHS_DISABLED: &str = "CTADL0101.path-generation-disabled";
const NOTIF_NO_PATHS: &str = "CTADL0102.no-paths-found";
const NOTIF_PATH_DROPPED: &str = "CTADL0103.path-dropped-no-location";

/// Everything the SARIF writer needs to explain what the query *did*, independent of what
/// it *found*. Assembled in `cli::query`, which is the only place that sees both the model
/// files and the resolved endpoints.
///
/// The `_declared` counts are model *ports* — one per `sources`/`sinks` entry, plus one per
/// flowy endpoint; the `_matched` counts are the post-fan-out `QueryEndpoint`s those ports
/// resolved to. One port can match many functions, so the two are not equal, but they are
/// the two ends of one fan-out and every message that prints them names which is which.
#[derive(Debug, Default, Clone)]
pub struct QueryDiagnostics {
    /// What Stage 1 did, keyed by (model file, generator index, direction). A zero
    /// `endpoints_matched` is a generator that declared a port and matched nothing.
    pub generator_stats: BTreeMap<(path::PathBuf, usize, TaintDirection), EndpointStats>,
    /// Names Stage 1 matched that the index does not contain (see [`BuiltEndpoints`]).
    ///
    /// [`BuiltEndpoints`]: crate::query_engine::BuiltEndpoints
    pub unresolved_functions: BTreeSet<String>,
    pub sources_declared: usize,
    pub sinks_declared: usize,
    pub sources_matched: usize,
    pub sinks_matched: usize,
    pub command_line: String,
    pub arguments: Vec<String>,
    /// SARIF-format UTC timestamp; see [`utc_timestamp`].
    pub start_time_utc: String,
    /// The index's `notifications.sarif`, copied into the run as they are.
    pub index_notifications: ctadl_import::notifications::Notifications,
    /// Set only when the project had no index and the run checked the model files against the
    /// imported programs instead. See [`ModelCheck`], and `cli::query` for when that happens.
    pub model_check: Option<ModelCheck>,
}

/// What Stage 1 alone could say about the model files, when there was no index to run Stage 2
/// against.
///
/// Everything here is a *configuration* fact -- what the files declare and what the imported
/// programs matched -- which is why it lands in `invocation.toolConfigurationNotifications`
/// beside the ordinary `CTADL00xx` block rather than in a report of its own. The counts in
/// [`QueryDiagnostics`] mean the same thing they always did, with one caveat this type's
/// `CTADL0008` states in the file: `sources_matched`/`sinks_matched` are Stage-1 rows, before
/// the call-site fan-out and wildcard expansion that need an index.
#[derive(Debug, Default, Clone)]
pub struct ModelCheck {
    /// Each import the files were matched against, as `(name, functions in its IR)`.
    pub imports: Vec<(String, usize)>,
    /// A file that could not be read, or a generator whose shape is wrong. Neither ends the
    /// check: the rest of the file, and every other file, is still reported.
    pub file_errors: Vec<ModelFileError>,
    /// Generators whose `in` clause admits none of the imports. Not the same condition as
    /// matching nothing, and reported separately so it cannot be read as one.
    pub scope_excluded: Vec<ScopeExcluded>,
    /// What each generator's `where` selected. Note-level: this is the answer to "does this
    /// `where` select anything", which is the question the check exists to answer.
    pub matched: Vec<GeneratorMatch>,
    /// Generators declaring an index-time construct that matched nothing.
    pub index_time_dead: Vec<IndexTimeDead>,
    /// A bridge that paired nothing in the checked imports.
    pub bridges: Vec<BridgeDiagnosis>,
}

/// A model file that could not be read, or a generator in it whose shape is wrong.
#[derive(Debug, Clone)]
pub struct ModelFileError {
    /// `None` for an error that belongs to the run rather than to one file -- an import that
    /// would not load, say. It then gets no location, because there is no file to point at.
    pub file: Option<path::PathBuf>,
    pub message: String,
}

/// A generator no named import's scope admits.
#[derive(Debug, Clone)]
pub struct ScopeExcluded {
    pub file: path::PathBuf,
    pub index: usize,
    /// The scope, as the attribute tests a rule would write: `language = "dex"`.
    pub scope: Option<String>,
}

/// What one generator's `where` selected, summed over the imports.
#[derive(Debug, Clone)]
pub struct GeneratorMatch {
    pub file: path::PathBuf,
    pub index: usize,
    /// The generator's `find`, which says what unit `total` counts: functions, or the callees
    /// of call sites.
    pub find: Option<String>,
    pub total: usize,
    /// A few of the matched names, for a reader checking that the `where` selected what was
    /// meant.
    pub sample: Vec<String>,
}

/// A generator declaring a construct `ctadl index` consumes, which matched nothing.
#[derive(Debug, Clone)]
pub struct IndexTimeDead {
    pub file: path::PathBuf,
    pub index: usize,
    /// What it declares, as the notification names it: `propagation`.
    pub kind: String,
}

/// One bridge's verdict.
#[derive(Debug, Clone)]
pub struct BridgeDiagnosis {
    pub file: path::PathBuf,
    pub index: usize,
    pub message: String,
}

/// What happened to the `C0001.tainted-path` rule this run. Exactly one of these holds, and
/// it is what the single non-`fail` `C0001` result (if any) reports — see
/// [`path_status_result`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum PathOutcome {
    /// The profile does not perform path search at all, so the rule did not run.
    Disabled,
    /// One end of the query was empty, so the rule could not be evaluated. Carries the
    /// human-readable reason.
    NotApplicable(String),
    /// Both ends matched and the search completed without finding a flow.
    NoneFound,
    /// Flows were found and reported as `kind: "fail"` results.
    Found(usize),
}

/// Counts collected while assembling path results, for the `CTADL01xx` notifications.
#[derive(Debug, Default, Clone, Copy)]
struct PathStats {
    /// `C0001` results actually emitted.
    reported: usize,
    /// Paths that were found but discarded for want of a resolvable reporting location.
    dropped_no_location: usize,
}

/// Assemble `run.invocations[0]`: the configuration and execution notifications, the rules
/// the profile turned off, and the whole-run status.
///
/// Per SARIF §3.20.21/§3.20.22 the presence of any `error`-level notification means the run
/// failed, so `execution_successful` is exactly "no error notification was emitted", and the
/// caller sets a non-zero process exit code to match (§3.58.6).
fn build_invocation(
    diagnostics: &QueryDiagnostics,
    profile: SarifProfile,
    outcome: &PathOutcome,
    path_stats: PathStats,
) -> Invocation {
    let mut config_notifications: Vec<Notification> = Vec::new();
    let mut exec_notifications: Vec<Notification> = Vec::new();

    let model_files: BTreeSet<&path::Path> = diagnostics
        .generator_stats
        .keys()
        .map(|(f, _, _)| f.as_path())
        .collect();

    // --- Configuration: what the models declared (§3.20.22). ---
    // First, because it says what every count below it does and does not mean. `associatedRule`
    // for the same reason `CTADL0006`/`CTADL0007` carry it: this is why `C0001` was not
    // evaluated.
    if let Some(check) = &diagnostics.model_check {
        // "no program" is a real outcome -- every import failed to load, and the errors below
        // say why -- so it gets said rather than rendered as an empty list.
        let described = if check.imports.is_empty() {
            "no program could be loaded".to_string()
        } else {
            check
                .imports
                .iter()
                .map(|(name, functions)| format!("{name} ({functions} function(s))"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut notif = notification(
            NOTIF_NO_INDEX,
            "error",
            vec![described.clone(), check.imports.len().to_string()],
            format!(
                "The project has no index, so no taint analysis ran. The model files were \
                 matched against the imported program(s) instead -- {described} -- and the \
                 notifications below report what they select. These are model-matching results \
                 only: call-site fan-out, 'arg(_)' expansion and sink wildcard expansion \
                 need the index, a matched name can still be absent from it, and bridge pairs \
                 are not counted. Run `ctadl index` for a real query."
            ),
            BTreeMap::from([
                (
                    "imports".to_string(),
                    serde_json::json!(
                        check
                            .imports
                            .iter()
                            .map(|(name, _)| name.clone())
                            .collect::<Vec<_>>()
                    ),
                ),
                (
                    "functions".to_string(),
                    serde_json::json!(check.imports.iter().map(|(_, n)| n).sum::<usize>()),
                ),
            ]),
        );
        notif.associated_rule = Some(
            ReportingDescriptorReference::builder()
                .id(TAINTED_PATH_RULE_ID.to_string())
                .build(),
        );
        config_notifications.push(notif);

        // CTADL0012: a file the check could not read, or a generator whose shape is wrong.
        // `ctadl query` normally fails on these; here they are reported and the check goes on,
        // because a linter that stops at the first typo is no linter.
        for error in &check.file_errors {
            let file = error.file.as_ref().map(|f| f.display().to_string());
            let notif = notification(
                NOTIF_MODEL_FILE_ERROR,
                "error",
                vec![file.clone().unwrap_or_default(), error.message.clone()],
                match &file {
                    Some(file) => format!("Model file '{file}': {}", error.message),
                    None => format!("Checking the model files: {}", error.message),
                },
                match &file {
                    Some(file) => {
                        BTreeMap::from([("modelFile".to_string(), serde_json::json!(file))])
                    }
                    None => BTreeMap::new(),
                },
            );
            config_notifications.push(match &error.file {
                Some(file) => at_file(notif, file),
                None => notif,
            });
        }
    }

    if diagnostics.sources_declared == 0 && diagnostics.sinks_declared == 0 {
        config_notifications.push(notification(
            NOTIF_NO_ENDPOINTS,
            "error",
            vec![model_files.len().to_string()],
            format!(
                "No taint sources or sinks were configured ({} model file(s) loaded, no \
                 built-in endpoints), so the query has nothing to search for.",
                model_files.len()
            ),
            BTreeMap::from([(
                "modelFiles".to_string(),
                serde_json::json!(model_files.len()),
            )]),
        ));
    } else if diagnostics.sources_declared == 0 {
        config_notifications.push(notification(
            NOTIF_NO_SOURCES_CONFIGURED,
            "error",
            vec![diagnostics.sinks_declared.to_string()],
            format!(
                "No taint sources were configured, but {} sink port(s) were declared. A taint \
                 query with no source is vacuous.",
                diagnostics.sinks_declared
            ),
            BTreeMap::from([(
                "sinksDeclared".to_string(),
                serde_json::json!(diagnostics.sinks_declared),
            )]),
        ));
    } else if diagnostics.sinks_declared == 0 {
        config_notifications.push(notification(
            NOTIF_NO_SINKS_CONFIGURED,
            "error",
            vec![diagnostics.sources_declared.to_string()],
            format!(
                "No taint sinks were configured, but {} source port(s) were declared. A taint \
                 query with no sink is vacuous.",
                diagnostics.sources_declared
            ),
            BTreeMap::from([(
                "sourcesDeclared".to_string(),
                serde_json::json!(diagnostics.sources_declared),
            )]),
        ));
    }

    // CTADL0004: a generator that declared a port and produced no endpoint. The
    // notification points at the model *file* — `EndpointMatch` carries no provenance and
    // serde_json gives no spans, so there is no line/column to point at. Which of the
    // several ways it can produce nothing happened is what `unmatched_message` reports:
    // "matched no function" is only one of them.
    let mut unmatched_declarations = 0usize;
    let mut ports_unmatched = 0usize;
    for ((file, index, direction), stats) in &diagnostics.generator_stats {
        if stats.endpoints_matched > 0 {
            continue;
        }
        unmatched_declarations += 1;
        ports_unmatched += stats.ports_declared;
        let direction = match direction {
            TaintDirection::Forward => "source",
            TaintDirection::Backward => "sink",
        };
        let file_display = file.display().to_string();
        let detail = unmatched_message(*index, &file_display, direction, stats);
        let mut properties = BTreeMap::from([
            ("generatorIndex".to_string(), serde_json::json!(index)),
            ("direction".to_string(), serde_json::json!(direction)),
            (
                "portsDeclared".to_string(),
                serde_json::json!(stats.ports_declared),
            ),
            (
                "functionsMatched".to_string(),
                serde_json::json!(stats.functions_matched),
            ),
            ("reason".to_string(), serde_json::json!(detail.message_id)),
        ]);
        if let Some(name) = &detail.variable {
            properties.insert("variableName".to_string(), serde_json::json!(name));
        }
        config_notifications.push(at_file(
            notification_with_message_id(
                NOTIF_GENERATOR_DEAD,
                detail.message_id,
                "warning",
                detail.arguments,
                detail.text,
                properties,
            ),
            file,
        ));
    }

    // The rest of what the no-index check found. Every one of these points at a model file and
    // names a generator by the same index the JSON errors and `CTADL0004` use.
    if let Some(check) = &diagnostics.model_check {
        // CTADL0009: never evaluated, which is not the same as evaluated and matching nothing.
        // Stage 1 returns early for a generator whose scope excludes the import, leaving no
        // stats at all -- indistinguishable from dead if this went unsaid.
        for excluded in &check.scope_excluded {
            let file = excluded.file.display().to_string();
            let index = excluded.index;
            let scope = excluded.scope.clone().unwrap_or_default();
            config_notifications.push(at_file(
                notification(
                    NOTIF_SCOPE_EXCLUDED,
                    "warning",
                    vec![index.to_string(), file.clone(), scope.clone()],
                    format!(
                        "Model rule {index} in '{file}' is scoped to {scope}, which admits none \
                         of the programs checked, so it was never evaluated against any of them."
                    ),
                    BTreeMap::from([
                        ("generatorIndex".to_string(), serde_json::json!(index)),
                        ("scope".to_string(), serde_json::json!(scope)),
                    ]),
                ),
                &excluded.file,
            ));
        }

        // CTADL0004, for the half of a model file `ctadl index` consumes rather than `ctadl
        // query`. Same condition, same descriptor, its own message: what it contributes
        // nothing to is the *index*.
        for dead in &check.index_time_dead {
            let file = dead.file.display().to_string();
            let (index, kind) = (dead.index, &dead.kind);
            config_notifications.push(at_file(
                notification_with_message_id(
                    NOTIF_GENERATOR_DEAD,
                    DEAD_INDEX_TIME,
                    "warning",
                    vec![index.to_string(), file.clone(), kind.clone()],
                    format!(
                        "Model rule {index} in '{file}' declares a {kind}, but its body matched \
                         no function in the program, so it will contribute nothing when the \
                         project is indexed."
                    ),
                    BTreeMap::from([
                        ("generatorIndex".to_string(), serde_json::json!(index)),
                        ("declarationKind".to_string(), serde_json::json!(kind)),
                        ("reason".to_string(), serde_json::json!(DEAD_INDEX_TIME)),
                    ]),
                ),
                &dead.file,
            ));
        }

        // CTADL0010: a bridge that paired nothing, as a warning. No pair count: pairing needs
        // the fact base.
        for bridge in &check.bridges {
            let file = bridge.file.display().to_string();
            config_notifications.push(at_file(
                notification(
                    NOTIF_BRIDGE_DIAGNOSIS,
                    "warning",
                    vec![
                        bridge.index.to_string(),
                        file.clone(),
                        bridge.message.clone(),
                    ],
                    format!(
                        "Model rule {} in '{file}': {}",
                        bridge.index, bridge.message
                    ),
                    BTreeMap::from([(
                        "generatorIndex".to_string(),
                        serde_json::json!(bridge.index),
                    )]),
                ),
                &bridge.file,
            ));
        }

        // CTADL0011: the live generators. A count of what a `where` selected is the answer a
        // reader came for, and it is not deducible from the silence of the notifications above.
        for matched in &check.matched {
            let file = matched.file.display().to_string();
            let index = matched.index;
            let unit = if matched.find.as_deref() == Some("callsites") {
                "callee"
            } else {
                "function"
            };
            let sample = if matched.sample.is_empty() {
                String::new()
            } else {
                format!(" (e.g. {})", matched.sample.join(", "))
            };
            let count = format!("{} {unit}(s)", matched.total);
            let properties = BTreeMap::from([
                ("generatorIndex".to_string(), serde_json::json!(index)),
                ("unit".to_string(), serde_json::json!(unit)),
                ("sample".to_string(), serde_json::json!(matched.sample)),
                ("matched".to_string(), serde_json::json!(matched.total)),
            ]);
            config_notifications.push(at_file(
                notification(
                    NOTIF_GENERATOR_MATCHED,
                    "note",
                    vec![
                        index.to_string(),
                        file.clone(),
                        count.clone(),
                        sample.clone(),
                    ],
                    format!("Model rule {index} in '{file}' matched {count}{sample}."),
                    properties,
                ),
                &matched.file,
            ));
        }
    }

    // CTADL0005: Stage 1 matched a name that Stage 2 could not resolve against the index.
    for name in &diagnostics.unresolved_functions {
        config_notifications.push(notification(
            NOTIF_FUNCTION_NOT_INDEXED,
            "warning",
            vec![name.clone()],
            format!(
                "Function '{name}' was matched by a model but is not present in the index, so \
                 its source/sink endpoints were dropped."
            ),
            BTreeMap::from([("function".to_string(), serde_json::json!(name))]),
        ));
    }

    // CTADL0006/0007: declared but nothing survived to a `QueryEndpoint`. These carry
    // `associatedRule` (§3.58.3) because they explain why `C0001` could not be evaluated.
    let associate_c0001 = |mut notif: Notification| -> Notification {
        notif.associated_rule = Some(
            ReportingDescriptorReference::builder()
                .id(TAINTED_PATH_RULE_ID.to_string())
                .build(),
        );
        notif
    };
    if diagnostics.sources_declared > 0 && diagnostics.sources_matched == 0 {
        config_notifications.push(associate_c0001(notification(
            NOTIF_NO_SOURCES_MATCHED,
            "error",
            vec![diagnostics.sources_declared.to_string()],
            format!(
                "{} source port(s) were declared but none of them matched anything in the \
                 program, so no taint could be seeded.",
                diagnostics.sources_declared
            ),
            BTreeMap::from([(
                "sourcesDeclared".to_string(),
                serde_json::json!(diagnostics.sources_declared),
            )]),
        )));
    }
    if diagnostics.sinks_declared > 0 && diagnostics.sinks_matched == 0 {
        config_notifications.push(associate_c0001(notification(
            NOTIF_NO_SINKS_MATCHED,
            "error",
            vec![diagnostics.sinks_declared.to_string()],
            format!(
                "{} sink port(s) were declared but none of them matched anything in the \
                 program, so no flow could be detected.",
                diagnostics.sinks_declared
            ),
            BTreeMap::from([(
                "sinksDeclared".to_string(),
                serde_json::json!(diagnostics.sinks_declared),
            )]),
        )));
    }

    // --- Execution: what running the query did (§3.20.21). ---
    // Declared and matched are the two ends of one fan-out — ports in, endpoints out — so
    // the message states both units rather than printing the numbers side by side as though
    // they were the same thing. `ports_unmatched` is in port units too: it sums the ports of
    // every declaration that produced no endpoint.
    exec_notifications.push(notification_with_message_id(
        NOTIF_MATCH_SUMMARY,
        // Without an index the matched half is Stage-1 rows, before the fan-out that would
        // turn one of them into many. Same numbers, a different unit -- so a different message
        // rather than the same sentence quietly meaning something else.
        if diagnostics.model_check.is_some() {
            SUMMARY_MODEL_CHECK
        } else {
            SUMMARY_DEFAULT
        },
        "note",
        vec![
            diagnostics.sources_declared.to_string(),
            diagnostics.sinks_declared.to_string(),
            diagnostics.sources_matched.to_string(),
            diagnostics.sinks_matched.to_string(),
            ports_unmatched.to_string(),
        ],
        if diagnostics.model_check.is_some() {
            format!(
                "Declared {} source and {} sink port(s), which matched {} source and {} sink \
                 model row(s) in the program(s) checked -- before the call-site fan-out and \
                 wildcard expansion an index would apply; {} declared port(s) matched nothing.",
                diagnostics.sources_declared,
                diagnostics.sinks_declared,
                diagnostics.sources_matched,
                diagnostics.sinks_matched,
                ports_unmatched
            )
        } else {
            format!(
                "Declared {} source and {} sink port(s), which matched {} source and {} sink \
                 endpoint(s) in the program; {} declared port(s) matched nothing.",
                diagnostics.sources_declared,
                diagnostics.sinks_declared,
                diagnostics.sources_matched,
                diagnostics.sinks_matched,
                ports_unmatched
            )
        },
        BTreeMap::from([
            (
                "sourcesDeclared".to_string(),
                serde_json::json!(diagnostics.sources_declared),
            ),
            (
                "sinksDeclared".to_string(),
                serde_json::json!(diagnostics.sinks_declared),
            ),
            (
                "sourcesMatched".to_string(),
                serde_json::json!(diagnostics.sources_matched),
            ),
            (
                "sinksMatched".to_string(),
                serde_json::json!(diagnostics.sinks_matched),
            ),
            (
                "portsDeclared".to_string(),
                serde_json::json!(diagnostics.sources_declared + diagnostics.sinks_declared),
            ),
            (
                "portsUnmatched".to_string(),
                serde_json::json!(ports_unmatched),
            ),
            // One per `CTADL0004` above: the (generator, direction) declarations that
            // produced no endpoint. In generator-direction units, not ports.
            (
                "unmatchedDeclarations".to_string(),
                serde_json::json!(unmatched_declarations),
            ),
        ]),
    ));

    match outcome {
        PathOutcome::Disabled => {
            let profile = format!("{:?}", profile).to_lowercase();
            exec_notifications.push(notification(
                NOTIF_PATHS_DISABLED,
                "note",
                vec![profile.clone(), TAINTED_PATH_RULE_ID.to_string()],
                format!(
                    "The '{profile}' SARIF profile does not perform source-to-sink path search, \
                     so this run cannot produce '{TAINTED_PATH_RULE_ID}' results."
                ),
                BTreeMap::from([("profile".to_string(), serde_json::json!(profile))]),
            ));
        }
        PathOutcome::NoneFound => {
            exec_notifications.push(notification(
                NOTIF_NO_PATHS,
                "note",
                vec![
                    diagnostics.sources_matched.to_string(),
                    diagnostics.sinks_matched.to_string(),
                ],
                format!(
                    "Path search completed over {} source and {} sink endpoints and found no \
                     source-to-sink flow.",
                    diagnostics.sources_matched, diagnostics.sinks_matched
                ),
                BTreeMap::new(),
            ));
        }
        PathOutcome::NotApplicable(_) | PathOutcome::Found(_) => {}
    }

    if path_stats.dropped_no_location > 0 {
        exec_notifications.push(notification(
            NOTIF_PATH_DROPPED,
            "warning",
            vec![path_stats.dropped_no_location.to_string()],
            format!(
                "{} source-to-sink path(s) were found but discarded because no reporting \
                 location could be resolved for them.",
                path_stats.dropped_no_location
            ),
            BTreeMap::from([(
                "droppedPaths".to_string(),
                serde_json::json!(path_stats.dropped_no_location),
            )]),
        ));
    }

    exec_notifications.extend(
        diagnostics
            .index_notifications
            .notifications()
            .iter()
            .cloned(),
    );

    // §3.20.22 / §3.20.21: an error-level notification in either array means the run failed.
    let is_error = |n: &Notification| n.level.as_ref().and_then(|l| l.as_str()) == Some("error");
    let execution_successful =
        !config_notifications.iter().any(is_error) && !exec_notifications.iter().any(is_error);

    let rule_configuration_overrides: Vec<ConfigurationOverride> = disabled_rules(profile)
        .into_iter()
        .map(|rule_id| {
            ConfigurationOverride::builder()
                .descriptor(
                    ReportingDescriptorReference::builder()
                        .id(rule_id.to_string())
                        .build(),
                )
                .configuration(ReportingConfiguration::builder().enabled(false).build())
                .build()
        })
        .collect();

    Invocation::builder()
        .execution_successful(execution_successful)
        .exit_code(if execution_successful { 0 } else { 1 })
        .exit_code_description(if execution_successful {
            "query completed".to_string()
        } else {
            "query configuration produced no analyzable endpoints".to_string()
        })
        .command_line(diagnostics.command_line.clone())
        .arguments(diagnostics.arguments.clone())
        .start_time_utc(diagnostics.start_time_utc.clone())
        .end_time_utc(utc_timestamp())
        .tool_configuration_notifications(config_notifications)
        .tool_execution_notifications(exec_notifications)
        .rule_configuration_overrides(rule_configuration_overrides)
        // No `environmentVariables`: §3.20.20 NOTE 2 — it leaks credentials.
        .build()
}

/// Why the taint query has an empty end, if it does. `Some` means `C0001` cannot be
/// evaluated at all: there is nothing to search from, or nothing to search for.
pub fn empty_end_reason(diagnostics: &QueryDiagnostics) -> Option<String> {
    match (
        diagnostics.sources_declared,
        diagnostics.sinks_declared,
        diagnostics.sources_matched,
        diagnostics.sinks_matched,
    ) {
        (0, 0, _, _) => Some("no taint sources or sinks were configured".to_string()),
        (0, _, _, _) => Some("no taint sources were configured".to_string()),
        (_, 0, _, _) => Some("no taint sinks were configured".to_string()),
        (_, _, 0, 0) => Some("no configured source or sink matched the program".to_string()),
        (_, _, 0, _) => Some("no configured source matched the program".to_string()),
        (_, _, _, 0) => Some("no configured sink matched the program".to_string()),
        _ => None,
    }
}

/// The single `C0001` result reporting the rule's *evaluation state* when no path result
/// was emitted (§3.27.9).
///
/// `notApplicable` means the rule was not evaluated because one end of the query was empty.
/// `open` means it *was* evaluated and the tool has insufficient information to decide —
/// CTADL does not prove the absence of a flow, so `pass` would overclaim. When the profile
/// disabled path search there is no result at all; the `ruleConfigurationOverride` and
/// `CTADL0101` say why.
fn path_status_result(outcome: &PathOutcome) -> Option<SarifResult> {
    let (kind, text) = match outcome {
        PathOutcome::Disabled | PathOutcome::Found(_) => return None,
        PathOutcome::NotApplicable(reason) => (
            ResultKind::NotApplicable,
            format!("Taint path analysis was not applicable: {reason}."),
        ),
        PathOutcome::NoneFound => (
            ResultKind::Open,
            "Taint path analysis ran to completion and found no source-to-sink flow. CTADL \
             does not prove the absence of a flow, so this is reported as 'open' rather than \
             'pass'."
                .to_string(),
        ),
    };
    Some(
        SarifResult::builder()
            .rule_id(TAINTED_PATH_RULE_ID.to_string())
            .kind(kind)
            // §3.27.10: when `kind` is not "fail", `level` SHALL be "none".
            .level(ResultLevel::None)
            .message(Message::builder().text(text).build())
            .build(),
    )
}

/// Points a notification at a model file.
///
/// The file, and not a line in it: `EndpointMatch` carries no provenance and `serde_json` gives
/// no spans, so there is no line/column to point at. The generator index in the message is what
/// stands in for one.
fn at_file(mut notif: Notification, file: &path::Path) -> Notification {
    notif.locations = Some(vec![
        Location::builder()
            .physical_location(
                PhysicalLocation::builder()
                    .artifact_location(ArtifactLocation::builder().uri(artifact_uri(file)).build())
                    .build(),
            )
            .build(),
    ]);
    notif
}

/// A `file:` URI for a path a notification points at, falling back to the lossy display
/// form when the path cannot be made absolute (SARIF wants a URI, but a readable relative
/// path beats no location at all).
fn artifact_uri(p: &path::Path) -> String {
    path::absolute(p)
        .ok()
        .and_then(|abs| url::Url::from_file_path(abs).ok())
        .map(|u| u.to_string())
        .unwrap_or_else(|| p.to_string_lossy().replace('\\', "/"))
}

/// Where a source file is, as SARIF says a location: relative to the import it belongs to.
///
/// A path inside the import root is written relative to [`ImportSource::uri_base`] and tagged
/// with the import's `uriBaseId`, whose absolute value is registered in `uri_bases` (and from
/// there into `run.originalUriBaseIds`).
///
/// Two kinds of path fall outside that root, and each keeps the only form it has: a relative
/// path (a frontend that names sources by their in-artifact path, e.g. Dex debug info) is
/// already artifact-relative and stands alone, and an absolute path elsewhere on disk is
/// written as the `file:` URI it is, rather than as a slash-stripped imitation of a relative
/// one.
fn source_artifact_location(
    import: &ImportSource,
    canonical_path: &str,
    uri_bases: &mut BTreeMap<String, String>,
) -> ArtifactLocation {
    let path = path::Path::new(canonical_path);
    if let Some(rel) = import
        .uri_base()
        .and_then(|base| path.strip_prefix(base).ok())
    {
        let id = import.uri_base_id();
        if let Some(base) = import.uri_base() {
            uri_bases
                .entry(id.clone())
                .or_insert_with(|| directory_uri(base));
        }
        let mut location = ArtifactLocation::builder().uri(uri_reference(rel)).build();
        location.uri_base_id = Some(id);
        return location;
    }
    let uri = if path.is_absolute() {
        artifact_uri(path)
    } else {
        uri_reference(path)
    };
    ArtifactLocation::builder().uri(uri).build()
}

/// A relative path as a URI reference: `/`-separated, whatever the platform separator is.
fn uri_reference(p: &path::Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// A `file:` URI for a directory. SARIF requires the value of an `originalUriBaseIds` entry to
/// end with a slash (§3.14.14), which is what distinguishes it from a URI for the directory
/// *as a file*.
fn directory_uri(dir: &path::Path) -> String {
    path::absolute(dir)
        .ok()
        .and_then(|abs| url::Url::from_directory_path(abs).ok())
        .map(|u| u.to_string())
        .unwrap_or_else(|| {
            let mut uri = uri_reference(dir);
            if !uri.ends_with('/') {
                uri.push('/');
            }
            uri
        })
}

/// Whether `profile` runs the source → sink path search that produces `C0001` results.
/// This is the same condition the graph construction and the path-result loop use.
fn profile_finds_paths(profile: SarifProfile) -> bool {
    matches!(
        profile,
        SarifProfile::Human | SarifProfile::Debug | SarifProfile::Agent
    )
}

/// The rules `profile` does not evaluate, reported as `invocation.ruleConfigurationOverrides`
/// so the SARIF says why a rule produced nothing instead of leaving it to be inferred from
/// an absence. Mirrors the profile gates in `format_source_info_results`; keep in sync.
fn disabled_rules(profile: SarifProfile) -> Vec<&'static str> {
    let mut out = Vec::new();
    if !profile_finds_paths(profile) {
        out.push(TAINTED_PATH_RULE_ID);
    }
    if !matches!(profile, SarifProfile::Machine | SarifProfile::Debug) {
        out.push(TAINTED_INSTRUCTION_RULE_ID);
    }
    // C0003/C0004 are emitted in every profile and so are never overridden.
    // C0005 and C0006 are declared in the rules array but no code path emits them; marking
    // them permanently disabled stops the log advertising results the tool cannot produce.
    out.push(TAINTED_DATA_RULE_ID);
    out.push(ALMOST_PATH_FUNCTION_RULE_ID);
    if profile != SarifProfile::Agent {
        out.push(ABSORBING_FUNCTION_RULE_ID);
    }
    out
}

/// The `message.id`s [`unmatched_message`] can select on `CTADL0004`, one per way a declared
/// port can produce no endpoint. Also the notification's `properties.reason`, so a consumer
/// can branch on the cause without parsing prose.
const DEAD_UNKNOWN: &str = "default";
const DEAD_NO_FUNCTION: &str = "noFunctionMatched";
const DEAD_LOCAL_NOT_FOUND: &str = "localNotFound";
const DEAD_GLOBAL_NOT_FOUND: &str = "globalNotFound";
const DEAD_MIXED: &str = "mixedReasons";
/// The one condition that is not about a source/sink port at all: a `propagation` that matched
/// no function. Its own id because what it contributes nothing to is the *index*, not the query.
const DEAD_INDEX_TIME: &str = "indexTimeDeclaration";

/// The `message.id`s of `CTADL0100`. The numbers are the same either way; what the matched half
/// *counts* is not, so each unit gets its own sentence.
const SUMMARY_DEFAULT: &str = "default";
const SUMMARY_MODEL_CHECK: &str = "modelCheckOnly";

/// The prose, `message.id` and `message.arguments` for one `CTADL0004`.
struct UnmatchedMessage {
    message_id: &'static str,
    arguments: Vec<String>,
    text: String,
    /// The local a `local(L)` port asked for, when that is what failed to resolve.
    variable: Option<String>,
}

/// Explain *why* a generator's declaration produced no endpoint.
///
/// The count reaching zero is not by itself evidence that nothing matched the generator's
/// `where` constraints: functions can match and the port still resolve in none of them.
/// Saying "matched no function" in that case sends the reader to rewrite a constraint that
/// was working. Every arm shares `{0}` = generator index, `{1}` = model file, `{2}` =
/// direction; later placeholders are arm-specific.
fn unmatched_message(
    index: usize,
    file: &str,
    direction: &str,
    stats: &EndpointStats,
) -> UnmatchedMessage {
    let head = vec![index.to_string(), file.to_string(), direction.to_string()];
    let functions = stats.functions_matched;
    // A generator declaring several ports of one direction can fail for several reasons at
    // once; naming one of them would misreport the others.
    let mut reasons = stats.unmatched.iter();
    let (first, rest) = (reasons.next(), reasons.next());
    match (first, rest) {
        (Some(UnmatchedReason::NoFunctionMatched), None) => UnmatchedMessage {
            message_id: DEAD_NO_FUNCTION,
            arguments: head,
            text: format!(
                "Model rule {index} in '{file}' declares a {direction}, but its body matched no \
                 function in the program, so it contributes nothing to the query."
            ),
            variable: None,
        },
        (Some(UnmatchedReason::LocalNotFound(name)), None) => UnmatchedMessage {
            message_id: DEAD_LOCAL_NOT_FOUND,
            arguments: {
                let mut a = head;
                a.push(name.clone());
                a.push(functions.to_string());
                a
            },
            text: format!(
                "Model rule {index} in '{file}' declares a {direction} on a local: its body \
                 matched {functions} function(s), but none of them has a local '{name}', so it \
                 contributes nothing to the query."
            ),
            variable: Some(name.clone()),
        },
        (Some(UnmatchedReason::GlobalNotFound(name)), None) => UnmatchedMessage {
            message_id: DEAD_GLOBAL_NOT_FOUND,
            arguments: {
                let mut a = head;
                a.push(name.clone());
                a
            },
            text: format!(
                "Model rule {index} in '{file}' declares a {direction} on a global, but no \
                 import declares a global '{name}', so it contributes nothing to the query."
            ),
            variable: Some(name.clone()),
        },
        (Some(_), Some(_)) => {
            let joined = stats
                .unmatched
                .iter()
                .map(unmatched_reason_phrase)
                .collect::<Vec<_>>()
                .join("; ");
            UnmatchedMessage {
                message_id: DEAD_MIXED,
                arguments: {
                    let mut a = head;
                    a.push(stats.ports_declared.to_string());
                    a.push(joined.clone());
                    a
                },
                text: format!(
                    "Model rule {index} in '{file}' declares {} {direction} port(s), none of \
                     which matched anything in the program ({joined}), so it contributes nothing \
                     to the query.",
                    stats.ports_declared
                ),
                variable: None,
            }
        }
        // Unreachable in practice: Stage 1 records a reason on every zero-row path. Fall back
        // to prose that claims no cause rather than to one that might be wrong.
        (None, _) => UnmatchedMessage {
            message_id: DEAD_UNKNOWN,
            arguments: head,
            text: format!(
                "Model rule {index} in '{file}' declares a {direction} that matched nothing in \
                 the program, so it contributes nothing to the query."
            ),
            variable: None,
        },
    }
}

/// One clause of the `mixedReasons` list.
fn unmatched_reason_phrase(reason: &UnmatchedReason) -> String {
    match reason {
        UnmatchedReason::NoFunctionMatched => "its body matched no function".to_string(),
        UnmatchedReason::LocalNotFound(name) => {
            format!("no matched function has a local '{name}'")
        }
        UnmatchedReason::GlobalNotFound(name) => format!("no import declares a global '{name}'"),
    }
}

/// The `CTADL00xx`/`CTADL01xx` descriptors, declared once in `tool.driver.notifications`
/// (§3.19.24) so every notification's `message.id` resolves.
fn notification_descriptors() -> Vec<ReportingDescriptor> {
    vec![
        notification_descriptor(
            NOTIF_NO_ENDPOINTS,
            "No endpoints configured",
            "Neither a source nor a sink was declared anywhere",
            "No taint sources or sinks were configured ({0} model file(s) loaded, no built-in \
             endpoints), so the query has nothing to search for.",
        ),
        notification_descriptor(
            NOTIF_NO_SOURCES_CONFIGURED,
            "No sources configured",
            "Sinks were declared but no source was",
            "No taint sources were configured, but {0} sink endpoint(s) were. A taint query \
             with no source is vacuous.",
        ),
        notification_descriptor(
            NOTIF_NO_SINKS_CONFIGURED,
            "No sinks configured",
            "Sources were declared but no sink was",
            "No taint sinks were configured, but {0} source endpoint(s) were. A taint query \
             with no sink is vacuous.",
        ),
        notification_descriptor_multi(
            NOTIF_GENERATOR_DEAD,
            "Model rule matched nothing",
            "A model rule declared a port that produced no endpoint",
            // One message per cause; see `unmatched_message`. `{0}` = rule index,
            // `{1}` = model file, `{2}` = direction throughout.
            &[
                (
                    DEAD_UNKNOWN,
                    "Model rule {0} in '{1}' declares a {2} that matched nothing in the program, \
                     so it contributes nothing to the query.",
                ),
                (
                    DEAD_NO_FUNCTION,
                    "Model rule {0} in '{1}' declares a {2}, but its body matched no function in \
                     the program, so it contributes nothing to the query.",
                ),
                (
                    DEAD_LOCAL_NOT_FOUND,
                    "Model rule {0} in '{1}' declares a {2} on a local: its body matched {4} \
                     function(s), but none of them has a local '{3}', so it contributes nothing \
                     to the query.",
                ),
                (
                    DEAD_GLOBAL_NOT_FOUND,
                    "Model rule {0} in '{1}' declares a {2} on a global, but no import declares \
                     a global '{3}', so it contributes nothing to the query.",
                ),
                (
                    DEAD_MIXED,
                    "Model rule {0} in '{1}' declares {3} {2} port(s), none of which matched \
                     anything in the program ({4}), so it contributes nothing to the query.",
                ),
                (
                    DEAD_INDEX_TIME,
                    "Model rule {0} in '{1}' declares a {2}, but its body matched no function in \
                     the program, so it will contribute nothing when the project is indexed.",
                ),
            ],
        ),
        notification_descriptor(
            NOTIF_FUNCTION_NOT_INDEXED,
            "Endpoint function not indexed",
            "A matched function name is absent from the index",
            "Function '{0}' was matched by a model but is not present in the index, so its \
             source/sink endpoints were dropped.",
        ),
        notification_descriptor(
            NOTIF_NO_SOURCES_MATCHED,
            "No sources matched",
            "Sources were declared but none matched the program",
            "{0} source port(s) were declared but none of them matched anything in the program, \
             so no taint could be seeded.",
        ),
        notification_descriptor(
            NOTIF_NO_SINKS_MATCHED,
            "No sinks matched",
            "Sinks were declared but none matched the program",
            "{0} sink port(s) were declared but none of them matched anything in the program, so \
             no flow could be detected.",
        ),
        notification_descriptor(
            NOTIF_NO_INDEX,
            "No index; model check only",
            "The project has no index, so only the model files were checked",
            "The project has no index, so no taint analysis ran. The model files were matched \
             against the imported program(s) instead -- {0} -- and the notifications below \
             report what they select. These are model-matching results only: call-site fan-out, \
             'arg(_)' expansion and sink wildcard expansion need the index, a matched name \
             can still be absent from it, and bridge pairs are not counted. Run `ctadl index` \
             for a real query.",
        ),
        notification_descriptor(
            NOTIF_SCOPE_EXCLUDED,
            "Model rule out of scope",
            "A rule's language or import scope admits none of the programs checked",
            "Model rule {0} in '{1}' is scoped to {2}, which admits none of the programs checked, \
             so it was never evaluated against any of them.",
        ),
        notification_descriptor(
            NOTIF_BRIDGE_DIAGNOSIS,
            "Bridge model cannot be paired",
            "A bridge paired no functions in the programs checked",
            "Model rule {0} in '{1}': {2}",
        ),
        notification_descriptor(
            NOTIF_GENERATOR_MATCHED,
            "Model rule matched",
            "What a rule's body selected",
            "Model rule {0} in '{1}' matched {2}{3}.",
        ),
        notification_descriptor(
            NOTIF_MODEL_FILE_ERROR,
            "Model file error",
            "A model file could not be read, or a rule in it is malformed",
            "Model file '{0}': {1}",
        ),
        notification_descriptor_multi(
            NOTIF_MATCH_SUMMARY,
            "Endpoint match summary",
            "How many ports the models declared and how many endpoints they matched",
            &[
                (
                    SUMMARY_DEFAULT,
                    "Declared {0} source and {1} sink port(s), which matched {2} source and {3} \
                     sink endpoint(s) in the program; {4} declared port(s) matched nothing.",
                ),
                (
                    SUMMARY_MODEL_CHECK,
                    "Declared {0} source and {1} sink port(s), which matched {2} source and {3} \
                     sink model row(s) in the program(s) checked -- before the call-site fan-out \
                     and wildcard expansion an index would apply; {4} declared port(s) matched \
                     nothing.",
                ),
            ],
        ),
        notification_descriptor(
            NOTIF_PATHS_DISABLED,
            "Path generation disabled",
            "The selected SARIF profile does not perform path search",
            "The '{0}' SARIF profile does not perform source-to-sink path search, so this run \
             cannot produce '{1}' results.",
        ),
        notification_descriptor(
            NOTIF_NO_PATHS,
            "No paths found",
            "Path search completed without finding a flow",
            "Path search completed over {0} source and {1} sink endpoints and found no \
             source-to-sink flow.",
        ),
        notification_descriptor(
            NOTIF_PATH_DROPPED,
            "Path dropped for want of a location",
            "A path was found but could not be reported",
            "{0} source-to-sink path(s) were found but discarded because no reporting location \
             could be resolved for them.",
        ),
    ]
}

#[derive(Default, Builder, Clone)]
pub struct FormatFacts {
    /// Taint results on variables
    #[builder(default)]
    pub taint: Vec<(FunctionId, TaintState, FlowVariable, Path, QueryEndpoint)>,
    /// Taint-graph edges in execution / data-flow order, exactly as the query
    /// engine produced and persisted them (`schema::taint_edge`): the source
    /// vertex `(src_func, src_var, src_path)` flows to the destination vertex
    /// `(dst_func, dst_var, dst_path)`, and `edge` is the [`FlowEdge`]
    /// classifying the step (`Intra`/`Call`/`Return`). The formatter loads these
    /// rather than recomputing them, and drives its realizable-path search off
    /// them (see [`build_taint_flow_graph`]).
    #[builder(default)]
    pub taint_edge: Vec<(
        FlowEdge,
        FunctionId,
        FlowVariable,
        Path,
        FunctionId,
        FlowVariable,
        Path,
    )>,
    #[builder(default)]
    pub actual_param: Vec<(PackedInsnSiteId, FormalIndex, FlowVariable, Path)>,
    #[builder(default)]
    pub call: Vec<(PackedInsnSiteId, FunctionId)>,
    #[builder(default)]
    pub id_to_name: BTreeMap<u32, String>,
    /// The steps inside native code that an edge of `taint_edge` crosses on a summary: `(src
    /// vertex, dst vertex, steps)`, as [`QueryResult::native_steps`](super::QueryResult) has them.
    #[builder(default)]
    pub native_steps: Vec<(FlowNode, FlowNode, Vec<FlowNode>)>,
}

pub struct TaintedInstructions {
    // (site id, label, variable, path)
    pub tainted_insn: Vec<(PackedInsnSiteId, Label, FlowVariable, Path)>,
}

pub struct TaintAnalysisResults {
    /// Taint-graph edges in execution / data-flow order, as loaded from the query
    /// engine's persisted `taint_edge` (see [`FormatFacts::taint_edge`]).
    /// Call/return matching is *not* baked into the vertices (they carry no taint
    /// state); it is recovered on the fly by the realizable-path search, which
    /// carries a [`TaintState`] annotation that evolves along these edge labels.
    pub edges: Vec<(
        FlowEdge,
        FunctionId,
        FlowVariable,
        Path,
        FunctionId,
        FlowVariable,
        Path,
    )>,
    pub tainted_insns: TaintedInstructions,
    pub absorbing_functions: Vec<(FunctionId, QueryEndpoint, FormalIndex)>,
}

impl FormatFactsBuilder {
    /// Converts the actual_param from indexing into our format
    pub fn index_actual_param(
        &mut self,
        facts: Vec<(PackedInsnSiteId, FormalIndex, FlowVertex)>,
    ) -> &mut Self {
        self.actual_param(
            facts
                .into_iter()
                .map(|(id, i, vx)| {
                    let FlowVertex(var, path, ..) = vx;
                    (id, i, var, path)
                })
                .collect(),
        )
    }
}

impl TaintAnalysisResults {
    /// Repackages the taint pass's output for the formatter. The taint closure,
    /// taint graph, and instruction-level facts are all computed in a single
    /// [`taint_analysis`](crate::query_engine::taint_analysis) pass; this just
    /// borrows the pieces the formatter reads. No taint is (re)computed here.
    pub fn from_query_result(result: &crate::query_engine::QueryResult) -> Self {
        TaintAnalysisResults {
            edges: result.taint_edge.clone(),
            tainted_insns: TaintedInstructions {
                tainted_insn: result.tainted_insn.clone(),
            },
            absorbing_functions: result.absorbing_functions.clone(),
        }
    }
}

/// A taint dataflow graph whose edges are labeled with a [`FlowEdge`]. The
/// labels are what a realizable-path search inspects: it carries a [`TaintState`]
/// annotation that evolves across `Intra`/`Call`/`Return` edges (see the
/// [`Annotation`] impl for [`TaintState`]) to keep call/return matching, so the
/// graph nodes themselves need not be taint-state-qualified.
pub struct LabeledTaintGraph {
    num_nodes: usize,
    successors: Vec<Vec<(u32, FlowEdge)>>,
}

impl LabeledTaintGraph {
    pub fn new(num_nodes: usize, edges: Vec<(u32, u32, FlowEdge)>) -> Self {
        let mut successors = vec![Vec::new(); num_nodes];
        for (src, dst, label) in edges {
            successors[src as usize].push((dst, label));
        }
        Self {
            num_nodes,
            successors,
        }
    }
}

impl DirectedGraph for LabeledTaintGraph {
    type Node = u32;

    fn num_nodes(&self) -> usize {
        self.num_nodes
    }
}

impl LabeledSuccessors for LabeledTaintGraph {
    type Label = FlowEdge;

    fn labeled_successors(&self, node: Self::Node) -> impl Iterator<Item = (Self::Node, FlowEdge)> {
        self.successors[node as usize].iter().copied()
    }
}

/// A [`TaintState`] carried along a search path to enforce call/return matching.
///
/// The search starts `Free` at a source. Along an edge it evolves per the query
/// engine's realizability rules: an `Intra` step preserves the state; a `Call`
/// step (descending into a callee) enters `Restricted`; and a `Return` step
/// (leaving a callee) is only traversable while `Free` — a `Restricted` return
/// would leave the call it descended through unmatched, so that edge is pruned —
/// and keeps the state `Free`. This one-bit discipline admits exactly the paths
/// that ascend to callers before descending into callees, i.e. the realizable
/// (call/return-balanced) ones.
impl Annotation<LabeledTaintGraph> for TaintState {
    fn start() -> Self {
        TaintState::Free
    }

    fn expand(
        &self,
        _graph: &LabeledTaintGraph,
        _from: u32,
        label: &FlowEdge,
        _to: u32,
    ) -> Option<Self> {
        match label {
            FlowEdge::Intra => Some(*self),
            FlowEdge::Call(_) => Some(TaintState::Restricted),
            FlowEdge::Return(_) => match self {
                TaintState::Free => Some(TaintState::Free),
                TaintState::Restricted => None,
            },
            FlowEdge::Global => Some(TaintState::Free),
        }
    }
}

/// A node in the taint dataflow graph: a function-local vertex (a variable
/// together with its path: an access path). The node carries no taint state —
/// call/return matching is enforced by the [`TaintState`] annotation the
/// realizable-path search threads along the [`FlowEdge`] labels, not by
/// splitting a vertex into per-state copies.
pub type FlowNode = (FunctionId, FlowVariable, Path);

/// The taint dataflow graph the formatter walks to emit path (code-flow)
/// results, together with the maps needed to translate between interned node
/// ids and the `(function, variable, path)` vertices they stand for.
pub struct TaintFlowGraph {
    /// Labeled reachability graph over interned nodes, oriented source -> derived,
    /// each edge tagged with its [`FlowEdge`].
    pub graph: LabeledTaintGraph,
    /// Vertex -> node id. Because nodes are bare vertices, this is exactly how a
    /// source/sink endpoint vertex resolves to its (single) graph node.
    pub node_to_id: BTreeMap<FlowNode, u32>,
    /// Node id -> vertex (the id indexes this vector).
    pub id_to_node: Vec<FlowNode>,
    /// Call instruction anchoring each `(src_id, dst_id)` edge, when the edge is
    /// a call/return propagation. Assign/alias edges contribute nothing.
    pub site_by_edge: BTreeMap<(u32, u32), InsnSiteId>,
    /// [`FlowEdge`] label for every `(src_id, dst_id)` edge, so a code-flow step
    /// can report whether taint crossed a call, returned, or stayed intra-procedural.
    pub edge_by_edge: BTreeMap<(u32, u32), FlowEdge>,
}

/// Builds the taint dataflow graph from the format facts and the computed taint
/// results. This is the profile-agnostic core that both the SARIF path formatter
/// and the flowy human-profile path check build on; it performs no source-info
/// I/O.
pub fn build_taint_flow_graph(
    facts: &FormatFacts,
    taint_results: &TaintAnalysisResults,
) -> TaintFlowGraph {
    use std::collections::btree_map::Entry;

    let mut node_to_id: BTreeMap<FlowNode, u32> = BTreeMap::new();
    let mut id_to_node: Vec<FlowNode> = Vec::new();
    let mut site_by_edge: BTreeMap<(u32, u32), InsnSiteId> = BTreeMap::new();
    let mut edge_by_edge: BTreeMap<(u32, u32), FlowEdge> = BTreeMap::new();

    let intern =
        |n: FlowNode, node_to_id: &mut BTreeMap<FlowNode, u32>, id_to_node: &mut Vec<FlowNode>| {
            if let Entry::Vacant(e) = node_to_id.entry(n) {
                e.insert(id_to_node.len() as u32);
                id_to_node.push(n);
            }
        };

    let taint_edge = &taint_results.edges;
    // Collect all nodes into node_to_id first: every tainted vertex and the
    // endpoint that tainted it (so an endpoint always resolves to a node even if
    // it has no incident edge), then both ends of every propagation edge. Nodes
    // are bare vertices; the taint state is not part of node identity.
    for (f, _ts, v, p, src) in &facts.taint {
        intern((*f, *v, *p), &mut node_to_id, &mut id_to_node);
        intern(
            (src.infunc, src.vertex.0, src.vertex.1),
            &mut node_to_id,
            &mut id_to_node,
        );
    }
    for (_edge, sf, sv, sp, df, dv, dp) in taint_edge {
        intern((*sf, *sv, *sp), &mut node_to_id, &mut id_to_node);
        intern((*df, *dv, *dp), &mut node_to_id, &mut id_to_node);
    }

    // The persisted edges are already in execution / data-flow order
    // (source -> derived), so every edge is walked as-is. Realizability is
    // enforced during the search by the taint-state annotation evolving along the
    // edge labels, not by pre-filtering edges here.
    let mut edges: Vec<(u32, u32, FlowEdge)> = Vec::with_capacity(taint_edge.len());
    for (edge, sf, sv, sp, df, dv, dp) in taint_edge {
        let src_id = *node_to_id.get(&(*sf, *sv, *sp)).unwrap();
        let dst_id = *node_to_id.get(&(*df, *dv, *dp)).unwrap();
        edges.push((src_id, dst_id, *edge));
        edge_by_edge.insert((src_id, dst_id), *edge);
        // Anchor this edge to its call instruction so the code-flow step walking
        // src_id -> dst_id resolves to *this* call site rather than whatever site
        // happened to be recorded first for the variable. Only Call/Return edges
        // carry a site; Intra edges contribute nothing.
        if let Some(packed) = edge.site()
            && let Ok(s) = InsnSiteId::try_from(packed)
        {
            site_by_edge.insert((src_id, dst_id), s);
        }
    }

    TaintFlowGraph {
        graph: LabeledTaintGraph::new(id_to_node.len(), edges),
        node_to_id,
        id_to_node,
        site_by_edge,
        edge_by_edge,
    }
}

/// A source -> sink taint path discovered in the dataflow graph: the source and
/// sink endpoints it connects, and the interned graph node ids from source to
/// sink.
#[derive(Debug, Clone)]
pub struct EndpointPath {
    pub source: QueryEndpoint,
    pub sink: QueryEndpoint,
    /// Graph node ids walked from source to sink (see [`TaintFlowGraph`]).
    pub nodes: Vec<u32>,
}

/// Finds the source -> sink taint paths the human profile reports.
///
/// It pairs every forward-source endpoint with every backward-sink endpoint that
/// taint actually reached, and keeps the pairs connected in the dataflow graph.
/// This is the path-existence core behind the human-profile SARIF `tainted-path`
/// results, exposed so the flowy checker can assert a path exists for each
/// declared source/sink pair.
pub fn find_endpoint_paths(
    facts: &FormatFacts,
    taint_results: &TaintAnalysisResults,
) -> Vec<EndpointPath> {
    let fg = build_taint_flow_graph(facts, taint_results);

    // The source/sink endpoints actually present on tainted nodes -- the same
    // endpoint set the SARIF formatter draws on. Forward endpoints are sources,
    // backward endpoints are sinks.
    let mut sources: Vec<&QueryEndpoint> = Vec::new();
    let mut sinks: Vec<&QueryEndpoint> = Vec::new();
    for (_, _, _, _, ep) in &facts.taint {
        match ep.direction {
            TaintDirection::Forward => sources.push(ep),
            TaintDirection::Backward => sinks.push(ep),
        }
    }
    // In content order, the order of the paths returned.
    for eps in [&mut sources, &mut sinks] {
        eps.sort_unstable_by(|a, b| a.content_cmp(b));
        eps.dedup();
    }

    let mut paths = Vec::new();
    for sink in &sinks {
        let end_vertex = (sink.infunc, sink.vertex.0, sink.vertex.1);
        // Nodes are bare vertices, so a sink endpoint resolves to a single node.
        let Some(&target_id) = fg.node_to_id.get(&end_vertex) else {
            continue;
        };
        for src in &sources {
            let start_vertex = (src.infunc, src.vertex.0, src.vertex.1);
            let Some(&start_id) = fg.node_to_id.get(&start_vertex) else {
                continue;
            };
            // Endpoints are anchored at their call sites: a sink on a callee's
            // formal becomes one endpoint per caller call site, each on the
            // distinct call-arg vertex that call passes. Two flows that differ
            // only in their call site are therefore distinct (source, sink) pairs
            // already, so a single search per pair suffices. The search carries a
            // `TaintState` annotation that evolves along the edge labels, so only
            // realizable (call/return-balanced) walks reach the target.
            if let Some(path) =
                find_annotated_path_to_set(&fg.graph, start_id, |n, _s: &TaintState| n == target_id)
            {
                paths.push(EndpointPath {
                    source: (*src).clone(),
                    sink: (*sink).clone(),
                    nodes: path.into_iter().map(|(n, _s)| n).collect(),
                });
            }
        }
    }
    paths
}

/// Path string for DataFusion / object_store local parquet reads.
///
/// Project paths on Windows are often canonicalized to verbatim `\\?\` form. Naive
/// backslash-to-slash rewriting breaks absolute-path detection, so DataFusion treats
/// the path as relative to the process cwd (e.g. a scratch dir containing
/// `ArrayFlow.class`) and object_store fails URL conversion. Returns an absolute path.
fn object_store_path(path: &path::Path) -> String {
    let absolutized = path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let path = absolutized.as_path();
    let parsed = url::Url::from_file_path(path);
    #[cfg(windows)]
    let parsed = parsed.or_else(|_| {
        let s = path.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            url::Url::from_file_path(stripped)
        } else {
            Err(())
        }
    });
    parsed.map(|url| url.to_string()).unwrap_or_else(|_| {
        let normalized = path.to_string_lossy().replace('\\', "/");
        let normalized = normalized.strip_prefix("//?/").unwrap_or(&normalized);
        format!("file:///{normalized}")
    })
}

/// Register a local parquet file and fail loudly if it is unreadable.
///
/// DataFusion's `register_parquet` happily accepts a non-existent path and infers
/// an empty (zero-column) schema instead of erroring. A downstream query against
/// that table then fails with a misleading "No field named ..." schema error far
/// from the real cause. Catch it here by checking the inferred schema and surface
/// a clear message naming the offending path.
async fn register_parquet_checked(
    ctx: &SessionContext,
    table_name: &str,
    path: String,
) -> Result<(), Error> {
    ctx.register_parquet(table_name, &path, ParquetReadOptions::default())
        .await
        .err_context(|| format!("reading {table_name} from {path}"))?;
    let table = ctx
        .table(table_name)
        .await
        .err_context(|| format!("reading {table_name} from {path}"))?;
    if table.schema().fields().is_empty() {
        return Err(Error::from(ctadl_import::Error::Path {
            message: format!(
                "cannot read parquet for table `{table_name}`: no columns found at {path} \
                 (the file is missing or unreadable)"
            ),
        }));
    }
    Ok(())
}

/// Formats the query results as SARIF and writes them to `output`.
///
/// Returns `invocation.executionSuccessful`: false when an `error`-level notification was
/// emitted, which per §3.58.6 the caller turns into a non-zero exit code — *after* the file
/// has been written, since the file is what explains the failure.
pub fn format_sarif(
    project: &AnalysisProject,
    facts: &FormatFacts,
    taint_results: &TaintAnalysisResults,
    output: &path::Path,
    profile: SarifProfile,
    diagnostics: &QueryDiagnostics,
) -> Result<bool, Error> {
    log::trace!("format_sarif entry");
    let rt = tokio::runtime::Runtime::new()?;
    let (final_sarif, execution_successful) = rt.block_on(async {
        async_format_sarif(project, taint_results, facts, profile, diagnostics).await
    })?;
    write_sarif(&final_sarif, profile, output)?;
    Ok(execution_successful)
}

/// Writes the SARIF a run with no index could produce: the model check's notifications, and no
/// results but `C0001`'s own not-applicable status.
///
/// The same tool descriptor, the same invocation, the same notification vocabulary as
/// [`format_sarif`] -- a consumer reads this file the way it reads any other. What is missing is
/// missing because it needs an index: there are no source locations to resolve against, so
/// nothing here touches the project directory.
pub fn format_model_check_sarif(
    project: &AnalysisProject,
    output: &path::Path,
    profile: SarifProfile,
    diagnostics: &QueryDiagnostics,
) -> Result<bool, Error> {
    // Not `Disabled`, whatever the profile says: path search did not run because there was
    // nothing to run it over, and naming the profile as the cause would send a reader to change
    // a flag that would not have helped.
    let outcome = PathOutcome::NotApplicable(
        "the project has no index, so only the model files were checked".to_string(),
    );
    let invocation = build_invocation(diagnostics, profile, &outcome, PathStats::default());
    let execution_successful = invocation.execution_successful;
    let results: Vec<SarifResult> = path_status_result(&outcome).into_iter().collect();
    let sarif = sarif_document(
        project,
        invocation,
        results,
        SarifData::default(),
        Vec::new(),
        &diagnostics.index_notifications,
    );
    write_sarif(&sarif, profile, output)?;
    Ok(execution_successful)
}

/// Writes the assembled document to `output`, or to stdout for `-`.
fn write_sarif(
    sarif: &serde_json::Value,
    profile: SarifProfile,
    output: &path::Path,
) -> Result<(), Error> {
    let writer: Box<dyn std::io::Write> = if output.to_str() == Some("-") {
        Box::new(std::io::stdout())
    } else {
        Box::new(
            File::create(output)
                .err_context(|| format!("creating sarif output file: {}", output.display()))?,
        )
    };

    if matches!(profile, SarifProfile::Machine) {
        serde_json::to_writer(writer, sarif)
            .err_context(|| format!("writing sarif: {}", output.display()))?;
    } else {
        serde_json::to_writer_pretty(writer, sarif)
            .err_context(|| format!("writing sarif: {}", output.display()))?;
    }
    Ok(())
}

#[derive(Default)]
pub struct SarifData {
    pub global_logical_locations_map: BTreeMap<String, usize>,
    pub global_logical_locations: Vec<LogicalLocation>,
    /// Every `uriBaseId` a location used, mapped to the absolute directory URI it stands for.
    /// Written out as `run.originalUriBaseIds`; see [`ImportSource::uri_base`]. Only imports
    /// that actually produced a location appear.
    pub uri_bases: BTreeMap<String, String>,
}

#[derive(Default)]
pub struct SourceLocationData {
    pub all_locations: BTreeMap<(u32, u64), Location>,
    /// Every resolved location, as `(span key, func id, insn id, location)`.
    pub batch_data: Vec<(SpanKey, u32, u64, Location)>,
    pub id_to_name: BTreeMap<u32, String>,
}

async fn async_format_sarif(
    project: &AnalysisProject,
    taint_results: &TaintAnalysisResults,
    facts: &FormatFacts,
    profile: SarifProfile,
    diagnostics: &QueryDiagnostics,
) -> Result<(serde_json::Value, bool), Error> {
    let path = project
        .index_path()?
        .join(schema::index_source_map::FILENAME);
    // Find mapping from (function, insn) -> source span and collect details per instruction.
    let source_spans = find_source_ids(&path, &taint_results.tainted_insns)
        .await
        .err_context(|| "finding source ids")?;
    // Map (function ID, instruction ID) -> list of taint details.
    let mut instr_to_details: BTreeMap<(u32, u64), Vec<(Label, FlowVariable, Path)>> =
        BTreeMap::new();
    for (site_id, label, var, pth) in &taint_results.tainted_insns.tainted_insn {
        let site = InsnSiteId::unpack(site_id).expect("unpack error");
        let key = (site.func_id.id, site.insn_id.id);
        instr_to_details
            .entry(key)
            .or_default()
            .push((label.clone(), *var, *pth));
    }
    // Build a map from each file span to its associated taint details.
    let mut details_by_span: BTreeMap<SpanKey, Vec<(Label, FunctionId, FlowVariable, Path)>> =
        BTreeMap::new();
    for span in source_spans.iter() {
        let key = (span.func.id, span.insn.id);
        if let Some(details) = instr_to_details.get(&key) {
            for (label, var, pth) in details {
                details_by_span.entry(span.key()).or_default().push((
                    label.clone(),
                    span.func,
                    *var,
                    *pth,
                ));
            }
        }
    }
    // In content order, since the pairing in `format_source_info_results` walks them in this order.
    for details in details_by_span.values_mut() {
        details.sort_by(|a, b| {
            a.0.content_cmp(&b.0)
                .then_with(|| crate::graphviz::index_vertex_cmp(&(a.1, a.2, a.3), &(b.1, b.2, b.3)))
        });
    }
    let mut sarif_data = SarifData::default();
    let index_dir = project.index_path()?;
    let imports = load_import_sources(&index_dir)?;
    // The source-info tables this run read locations out of, one directory per import.
    let parquet_dirs: Vec<String> = imports
        .iter()
        .map(|i| object_store_path(&i.source_info_dir))
        .collect();
    // Results are built once for the whole project, not once per import: a taint path is a
    // fact about the project's fact base, and each of its locations is resolved against the
    // one import that numbered it (see `populate_source_info`). Rendering per import instead
    // would emit every result once per import, each copy carrying whatever line the other
    // artifact happened to have at that span id.
    let ctx = ProjectContext {
        source_spans: &source_spans,
        index_dir: index_dir.clone(),
        imports: &imports,
        details_by_span: &details_by_span,
        facts,
        taint_results,
    };
    let (mut results, path_stats) = format_source_info_results(&ctx, profile, &mut sarif_data)
        .await
        .err_context(|| "formatting results")?;

    // What happened to `C0001` this run. Decided here rather than per import: the profile
    // gate and the endpoint counts are run-wide, and exactly one status result may be
    // emitted no matter how many imports the project has.
    let path_outcome = if !profile_finds_paths(profile) {
        PathOutcome::Disabled
    } else if let Some(reason) = empty_end_reason(diagnostics) {
        PathOutcome::NotApplicable(reason)
    } else if path_stats.reported == 0 {
        PathOutcome::NoneFound
    } else {
        PathOutcome::Found(path_stats.reported)
    };
    results.extend(path_status_result(&path_outcome));

    let invocation = build_invocation(diagnostics, profile, &path_outcome, path_stats);
    let execution_successful = invocation.execution_successful;

    Ok((
        sarif_document(
            project,
            invocation,
            results,
            sarif_data,
            parquet_dirs,
            &diagnostics.index_notifications,
        ),
        execution_successful,
    ))
}

/// The `tool` object every CTADL SARIF run carries: the `C000x` rules, and the `CTADL00xx` /
/// `CTADL01xx` notification descriptors declared once (§3.19.24) so that every `message.id` a
/// notification selects resolves.
fn ctadl_tool() -> Tool {
    let mut driver = ctadl_import::sarif::driver();
    driver.rules = Some(vec![
        ReportingDescriptor::builder()
            .id(TAINTED_PATH_RULE_ID)
            .name(TAINTED_PATH_RULE_NAME)
            .short_description(
                MultiformatMessageString::builder()
                    .text(TAINTED_PATH_RULE_DESCRIPTION)
                    .build(),
            )
            .message_strings(BTreeMap::from([(
                "default".to_string(),
                MultiformatMessageString::builder()
                    .text("This is a tainted source-sink path.")
                    .build(),
            )]))
            .build(),
        ReportingDescriptor::builder()
            .id(TAINTED_INSTRUCTION_RULE_ID)
            .name(TAINTED_INSTRUCTION_RULE_NAME)
            .short_description(
                MultiformatMessageString::builder()
                    .text(TAINTED_INSTRUCTION_RULE_DESCRIPTION)
                    .build(),
            )
            .message_strings(BTreeMap::from([(
                "default".to_string(),
                MultiformatMessageString::builder()
                    .text("This instruction manipulates tainted data.")
                    .build(),
            )]))
            .build(),
        ReportingDescriptor::builder()
            .id(TAINT_SOURCE_RULE_ID)
            .name(TAINT_SOURCE_RULE_NAME)
            .short_description(
                MultiformatMessageString::builder()
                    .text(TAINT_SOURCE_RULE_DESCRIPTION)
                    .build(),
            )
            .message_strings(BTreeMap::from([(
                "default".to_string(),
                MultiformatMessageString::builder()
                    .text("This is a source of tainted data.")
                    .build(),
            )]))
            .build(),
        ReportingDescriptor::builder()
            .id(TAINT_SINK_RULE_ID)
            .name(TAINT_SINK_RULE_NAME)
            .short_description(
                MultiformatMessageString::builder()
                    .text(TAINT_SINK_RULE_DESCRIPTION)
                    .build(),
            )
            .message_strings(BTreeMap::from([(
                "default".to_string(),
                MultiformatMessageString::builder()
                    .text("This is an desired sink of tainted data.")
                    .build(),
            )]))
            .build(),
        ReportingDescriptor::builder()
            .id(TAINTED_DATA_RULE_ID)
            .name(TAINTED_DATA_RULE_NAME)
            .short_description(
                MultiformatMessageString::builder()
                    .text(TAINTED_DATA_RULE_DESCRIPTION)
                    .build(),
            )
            .message_strings(BTreeMap::from([(
                "default".to_string(),
                MultiformatMessageString::builder()
                    .text("This vertex is tainted.")
                    .build(),
            )]))
            .build(),
        ReportingDescriptor::builder()
            .id(ALMOST_PATH_FUNCTION_RULE_ID)
            .name(ALMOST_PATH_FUNCTION_RULE_NAME)
            .short_description(
                MultiformatMessageString::builder()
                    .text(ALMOST_PATH_FUNCTION_RULE_DESCRIPTION)
                    .build(),
            )
            .message_strings(BTreeMap::from([(
                "default".to_string(),
                MultiformatMessageString::builder()
                    .text("This function contains source and sink taint.")
                    .build(),
            )]))
            .build(),
        ReportingDescriptor::builder()
            .id(ABSORBING_FUNCTION_RULE_ID)
            .name(ABSORBING_FUNCTION_RULE_NAME)
            .short_description(
                MultiformatMessageString::builder()
                    .text(ABSORBING_FUNCTION_RULE_DESCRIPTION)
                    .build(),
            )
            .message_strings(BTreeMap::from([(
                "default".to_string(),
                MultiformatMessageString::builder()
                    .text("This external function receives tainted data.")
                    .build(),
            )]))
            .build(),
    ]);
    driver.notifications = Some(notification_descriptors());
    Tool::builder().driver(driver).build()
}

/// Assembles the run, and the document around it, out of what a run produced. The tool declares
/// `index_notifications`' descriptors beside its own.
///
/// Shared by the indexed path and the model-check one so that the two files differ only in what
/// they *say* -- same tool, same key order, same shape.
fn sarif_document(
    project: &AnalysisProject,
    invocation: Invocation,
    results: Vec<SarifResult>,
    sarif_data: SarifData,
    parquet_dirs: Vec<String>,
    index_notifications: &ctadl_import::notifications::Notifications,
) -> serde_json::Value {
    let mut tool = ctadl_tool();
    let declared = tool.driver.notifications.get_or_insert_with(Vec::new);
    for descriptor in index_notifications.descriptors() {
        if !declared.iter().any(|d| d.id == descriptor.id) {
            declared.push(descriptor.clone());
        }
    }

    // `parquet_dir` names the source-info tables the locations above came out of. A project has
    // one such directory per import, so `parquet_dirs` carries them all and `parquet_dir` keeps
    // naming a single one (the last) for consumers written when only one could exist.
    let properties = PropertyBag::builder()
        .additional_properties(BTreeMap::from([
            (
                "parquet_dir".to_string(),
                serde_json::json!(parquet_dirs.last().cloned().unwrap_or_default()),
            ),
            ("parquet_dirs".to_string(), serde_json::json!(parquet_dirs)),
            ("project_name".to_string(), serde_json::json!(project.name)),
        ]))
        .build();

    // What each `uriBaseId` the locations reference stands for on this machine. Locations are
    // written relative to their import (see `source_artifact_location`); this is where the
    // absolute directory each one is relative to is said, once.
    let original_uri_base_ids: BTreeMap<String, ArtifactLocation> = sarif_data
        .uri_bases
        .iter()
        .map(|(id, uri)| {
            (
                id.clone(),
                ArtifactLocation::builder().uri(uri.clone()).build(),
            )
        })
        .collect();

    // `results` is always set, never omitted: per the JSON schema it "must be present (but
    // may be empty) if a log file represents an actual scan".
    let mut run = if sarif_data.global_logical_locations.is_empty() {
        Run::builder()
            .tool(tool)
            .invocations(vec![invocation])
            .results(results)
            .build()
    } else {
        Run::builder()
            .tool(tool)
            .invocations(vec![invocation])
            .results(results)
            .logical_locations(sarif_data.global_logical_locations)
            .build()
    };
    if !original_uri_base_ids.is_empty() {
        run.original_uri_base_ids = Some(original_uri_base_ids);
    }
    ctadl_import::sarif::document(Some(properties), &run)
}

/// Resolves every needed span to a SARIF [`Location`], each against the source-info database of
/// the import that numbered it.
///
/// Span ids are per-import indices, so this dispatch is what makes them mean anything: the same
/// id resolves in *every* import's database, to an unrelated line in an unrelated artifact. An
/// import no span points into is skipped, tables and all.
async fn populate_source_info<P: AsRef<path::Path>>(
    ctx: &ProjectContext<'_, P>,
    profile: SarifProfile,
    sarif_data: &mut SarifData,
    source_data: &mut SourceLocationData,
    needed_spans: &[SourceSpan],
) -> Result<(), Error> {
    for import in ctx.imports {
        let spans: Vec<SourceSpan> = needed_spans
            .iter()
            .copied()
            .filter(|s| s.import == import.id)
            .collect();
        if spans.is_empty() {
            continue;
        }
        populate_import_source_info(ctx, import, profile, sarif_data, source_data, &spans)
            .await
            .err_context(|| format!("resolving source locations in import '{}'", import.name))?;
    }
    Ok(())
}

async fn populate_import_source_info<P: AsRef<path::Path>>(
    ctx: &ProjectContext<'_, P>,
    import: &ImportSource,
    profile: SarifProfile,
    sarif_data: &mut SarifData,
    source_data: &mut SourceLocationData,
    needed_spans: &[SourceSpan],
) -> Result<(), Error> {
    let dir = import.source_info_dir.as_path();
    let index_dir = ctx.index_dir.as_ref();
    let ctx_session = SessionContext::new();

    register_source_info_tables(&ctx_session, dir).await?;
    register_parquet_checked(
        &ctx_session,
        "function_id",
        object_store_path(&index_dir.join("function_id.parquet")),
    )
    .await?;

    let schema = Arc::new(Schema::new(vec![
        Field::new("file_span_id", DataType::UInt32, false),
        Field::new("func_id", DataType::UInt32, false),
        Field::new("insn_id", DataType::UInt64, false),
    ]));

    let file_span_id_array: UInt32Array = needed_spans.iter().map(|s| s.span.0).collect();
    let func_id_array: UInt32Array = needed_spans.iter().map(|s| s.func.id).collect();
    let insn_id_array: UInt64Array = needed_spans.iter().map(|s| s.insn.id).collect();

    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(file_span_id_array),
            Arc::new(func_id_array),
            Arc::new(insn_id_array),
        ],
    )?;
    let table = MemTable::try_new(schema, vec![vec![batch]])?;
    ctx_session.register_table("site_id", Arc::new(table))?;

    let sql = "
        SELECT fs_in.file_span_id, fs_in.func_id, fs_in.insn_id, f_id.name as func_name,
               art.canonical_path, art.encoding, s.start, s.len_tag, s.len_value
        FROM site_id fs_in
        JOIN file_spans fs ON fs.file_span_id = fs_in.file_span_id
        JOIN spans s   ON fs.span_id    = s.span_id
        JOIN files f   ON fs.file_id    = f.file_id
        JOIN artifacts art ON f.artifact_id = art.artifact_id
        JOIN function_id f_id ON fs_in.func_id = f_id.id
        ORDER BY fs_in.file_span_id
    ";

    log::trace!("running sql query");
    let batches = ctx_session.sql(sql).await?.collect().await?;
    log::trace!("done running sql query");

    for batch in batches {
        let file_span_ids = batch
            .column(0)
            .as_any()
            .downcast_ref::<UInt32Array>()
            .unwrap();
        let func_ids = batch
            .column(1)
            .as_any()
            .downcast_ref::<UInt32Array>()
            .unwrap();
        let insn_ids = batch
            .column(2)
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap();
        let func_names = batch
            .column(3)
            .as_any()
            .downcast_ref::<StringViewArray>()
            .unwrap();
        let canonical_paths = batch
            .column(4)
            .as_any()
            .downcast_ref::<StringViewArray>()
            .unwrap();
        let encoding_arr = batch
            .column(5)
            .as_any()
            .downcast_ref::<UInt8Array>()
            .unwrap();
        let starts = batch
            .column(6)
            .as_any()
            .downcast_ref::<UInt32Array>()
            .unwrap();
        let len_tags = batch
            .column(7)
            .as_any()
            .downcast_ref::<UInt8Array>()
            .unwrap();
        let len_values = batch
            .column(8)
            .as_any()
            .downcast_ref::<UInt32Array>()
            .unwrap();

        for i in 0..batch.num_rows() {
            let file_span_id = file_span_ids.value(i);
            let func_id = func_ids.value(i);
            let insn_id = insn_ids.value(i);
            let func_name = func_names.value(i);
            source_data
                .id_to_name
                .insert(func_id, func_name.to_string());
            let canonical_path = canonical_paths.value(i);
            let encoding = source_info::ArtifactEncoding::from_u8(encoding_arr.value(i));
            let start = starts.value(i);
            let len_tag = len_tags.value(i);
            let len_value = len_values.value(i);

            let physical_location = span_physical_location(
                import,
                profile,
                &mut sarif_data.uri_bases,
                RawSpan {
                    canonical_path,
                    encoding,
                    start,
                    len_tag,
                    len_value,
                },
                "instruction",
            )?;

            let fully_qualified_name = match encoding {
                source_info::ArtifactEncoding::Binary => {
                    let address = if import.language == ArtifactLanguage::Pcode {
                        pcode_absolute_address(import, start)
                    } else {
                        i64::from(start)
                    };
                    format!("{func_name}@{address:08x}:{address:08x}")
                }
                _ => func_name.to_string(),
            };
            let loc_idx = *sarif_data
                .global_logical_locations_map
                .entry(fully_qualified_name.clone())
                .or_insert_with(|| {
                    let idx = sarif_data.global_logical_locations.len();
                    sarif_data.global_logical_locations.push(
                        LogicalLocation::builder()
                            .kind("member")
                            .name(func_name)
                            .fully_qualified_name(fully_qualified_name)
                            .build(),
                    );
                    idx
                });

            let logical_location = LogicalLocation::builder().index(loc_idx as i64).build();
            let location = Location::builder()
                .physical_location(physical_location)
                .logical_locations(vec![logical_location])
                .build();

            source_data
                .all_locations
                .insert((func_id, insn_id), location.clone());
            source_data.batch_data.push((
                (import.id, FileSpanId(file_span_id)),
                func_id,
                insn_id,
                location,
            ));
        }
    }
    Ok(())
}

/// Registers `dir`'s source-info tables in `session` as `file_spans`, `spans`, `files` and
/// `artifacts`.
async fn register_source_info_tables(
    session: &SessionContext,
    dir: &path::Path,
) -> Result<(), Error> {
    for table in ["file_spans", "spans", "files", "artifacts"] {
        register_parquet_checked(
            session,
            table,
            object_store_path(&dir.join(format!("{table}.parquet"))),
        )
        .await?;
    }
    Ok(())
}

/// Where each global is declared: the declaration span of every row of `globals` that has one,
/// resolved against the source-info database of the import the row names. A global no
/// front end gave a span has no entry.
async fn global_declarations<P: AsRef<path::Path>>(
    ctx: &ProjectContext<'_, P>,
    profile: SarifProfile,
    sarif_data: &mut SarifData,
    globals: &[schema::globals::Record],
) -> Result<BTreeMap<crate::facts::GlobalId, Vec<PhysicalLocation>>, Error> {
    let mut declarations: BTreeMap<crate::facts::GlobalId, Vec<PhysicalLocation>> = BTreeMap::new();
    for import in ctx.imports {
        let mut by_span: BTreeMap<u32, Vec<crate::facts::GlobalId>> = BTreeMap::new();
        for (g, i, span) in globals {
            if *i == import.id
                && let Some(span) = span
            {
                by_span.entry(span.0).or_default().push(*g);
            }
        }
        if by_span.is_empty() {
            continue;
        }
        let session = SessionContext::new();
        register_source_info_tables(&session, import.source_info_dir.as_path()).await?;
        let schema = Arc::new(Schema::new(vec![Field::new(
            "file_span_id",
            DataType::UInt32,
            false,
        )]));
        let ids: UInt32Array = by_span.keys().copied().collect();
        let batch = RecordBatch::try_new(schema.clone(), vec![Arc::new(ids)])?;
        session.register_table(
            "global_span",
            Arc::new(MemTable::try_new(schema, vec![vec![batch]])?),
        )?;
        let sql = "
            SELECT g.file_span_id, art.canonical_path, art.encoding, s.start, s.len_tag,
                   s.len_value
            FROM global_span g
            JOIN file_spans fs ON fs.file_span_id = g.file_span_id
            JOIN spans s   ON fs.span_id    = s.span_id
            JOIN files f   ON fs.file_id    = f.file_id
            JOIN artifacts art ON f.artifact_id = art.artifact_id
            ORDER BY g.file_span_id
        ";
        for batch in session.sql(sql).await?.collect().await? {
            let column = |i: usize| batch.column(i).as_any();
            let file_span_ids = column(0).downcast_ref::<UInt32Array>().unwrap();
            let canonical_paths = column(1).downcast_ref::<StringViewArray>().unwrap();
            let encodings = column(2).downcast_ref::<UInt8Array>().unwrap();
            let starts = column(3).downcast_ref::<UInt32Array>().unwrap();
            let len_tags = column(4).downcast_ref::<UInt8Array>().unwrap();
            let len_values = column(5).downcast_ref::<UInt32Array>().unwrap();
            for row in 0..batch.num_rows() {
                let location = span_physical_location(
                    import,
                    profile,
                    &mut sarif_data.uri_bases,
                    RawSpan {
                        canonical_path: canonical_paths.value(row),
                        encoding: source_info::ArtifactEncoding::from_u8(encodings.value(row)),
                        start: starts.value(row),
                        len_tag: len_tags.value(row),
                        len_value: len_values.value(row),
                    },
                    "data",
                )?;
                for g in &by_span[&file_span_ids.value(row)] {
                    declarations.entry(*g).or_default().push(location.clone());
                }
            }
        }
    }
    Ok(declarations)
}

/// The absolute address of a pcode span's `start`, an offset from the image base (see "Spans" in
/// `ctadl_pcode`).
fn pcode_absolute_address(import: &ImportSource, start: u32) -> i64 {
    import.image_base.unwrap_or(0) + i64::from(start)
}

/// A span as `spans.parquet` and `artifacts.parquet` store it, joined.
struct RawSpan<'a> {
    canonical_path: &'a str,
    encoding: source_info::ArtifactEncoding,
    start: u32,
    /// `spans.len_tag`: 0 a caret, 1 `len_value` bytes, 2 to the end of the line.
    len_tag: u8,
    /// `spans.len_value`, meaningful only when `len_tag` is 1.
    len_value: u32,
}

/// Where `span`, a span of `import`'s source-info database, is: a byte region of a binary
/// artifact, an address for a pcode one (`address_kind` is the SARIF address kind), or lines and
/// columns of a text one, which is read to find them.
fn span_physical_location(
    import: &ImportSource,
    profile: SarifProfile,
    uri_bases: &mut BTreeMap<String, String>,
    span: RawSpan<'_>,
    address_kind: &str,
) -> Result<PhysicalLocation, Error> {
    let RawSpan {
        canonical_path,
        encoding,
        start,
        len_tag,
        len_value,
    } = span;
    let len_value = if len_tag == 1 { len_value } else { 0 };
    let region = match encoding {
        source_info::ArtifactEncoding::Binary => {
            let builder = Region::builder().byte_offset(start);
            if matches!(profile, SarifProfile::Machine) {
                builder.build()
            } else {
                builder.byte_length(len_value).build()
            }
        }
        source_info::ArtifactEncoding::Utf8 | source_info::ArtifactEncoding::Utf16 => {
            let file = File::open(canonical_path)
                .err_context(|| format!("opening source file: {canonical_path}"))?;
            // SAFETY: This is inherently unsafe because of mmap(). *shrug*
            let contents = unsafe {
                MmapOptions::new()
                    .map(&file)
                    .err_context(|| format!("mapping source file: {canonical_path}"))?
            };
            let line_map = LineMap::from_bytes(&contents);
            let end_byte = match len_tag {
                0 => start,
                1 => start + len_value,
                2 => contents[start as usize..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map(|p| start + p as u32 + 1)
                    .unwrap_or(contents.len() as u32),
                _ => start,
            };
            let start_lc = offset_to_line_column(&line_map, start);
            let end_lc = offset_to_line_column(&line_map, end_byte.saturating_sub(1).max(start));
            Region::builder()
                .start_line(start_lc.line as i64)
                .start_column((start_lc.column + 1) as i64)
                .end_line(end_lc.line as i64)
                .end_column((end_lc.column + 1) as i64)
                .build()
        }
    };

    let artifact_location = source_artifact_location(import, canonical_path, uri_bases);

    Ok(match encoding {
        source_info::ArtifactEncoding::Binary if import.language == ArtifactLanguage::Pcode => {
            // `start` is the offset from the disassembler's image base (see "Spans" in
            // `ctadl_pcode`), which is the section-relative address consumers such as addr2line
            // in the regression suite read; the base added back is the absolute address. When
            // the base is unknown, the two are the same.
            let address = Address::builder()
                .absolute_address(pcode_absolute_address(import, start))
                .relative_address(i64::from(start))
                .kind(address_kind)
                .build();
            PhysicalLocation::builder()
                .artifact_location(artifact_location)
                .address(address)
                .build()
        }
        _ => PhysicalLocation::builder()
            .artifact_location(artifact_location)
            .region(region)
            .build(),
    })
}

#[allow(clippy::too_many_arguments)]
async fn format_source_info_results<P: AsRef<path::Path>>(
    ctx: &ProjectContext<'_, P>,
    profile: SarifProfile,
    sarif_data: &mut SarifData,
) -> Result<(Vec<SarifResult>, PathStats), Error> {
    // Prepare graph for path finding when the selected profile emits path traces.
    let mut id_to_node: Vec<FlowNode> = Vec::new();
    // The call instruction anchoring each graph edge, keyed by `(src_id, dst_id)`
    // node-id pair (same orientation as the graph edges, i.e. origin -> derived).
    // Only call/return edges have a site; assign/alias edges contribute nothing.
    let mut site_by_edge: BTreeMap<(u32, u32), InsnSiteId> = BTreeMap::new();
    // FlowEdge label per edge, so a code-flow step can name it as a call/return.
    let mut edge_by_edge: BTreeMap<(u32, u32), FlowEdge> = BTreeMap::new();
    // Endpoint vertex -> its (single) graph node id.
    let mut node_to_id: BTreeMap<FlowNode, u32> = BTreeMap::new();

    let graph = if matches!(
        profile,
        SarifProfile::Human | SarifProfile::Debug | SarifProfile::Agent
    ) {
        // Same graph the human-profile path check uses; see `build_taint_flow_graph`.
        let fg = build_taint_flow_graph(ctx.facts, ctx.taint_results);
        id_to_node = fg.id_to_node;
        site_by_edge = fg.site_by_edge;
        edge_by_edge = fg.edge_by_edge;
        node_to_id = fg.node_to_id;
        Some(fg.graph)
    } else {
        None
    };

    // Map each node to its endpoints
    let mut node_to_endpoint: BTreeMap<(FunctionId, FlowVariable, Path), Vec<QueryEndpoint>> =
        BTreeMap::new();
    for (f, _, v, p, src) in &ctx.facts.taint {
        node_to_endpoint
            .entry((*f, *v, *p))
            .or_default()
            .push(src.clone());
    }
    // A node's endpoints in content order, since the pairing below walks them in this order.
    for eps in node_to_endpoint.values_mut() {
        eps.sort_by(|a, b| a.content_cmp(b));
    }
    // All unique endpoints, in content order: the order of their results.
    let mut endpoints: Vec<&QueryEndpoint> =
        node_to_endpoint.values().flat_map(|v| v.iter()).collect();
    endpoints.sort_unstable_by(|a, b| a.content_cmp(b));
    endpoints.dedup();
    // Each endpoint's own vertex -> the source and sink endpoints on it, in content order. A
    // result is credited with every endpoint on its source vertex and on its sink vertex.
    // `node_to_endpoint` will not do: it is keyed by tainted vertex.
    let mut endpoints_at: BTreeMap<FlowNode, VertexEndpoints<'_>> = BTreeMap::new();
    for ep in &endpoints {
        let at = endpoints_at
            .entry((ep.infunc, ep.vertex.0, ep.vertex.1))
            .or_default();
        match ep.direction {
            crate::facts::TaintDirection::Forward => at.sources.push(ep),
            crate::facts::TaintDirection::Backward => at.sinks.push(ep),
        }
    }
    let sources_at = |v: &FlowNode| -> &[&QueryEndpoint] {
        endpoints_at.get(v).map_or(&[], |at| at.sources.as_slice())
    };
    let sinks_at = |v: &FlowNode| -> &[&QueryEndpoint] {
        endpoints_at.get(v).map_or(&[], |at| at.sinks.as_slice())
    };

    // 1. Find all paths
    let has_sinks = node_to_endpoint.iter().any(|(_, ends)| {
        ends.iter()
            .any(|src| src.direction == crate::facts::TaintDirection::Backward)
    });

    // A sink on a global is anchored at no instruction, so no tainted instruction's
    // details name it; every source an instruction's details name is paired with it too, and
    // the path is reported at that instruction.
    let global_sinks: Vec<&QueryEndpoint> = endpoints
        .iter()
        .copied()
        .filter(|e| e.direction == crate::facts::TaintDirection::Backward && e.vertex.0.is_global())
        .collect();

    // A path's span, source vertex and sink vertex. A path starts at its source vertex and ends
    // at its sink vertex, and each vertex pair is searched once, so a path has one of each.
    let mut results_by_path: BTreeMap<Vec<u32>, (SpanKey, FlowNode, FlowNode)> = BTreeMap::new();
    if let Some(ref g) = graph {
        // Each distinct (source vertex, sink vertex) pair is searched once.
        let mut tested_pairs: BTreeSet<(
            (FunctionId, FlowVariable, Path),
            (FunctionId, FlowVariable, Path),
        )> = BTreeSet::new();
        for (span_key, details) in ctx.details_by_span {
            if !has_sinks {
                break;
            }
            for (_lbl, func_id, var, pth) in details {
                let node = (*func_id, *var, *pth);
                let Some(sources) = node_to_endpoint.get(&node) else {
                    continue;
                };
                let (fwd_sources, bwd_sinks): (Vec<_>, Vec<_>) = sources
                    .iter()
                    .partition(|s| s.direction == crate::facts::TaintDirection::Forward);

                for sink in bwd_sinks.iter().chain(&global_sinks) {
                    let end_vertex = (sink.infunc, sink.vertex.0, sink.vertex.1);
                    // Nodes are bare vertices, so a sink resolves to one node.
                    let Some(&target_id) = node_to_id.get(&end_vertex) else {
                        continue;
                    };
                    for src in &fwd_sources {
                        let start_vertex = (src.infunc, src.vertex.0, src.vertex.1);
                        if !tested_pairs.insert((start_vertex, end_vertex)) {
                            continue;
                        }
                        let Some(&start_id) = node_to_id.get(&start_vertex) else {
                            continue;
                        };
                        // A real source -> sink flow is a realizable walk from the
                        // source seed to the node the sink names (its call-arg).
                        // The `TaintState` annotation threaded along the edge
                        // labels prunes unrealizable (call/return-mismatched)
                        // walks, and pinning the target to this sink's call-arg
                        // keeps a call into the sink's function on an unrelated
                        // argument from being mistaken for this flow.
                        if let Some(path) =
                            find_annotated_path_to_set(g, start_id, |n, _s: &TaintState| {
                                n == target_id
                            })
                        {
                            let nodes: Vec<u32> = path.into_iter().map(|(n, _s)| n).collect();
                            results_by_path.entry(nodes).or_insert((
                                *span_key,
                                start_vertex,
                                end_vertex,
                            ));
                        }
                    }
                }
            }
        }
    }

    let mut needed_spans = ctx.source_spans.to_vec();
    let mut seen_sites: BTreeSet<(u32, u64)> = ctx
        .source_spans
        .iter()
        .map(|s| (s.func.id, s.insn.id))
        .collect();

    // The call instruction a *call-arg* vertex belongs to. A call-arg vertex is an
    // actual argument at a call and encodes that call's instruction directly (its
    // `insn_id`), which lives in the vertex's own function (the caller). This is how
    // a summarized callee -- linked by an intra summary edge between its actual-arg
    // vertices rather than a Call/Return edge -- is anchored back to its call line.
    let call_arg_site = |node: &FlowNode| -> Option<InsnSiteId> {
        let packed = node.1.as_call_arg()?;
        let CallArgId { insn_id, .. } = CallArgId::try_from(packed).ok()?;
        Some(InsnSiteId::new(node.0, insn_id))
    };

    let mut path_sites = BTreeSet::new();
    for (path, (_fs, src_v, sink_v)) in &results_by_path {
        for window in path.windows(2) {
            if let Some(site) = site_by_edge.get(&(window[0], window[1]))
                && seen_sites.insert((site.func_id.id, site.insn_id.id))
            {
                path_sites.insert((site.func_id, site.insn_id));
            }
        }
        // An interprocedural transfer whose callee was summarized (not descended
        // into) shows up as an *intra* summary edge between the call's actual-arg
        // vertices -- e.g. `transfer(&x.b, y)` links `call-arg(3, 1)` (the tainted
        // input) to `call-arg(3, 0).d` (the tainted output) with no Call/Return edge
        // to anchor. The call instruction is therefore on no path *edge*, but each
        // such call-arg *node* encodes it (see `call_arg_site`). Load those sites so
        // the summarized call line is reported rather than silently elided.
        for &n in path {
            let node = &id_to_node[n as usize];
            if let Some(site) = call_arg_site(node)
                && seen_sites.insert((site.func_id.id, site.insn_id.id))
            {
                path_sites.insert((site.func_id, site.insn_id));
            }
        }
        // The endpoints are anchored at their call sites, and a source -> sink path
        // walks the call-arg vertices via assign edges that carry no instruction. The
        // source/sink call instructions are therefore not on any path edge; pull them
        // from the endpoints so they are still loaded and reported as located sites.
        for ep in sources_at(src_v).iter().chain(sinks_at(sink_v)) {
            if let Some(site) = ep.call_site.and_then(|p| InsnSiteId::try_from(&p).ok())
                && seen_sites.insert((site.func_id.id, site.insn_id.id))
            {
                path_sites.insert((site.func_id, site.insn_id));
            }
        }
    }
    // The native steps of the edges the paths take, which `site_by_edge` and the path's own
    // call-arg nodes do not cover. Only the ones located by address are written.
    let native_steps: BTreeMap<(FlowNode, FlowNode), &[FlowNode]> = ctx
        .facts
        .native_steps
        .iter()
        .map(|(from, to, body)| ((*from, *to), body.as_slice()))
        .collect();
    for path in results_by_path.keys() {
        for window in path.windows(2) {
            let edge = (
                id_to_node[window[0] as usize],
                id_to_node[window[1] as usize],
            );
            for node in native_steps.get(&edge).copied().unwrap_or_default() {
                if let Some(site) = call_arg_site(node)
                    && seen_sites.insert((site.func_id.id, site.insn_id.id))
                {
                    path_sites.insert((site.func_id, site.insn_id));
                }
            }
        }
    }
    // Every source and sink result is located at its call, on a path or not.
    for ep in &endpoints {
        if let Some(site) = call_arg_site(&(ep.infunc, ep.vertex.0, ep.vertex.1))
            && seen_sites.insert((site.func_id.id, site.insn_id.id))
        {
            path_sites.insert((site.func_id, site.insn_id));
        }
    }

    if !path_sites.is_empty() {
        let tainted = TaintedInstructions {
            tainted_insn: path_sites
                .into_iter()
                .map(|(f, i)| {
                    (
                        InsnSiteId::new(f, i).try_into().unwrap(),
                        Label(*crate::facts::EMPTY_STR),
                        FlowVariable::default(),
                        Path::default(),
                    )
                })
                .collect(),
        };
        let path_spans = find_source_ids(
            &ctx.index_dir
                .as_ref()
                .join(schema::index_source_map::FILENAME),
            &tainted,
        )
        .await?;
        needed_spans.extend(path_spans);
    }

    let mut results: Vec<SarifResult> = Vec::new();
    let mut source_data = SourceLocationData::default();
    // Populate id_to_name with names from facts (as fallback)
    for (&id, name) in &ctx.facts.id_to_name {
        source_data.id_to_name.insert(id, name.clone());
    }
    populate_source_info(ctx, profile, sarif_data, &mut source_data, &needed_spans).await?;
    let site_callees = site_callees(&ctx.facts.call, &source_data.id_to_name);

    let mut span_to_location: BTreeMap<SpanKey, Location> = BTreeMap::new();
    for (span_key, _, _, location) in &source_data.batch_data {
        span_to_location.insert(*span_key, location.clone());
    }

    // Each path's own code flow. A path is reported as one result, so it carries only its
    // flow, not those of other paths reported at the same span.
    let mut code_flow_by_path: BTreeMap<&Vec<u32>, CodeFlow> = BTreeMap::new();
    for (path, (_span_key, src_v, sink_v)) in &results_by_path {
        let (sources, sinks) = (sources_at(src_v), sinks_at(sink_v));
        let mut thread_flow_locations = Vec::new();
        // The previous step's location identity, and its instruction.
        let mut last_loc_id: Option<(String, Option<String>)> = None;
        let mut last_site: Option<(u32, u64)> = None;
        // Monotonic step counter for the whole flow, surfaced as SARIF `executionOrder`
        // so a viewer/`jq` can order steps unambiguously.
        let mut exec_order: i64 = 0;
        // Resolve a function id to its (possibly obfuscated) fully-qualified name so a
        // step reads as `... in LX/09h;->A02(...)` rather than a bare vertex token.
        let fname = |fid: FunctionId| -> String {
            source_data
                .id_to_name
                .get(&fid.id)
                .cloned()
                .unwrap_or_else(|| format!("func#{}", fid.id))
        };
        // Emit a located code-flow step for a call instruction, deduping against the
        // previous step's location. An `endpoint` step (`source ...`/`sink ...`) is deduped
        // only against a step at the same instruction: a source-level location can be a
        // whole statement (a CIL sequence point), so in `Sink(F(Source()))` every call has
        // the one location, and deduping by it alone would drop the sink step. The message,
        // `<word> <vertex> in <function>`, and the step's properties are both rendered from
        // `step`, so they cannot disagree about the vertex; whether the step is written does
        // not depend on it. `kinds` are the
        // SARIF well-known step categories (`call`/`return`/`taint`); `exec_order` is
        // bumped so every emitted step carries its temporal order.
        let push_site_step = |thread_flow_locations: &mut Vec<ThreadFlowLocation>,
                              last_loc_id: &mut Option<(String, Option<String>)>,
                              last_site: &mut Option<(u32, u64)>,
                              exec_order: &mut i64,
                              site: &InsnSiteId,
                              endpoint: bool,
                              kinds: Vec<String>,
                              word: &str,
                              step: FlowStep| {
            let Some(loc) = source_data
                .all_locations
                .get(&(site.func_id.id, site.insn_id.id))
            else {
                return;
            };
            // Identity of a physical location for step deduping. Different artifact kinds
            // locate an instruction differently: native code by `address.absoluteAddress`,
            // source by `region.startLine:startColumn`, bytecode (e.g. a `.dex`) by
            // `region.byteOffset`. Build the key from *every* dimension that is present
            // rather than picking one — a first-wins fallback would collapse two steps that
            // agree on one dimension but differ on another (and an all-`None` key collapses
            // every step in a file to `(uri, None)`, flattening whole `.dex` flows down to a
            // lone source step).
            let current_loc_id = loc.physical_location.as_ref().and_then(|p| {
                let uri = p.artifact_location.as_ref()?.uri.as_ref()?.clone();
                let mut parts: Vec<String> = Vec::new();
                if let Some(a) = p.address.as_ref().and_then(|a| a.absolute_address.as_ref()) {
                    parts.push(format!("addr:{a}"));
                }
                if let Some(r) = p.region.as_ref() {
                    if let (Some(l), Some(c)) = (r.start_line, r.start_column) {
                        parts.push(format!("line:{l}:{c}"));
                    }
                    if let Some(b) = r.byte_offset {
                        parts.push(format!("byte:{b}"));
                    }
                }
                let pos = if parts.is_empty() {
                    None
                } else {
                    Some(parts.join("|"))
                };
                Some((uri, pos))
            });
            let current_site = Some((site.func_id.id, site.insn_id.id));
            if current_loc_id.is_some()
                && current_loc_id == *last_loc_id
                && (!endpoint || current_site == *last_site)
            {
                return;
            }
            *last_loc_id = current_loc_id;
            *last_site = current_site;
            *exec_order += 1;
            let vertex = vertex_text(&step.var, &step.path);
            let message = format!("{word} {vertex} in {}", fname(step.named));
            let mut properties =
                BTreeMap::from([("taintVertex".to_string(), serde_json::json!(vertex))]);
            match step.callee {
                StepCallee::Endpoint => {}
                StepCallee::Named(f) => {
                    properties.insert("callee".to_string(), serde_json::json!(fname(f)));
                }
                StepCallee::Summarized => {
                    properties.insert("summarized".to_string(), serde_json::json!(true));
                }
            }
            let mut loc_with_msg = loc.clone();
            loc_with_msg.message = Some(Message::builder().text(message).build());
            thread_flow_locations.push(
                ThreadFlowLocation::builder()
                    .location(loc_with_msg)
                    .execution_order(*exec_order)
                    .kinds(kinds)
                    .properties(
                        PropertyBag::builder()
                            .additional_properties(properties)
                            .build(),
                    )
                    .build(),
            );
        };

        // Lead with the source endpoints' call sites: because the endpoints are
        // anchored at call sites, the source/sink call instructions are not on any
        // path edge (the path walks call-arg vertices via assign edges), so they
        // would otherwise be absent from the code flow. One step per call site, not per
        // endpoint: a step at a site with no location is not deduplicated.
        for (site, src) in endpoint_sites_of(sources) {
            push_site_step(
                &mut thread_flow_locations,
                &mut last_loc_id,
                &mut last_site,
                &mut exec_order,
                &site,
                true,
                vec!["taint".to_string()],
                "source",
                FlowStep {
                    var: src.vertex.0,
                    path: src.vertex.1,
                    callee: StepCallee::Endpoint,
                    named: endpoint_callee(src, &site_callees),
                },
            );
        }
        // The source and sink endpoints are reported by the leading/trailing steps
        // above and below; interior call-arg steps must not collide with them.
        // `push_site_step` dedups by *location*, so an interior step must be skipped
        // whenever it lands on a source/sink endpoint's node OR its call *instruction*
        // -- otherwise, emitted first, its `call ...` message pre-empts the endpoint's
        // `source ...`/`sink ...` step (the code-flow integrity check keys on those).
        // The instruction guard matters because a call passes several actual-arg
        // vertices at one site: the flow can visit a *non-endpoint* formal of the very
        // call the sink is anchored on (e.g. `call-arg(43, -2)` when the sink is
        // `call-arg(43, 0)`), which shares the sink's location and would otherwise
        // swallow its step.
        let endpoint_node_ids: BTreeSet<u32> = [src_v, sink_v]
            .into_iter()
            .filter_map(|v| node_to_id.get(v).copied())
            .collect();
        let endpoint_sites: BTreeSet<(FunctionId, InsnId)> = sources
            .iter()
            .chain(sinks)
            .filter_map(|ep| ep.call_site.and_then(|p| InsnSiteId::try_from(&p).ok()))
            .map(|s| (s.func_id, s.insn_id))
            .collect();

        // Walk the path edge-by-edge: each consecutive `(src_id, dst_id)` pair is
        // a graph edge, and `site_by_edge` gives the call instruction that edge
        // flowed through. Attributing per edge keeps each call site distinct even
        // when the same variable participates in several calls.
        for (i, window) in path.windows(2).enumerate() {
            let (src_id, dst_id) = (window[0], window[1]);
            if let Some(site) = site_by_edge.get(&(src_id, dst_id)) {
                let dst_node = &id_to_node[dst_id as usize];
                // Only a call or a return edge has a site. Another edge with the same two ends
                // would replace its kind here only by coming later in the edge list, which is
                // sorted by kind: an intra edge comes before it, a global edge has a global at
                // one end, and a call edge (call-arg to formal) and a return edge (formal to
                // call-arg) never share both.
                let (kind, callee) = match edge_by_edge.get(&(src_id, dst_id)) {
                    Some(FlowEdge::Call(_)) => ("call", dst_node.0),
                    // The function returned from; the message names the one returned into.
                    Some(FlowEdge::Return(_)) => ("return", id_to_node[src_id as usize].0),
                    other => unreachable!("an edge with a call site is {other:?}"),
                };
                push_site_step(
                    &mut thread_flow_locations,
                    &mut last_loc_id,
                    &mut last_site,
                    &mut exec_order,
                    site,
                    false,
                    vec![kind.to_string()],
                    kind,
                    FlowStep {
                        var: dst_node.1,
                        path: dst_node.2,
                        callee: StepCallee::Named(callee),
                        named: dst_node.0,
                    },
                );
            }
            // A summarized callee contributes no Call/Return edge, so its call line
            // would be skipped by the `site_by_edge` walk above. Surface it from the
            // destination *node* instead: an interior *call-arg* vertex is an actual
            // argument at a call and encodes that call's instruction, so emitting a
            // step there reports the summarized call (e.g. `transfer(&x.b, y)`) that
            // the taint flowed through. Deduping by location collapses the call's
            // several actual-arg vertices to one step.
            //
            // Restricting to call-arg vertices is what keeps this precise: the locals
            // and formals a summary threads through include ones that merely feed the
            // final sink, and surfacing those would both pre-empt that sink's
            // `sink ...` step and, in a case whose point is a *clean* sibling sink,
            // wrongly report its line.
            //
            // The path leaves the call-arg vertex either by a call edge, entering that edge's
            // callee, or by an edge that stands for the call's effect (a summary or a model,
            // to another argument of the call or to a global), entering none.
            let dst_node = &id_to_node[dst_id as usize];
            if !endpoint_node_ids.contains(&dst_id)
                && let Some(site) = call_arg_site(dst_node)
                && !endpoint_sites.contains(&(site.func_id, site.insn_id))
            {
                let entered =
                    path.get(i + 2)
                        .and_then(|&next| match edge_by_edge.get(&(dst_id, next)) {
                            Some(FlowEdge::Call(_)) => Some(id_to_node[next as usize].0),
                            _ => None,
                        });
                let (callee, named) = match entered {
                    Some(f) => (StepCallee::Named(f), f),
                    None => (
                        StepCallee::Summarized,
                        PackedInsnSiteId::try_from(site)
                            .ok()
                            .and_then(|packed| site_callees.get(&packed))
                            .and_then(|callees| callees.first().copied())
                            .unwrap_or(dst_node.0),
                    ),
                };
                push_site_step(
                    &mut thread_flow_locations,
                    &mut last_loc_id,
                    &mut last_site,
                    &mut exec_order,
                    &site,
                    false,
                    vec!["call".to_string()],
                    "call",
                    FlowStep {
                        var: dst_node.1,
                        path: dst_node.2,
                        callee,
                        named,
                    },
                );
            }
            // A call the path crosses on a summary hides the native code below it: write the
            // calls inside it that a flow through the callee passes, each crossed in turn by its
            // own callee's effect. Only steps located by address are native code.
            let edge = (id_to_node[src_id as usize], id_to_node[dst_id as usize]);
            for node in native_steps.get(&edge).copied().unwrap_or_default() {
                let Some(site) = call_arg_site(node) else {
                    continue;
                };
                let by_address = source_data
                    .all_locations
                    .get(&(site.func_id.id, site.insn_id.id))
                    .and_then(|loc| loc.physical_location.as_ref())
                    .is_some_and(|p| p.address.is_some());
                if !by_address {
                    continue;
                }
                let named = PackedInsnSiteId::try_from(site)
                    .ok()
                    .and_then(|packed| site_callees.get(&packed))
                    .and_then(|callees| callees.first().copied())
                    .unwrap_or(node.0);
                push_site_step(
                    &mut thread_flow_locations,
                    &mut last_loc_id,
                    &mut last_site,
                    &mut exec_order,
                    &site,
                    false,
                    vec!["call".to_string()],
                    "call",
                    FlowStep {
                        var: node.1,
                        path: node.2,
                        callee: StepCallee::Summarized,
                        named,
                    },
                );
            }
        }
        // Close with the sink endpoints' call sites, for the same reason.
        for (site, s) in endpoint_sites_of(sinks) {
            push_site_step(
                &mut thread_flow_locations,
                &mut last_loc_id,
                &mut last_site,
                &mut exec_order,
                &site,
                true,
                vec!["taint".to_string()],
                "sink",
                FlowStep {
                    var: s.vertex.0,
                    path: s.vertex.1,
                    callee: StepCallee::Endpoint,
                    named: endpoint_callee(s, &site_callees),
                },
            );
        }

        if !thread_flow_locations.is_empty() {
            code_flow_by_path.insert(
                path,
                CodeFlow::builder()
                    .thread_flows(vec![
                        ThreadFlow::builder()
                            .locations(thread_flow_locations)
                            .build(),
                    ])
                    .build(),
            );
        }
    }

    // Now build results for tainted instructions (only for Debug or Machine profiles)
    if matches!(profile, SarifProfile::Debug | SarifProfile::Machine) {
        let tainted_span_ids: BTreeSet<SpanKey> =
            ctx.source_spans.iter().map(|s| s.key()).collect();

        let mut results_by_span: BTreeMap<SpanKey, SarifResult> = BTreeMap::new();
        for (span_key, func_id, insn_id, location) in &source_data.batch_data {
            if !tainted_span_ids.contains(span_key) {
                continue;
            }
            if results_by_span.contains_key(span_key) {
                continue;
            }

            let mut all_labels = BTreeSet::new();
            let mut labels_to_vertices: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            if let Some(details) = ctx.details_by_span.get(span_key) {
                for (lbl, _func_id, var, pth) in details {
                    all_labels.insert(lbl.clone());
                    let vertex = vertex_text(var, pth);
                    labels_to_vertices
                        .entry(lbl.to_string())
                        .or_default()
                        .insert(vertex);
                }
            }

            let mut sorted_labels: Vec<String> =
                all_labels.into_iter().map(|l| l.to_string()).collect();
            sorted_labels.sort();

            let msg_text = if sorted_labels.is_empty() {
                format!("span {}", span_key.1.0)
            } else {
                format!("Taint flow labelled '{}'", sorted_labels.join("', '"))
            };

            let mut final_msg_text = msg_text;
            if matches!(profile, SarifProfile::Machine) {
                const COMPACT_MAX_MESSAGE_CHARS: usize = 100;
                if let Some((byte_idx, _)) =
                    final_msg_text.char_indices().nth(COMPACT_MAX_MESSAGE_CHARS)
                {
                    final_msg_text.truncate(byte_idx);
                }
            }

            let mut additional_properties = BTreeMap::from([
                ("taintLabels".to_string(), serde_json::json!(sorted_labels)),
                (
                    "taintVertices".to_string(),
                    serde_json::json!(labels_to_vertices),
                ),
            ]);
            if profile == SarifProfile::Debug {
                // The span id alone does not identify a location in a multi-import project --
                // each import numbers its spans from zero -- so name the import beside it.
                additional_properties
                    .insert("fileSpanId".to_string(), serde_json::json!(span_key.1.0));
                additional_properties.insert(
                    "import".to_string(),
                    serde_json::json!(import_name(ctx.imports, span_key.0)),
                );
                additional_properties.insert("funcId".to_string(), serde_json::json!(*func_id));
                additional_properties.insert("insnId".to_string(), serde_json::json!(*insn_id));
            }
            let properties = PropertyBag::builder()
                .additional_properties(additional_properties)
                .build();

            let result = SarifResult::builder()
                .rule_id(TAINTED_INSTRUCTION_RULE_ID.to_string())
                .kind(ResultKind::Informational)
                .level(ResultLevel::None)
                .message(Message::builder().text(final_msg_text).build())
                .locations(vec![location.clone()])
                .properties(properties)
                .build();

            results_by_span.insert(*span_key, result);
        }
        results.extend(results_by_span.into_values());
    }

    // Each global's declaring imports, for naming a source or sink on one. An index
    // without the table (a test fixture) names a global by itself.
    let globals = schema::globals::try_load(ctx.index_dir.as_ref()).unwrap_or_default();
    let mut global_programs: BTreeMap<crate::facts::GlobalId, Vec<String>> = BTreeMap::new();
    for (g, import, _) in &globals {
        let programs = global_programs.entry(*g).or_default();
        let name = import_name(ctx.imports, *import);
        if !programs.contains(&name) {
            programs.push(name);
        }
    }
    // Only the globals a source or sink is on are located, so a project of many imports, each
    // declaring globals, reads no source-info table for a query with no endpoint on a global.
    let endpoint_globals: BTreeSet<crate::facts::GlobalId> = endpoints
        .iter()
        .filter_map(|ep| ep.vertex.0.as_global())
        .collect();
    let located: Vec<_> = globals
        .iter()
        .filter(|(g, _, _)| endpoint_globals.contains(g))
        .cloned()
        .collect();
    let global_declarations = global_declarations(ctx, profile, sarif_data, &located).await?;
    // Which sources and sinks actually matched is part of what the run *did*, so it is
    // reported in every profile rather than only where the extra detail was wanted. These
    // stay `kind: "informational"` / `level: "none"`: they are context, not findings.
    results.extend(format_source_sink_results(
        sarif_data,
        &endpoints,
        &global_programs,
        &global_declarations,
        &source_data.id_to_name,
        &site_callees,
        &source_data.all_locations,
    ));

    if profile == SarifProfile::Agent {
        results.extend(format_absorbing_function_results(
            sarif_data,
            &ctx.taint_results.absorbing_functions,
            &source_data.id_to_name,
        ));
    }

    // Now build results for paths (for Human, Debug, or Agent profiles, one per path)
    let mut path_stats = PathStats::default();
    if profile_finds_paths(profile) {
        for (path, (span_key, src_v, sink_v)) in &results_by_path {
            let span_key = *span_key;
            let (sources, sinks) = (sources_at(src_v), sinks_at(sink_v));
            let location = if let Some(loc) = span_to_location.get(&span_key) {
                loc.clone()
            } else {
                // A path was found but has nowhere to be reported. Counted so the run can
                // say so via `CTADL0103` instead of dropping it in silence.
                path_stats.dropped_no_location += 1;
                continue;
            };

            let taint_labels = distinct_labels(sources);
            let sink_labels = distinct_labels(sinks);

            let mut labels_to_vertices: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            if let Some(details) = ctx.details_by_span.get(&span_key) {
                for (lbl, _func_id, var, pth) in details {
                    let vertex = vertex_text(var, pth);
                    labels_to_vertices
                        .entry(lbl.to_string())
                        .or_default()
                        .insert(vertex);
                }
            }

            let msg_text = format!("Taint flow labelled '{}'", taint_labels.join("', '"));

            let mut final_msg_text = msg_text;
            if matches!(profile, SarifProfile::Machine) {
                const COMPACT_MAX_MESSAGE_CHARS: usize = 100;
                if let Some((byte_idx, _)) =
                    final_msg_text.char_indices().nth(COMPACT_MAX_MESSAGE_CHARS)
                {
                    final_msg_text.truncate(byte_idx);
                }
            }

            // Name the source and sink functions so consumers can match on them directly
            // instead of reconstructing them from the taint statement vertex -- see
            // `endpoint_callees`. `taintLabels` holds the labels of the sources on the path's
            // first vertex and `sinkLabels` those of the sinks on its last; these add the
            // *function names* of the same endpoints.
            let mut source_functions: BTreeSet<String> = BTreeSet::new();
            let mut sink_functions: BTreeSet<String> = BTreeSet::new();
            let names = |ep: &QueryEndpoint| -> Vec<String> {
                endpoint_callees(ep, &site_callees)
                    .iter()
                    .filter_map(|f| source_data.id_to_name.get(&f.id).cloned())
                    .collect()
            };
            for src in sources {
                source_functions.extend(names(src));
            }
            for sink in sinks {
                sink_functions.extend(names(sink));
            }
            let source_functions: Vec<String> = source_functions.into_iter().collect();
            let sink_functions: Vec<String> = sink_functions.into_iter().collect();

            let mut additional_properties = BTreeMap::from([
                ("taintLabels".to_string(), serde_json::json!(taint_labels)),
                ("sinkLabels".to_string(), serde_json::json!(sink_labels)),
                (
                    "taintVertices".to_string(),
                    serde_json::json!(labels_to_vertices),
                ),
            ]);
            if !source_functions.is_empty() {
                additional_properties.insert(
                    "sourceFunctions".to_string(),
                    serde_json::json!(source_functions),
                );
            }
            if !sink_functions.is_empty() {
                additional_properties.insert(
                    "sinkFunctions".to_string(),
                    serde_json::json!(sink_functions),
                );
            }
            let properties = PropertyBag::builder()
                .additional_properties(additional_properties)
                .build();

            if let Some(code_flow) = code_flow_by_path.get(path) {
                let result = SarifResult::builder()
                    .rule_id(TAINTED_PATH_RULE_ID.to_string())
                    // A reported taint path is a finding, not a note: `kind: "fail"` puts
                    // it on the same axis as the `open`/`notApplicable` states the rule
                    // reports when it finds nothing (§3.27.9). `informational` there and
                    // `open` here would be incoherent.
                    .kind(ResultKind::Fail)
                    .level(ResultLevel::Warning)
                    .message(Message::builder().text(final_msg_text).build())
                    .locations(vec![location])
                    .properties(properties)
                    .code_flows(vec![code_flow.clone()])
                    .build();

                results.push(result);
                path_stats.reported += 1;
            } else {
                // Same silent drop as above, one step later: located, but no code flow
                // survived to describe it.
                path_stats.dropped_no_location += 1;
            }
        }
    }

    Ok((results, path_stats))
}

/// The source endpoints and the sink endpoints on one vertex.
#[derive(Default)]
struct VertexEndpoints<'a> {
    sources: Vec<&'a QueryEndpoint>,
    sinks: Vec<&'a QueryEndpoint>,
}

/// The distinct labels of `endpoints`, sorted.
fn distinct_labels(endpoints: &[&QueryEndpoint]) -> Vec<String> {
    let labels: BTreeSet<String> = endpoints.iter().map(|ep| ep.label.to_string()).collect();
    labels.into_iter().collect()
}

/// Each distinct call site of `endpoints`, in site order, with the first endpoint anchored
/// at it.
fn endpoint_sites_of<'a>(
    endpoints: &[&'a QueryEndpoint],
) -> BTreeMap<InsnSiteId, &'a QueryEndpoint> {
    let mut sites = BTreeMap::new();
    for ep in endpoints {
        if let Some(site) = ep.call_site.and_then(|p| InsnSiteId::try_from(&p).ok()) {
            sites.entry(site).or_insert(*ep);
        }
    }
    sites
}

/// A vertex as it is written: its variable, then its access path (`call-arg(3, 0).foo`).
fn vertex_text(var: &FlowVariable, path: &Path) -> String {
    format!("{var}{}", path.to_dot_string())
}

/// A code-flow step before it is written: the one vertex it is at, what it says about the
/// callee of its call, and the function its message names.
struct FlowStep {
    var: FlowVariable,
    path: Path,
    callee: StepCallee,
    named: FunctionId,
}

/// What a code-flow step says about the callee of the call it is at.
enum StepCallee {
    /// A source or sink step says nothing: every callee of its call site is in its result's
    /// `sourceFunctions` or `sinkFunctions`.
    Endpoint,
    /// `callee`: the function the path enters at the call, or, on a return step, the one it
    /// returns from.
    Named(FunctionId),
    /// `summarized: true`: the path crosses the call by its effect (a summary or a model)
    /// without entering a callee, so no callee is named.
    Summarized,
}

/// Each call site's callees in the final call graph, sorted by the name that is written and
/// then deduplicated by it, so the order depends on the program's names, not on its function
/// ids or the order of the call list. A function with no name sorts as `func#<id>`, the text a
/// step's message gives it. Functions with one name are one entry: nothing written tells them
/// apart.
fn site_callees(
    call: &[(PackedInsnSiteId, FunctionId)],
    id_to_name: &BTreeMap<u32, String>,
) -> BTreeMap<PackedInsnSiteId, Vec<FunctionId>> {
    let name = |f: &FunctionId| -> Cow<'_, str> {
        match id_to_name.get(&f.id) {
            Some(n) => Cow::Borrowed(n.as_str()),
            None => Cow::Owned(format!("func#{}", f.id)),
        }
    };
    let mut by_site: BTreeMap<PackedInsnSiteId, Vec<FunctionId>> = BTreeMap::new();
    for (site, callee) in call {
        by_site.entry(*site).or_default().push(*callee);
    }
    for callees in by_site.values_mut() {
        // The id breaks ties between functions with one name, so the one kept does not
        // depend on the order of the call list.
        callees.sort_by(|a, b| name(a).cmp(&name(b)).then(a.id.cmp(&b.id)));
        callees.dedup_by(|a, b| name(a) == name(b));
    }
    by_site
}

/// Every function an endpoint denotes for source/sink *naming*, in [`site_callees`] order.
///
/// A source/sink is modeled on the framework method it calls (e.g.
/// `ContentResolver.query`). A call-site-anchored endpoint's `infunc` is the
/// *caller* (the app method containing the call) and `vertex` is the call-arg
/// vertex; the modeled method is a callee at `call_site`, and the endpoint does not
/// record which one, so this is all of them. Function-anchored endpoints (no call site:
/// a local/global port or a callee with no callers) keep `infunc`.
fn endpoint_callees<'a>(
    ep: &'a QueryEndpoint,
    site_callees: &'a BTreeMap<PackedInsnSiteId, Vec<FunctionId>>,
) -> &'a [FunctionId] {
    ep.call_site
        .and_then(|site| site_callees.get(&site))
        .map(Vec::as_slice)
        .unwrap_or(std::slice::from_ref(&ep.infunc))
}

/// The one function an endpoint is named by where one is written: the first of
/// [`endpoint_callees`].
fn endpoint_callee(
    ep: &QueryEndpoint,
    site_callees: &BTreeMap<PackedInsnSiteId, Vec<FunctionId>>,
) -> FunctionId {
    endpoint_callees(ep, site_callees)[0]
}

fn format_source_sink_results(
    sarif_data: &mut SarifData,
    endpoints: &[&QueryEndpoint],
    global_programs: &BTreeMap<crate::facts::GlobalId, Vec<String>>,
    global_declarations: &BTreeMap<crate::facts::GlobalId, Vec<PhysicalLocation>>,
    id_to_name: &BTreeMap<u32, String>,
    site_callees: &BTreeMap<PackedInsnSiteId, Vec<FunctionId>>,
    all_locations: &BTreeMap<(u32, u64), Location>,
) -> Vec<SarifResult> {
    let mut source_sink_results = Vec::new();

    // Collect all source and sink nodes with their endpoints
    for endpoint in endpoints {
        let is_source = endpoint.direction == crate::facts::TaintDirection::Forward;
        let is_sink = endpoint.direction == crate::facts::TaintDirection::Backward;

        let node = (endpoint.infunc, endpoint.vertex.0, endpoint.vertex.1);
        // Use the logical location of the source, and use the physical location additionally if it's available
        if is_source || is_sink {
            let rule_id = if is_source {
                TAINT_SOURCE_RULE_ID
            } else {
                TAINT_SINK_RULE_ID
            };
            // Render the full vertex (variable *and* path) so distinct
            // endpoints on the same variable -- e.g. a model that taints both
            // `Argument(1).deref` and `Argument(1).deref.deref` -- read as the
            // separate sources they are, instead of collapsing to identical
            // "formal(1) in function main" lines. The label (taint kind) is the
            // other distinguishing field; carry it in `properties` below.
            let vertex = vertex_text(&node.1, &node.2);
            let callee_id = endpoint_callee(endpoint, site_callees);
            let label = endpoint.label.0.to_string();
            // A global is anchored at no function. It is named by a logical location
            // naming the programs that declare it and the global, `<import>::$name`, and located
            // at its declaration in each import that recorded one; a global several
            // imports declare is one variable (G3), named by each.
            let (owner, fully_qualified_name, kind) = match node.1.as_global() {
                Some(g) => {
                    let programs = global_programs
                        .get(&g)
                        .map(|p| p.join(", "))
                        .unwrap_or_default();
                    let fq = if programs.is_empty() {
                        g.to_string()
                    } else {
                        format!("{programs}::{g}")
                    };
                    (format!("global {fq}"), fq, "variable")
                }
                None => {
                    let name = id_to_name
                        .get(&callee_id.id)
                        .cloned()
                        .unwrap_or_else(|| "unknown".to_string());
                    (format!("function {name}"), name, "member")
                }
            };
            let msg_text = if is_source {
                format!("Source of tainted data: {vertex} in {owner} (kind '{label}')")
            } else {
                format!("Sink of tainted data: {vertex} in {owner} (kind '{label}')")
            };

            let loc_idx = *sarif_data
                .global_logical_locations_map
                .entry(fully_qualified_name.clone())
                .or_insert_with(|| {
                    let idx = sarif_data.global_logical_locations.len();
                    sarif_data.global_logical_locations.push(
                        LogicalLocation::builder()
                            .kind(kind)
                            .name(fully_qualified_name.clone())
                            .fully_qualified_name(fully_qualified_name)
                            .build(),
                    );
                    idx
                });

            let logical_location = LogicalLocation::builder().index(loc_idx as i64).build();
            let mut locations = vec![
                Location::builder()
                    .logical_locations(vec![logical_location.clone()])
                    .build(),
            ];

            if let Some(declared) = node.1.as_global().and_then(|g| global_declarations.get(&g)) {
                locations = declared
                    .iter()
                    .map(|physical| {
                        Location::builder()
                            .physical_location(physical.clone())
                            .logical_locations(vec![logical_location.clone()])
                            .build()
                    })
                    .collect();
            } else if let Some(packed) = node.1.as_call_arg()
                && let Ok(CallArgId { insn_id, .. }) = CallArgId::try_from(packed)
                && let Some(physical_loc) = all_locations.get(&(node.0.id, insn_id.id))
            {
                // A call-arg vertex is at its call, an instruction of the vertex's function.
                let mut loc_with_phys = physical_loc.clone();
                loc_with_phys.logical_locations = Some(vec![logical_location]);
                locations = vec![loc_with_phys];
            }

            let properties = PropertyBag::builder()
                .additional_properties(BTreeMap::from([
                    ("taintLabels".to_string(), serde_json::json!([label])),
                    ("taintVertex".to_string(), serde_json::json!(vertex)),
                ]))
                .build();

            let result = SarifResult::builder()
                .rule_id(rule_id.to_string())
                .kind(ResultKind::Informational)
                .level(ResultLevel::None)
                .message(Message::builder().text(msg_text).build())
                .locations(locations)
                .properties(properties)
                .build();

            source_sink_results.push(result);
        }
    }
    source_sink_results
}

fn format_absorbing_function_results(
    sarif_data: &mut SarifData,
    absorbing_functions: &[(FunctionId, QueryEndpoint, FormalIndex)],
    id_to_name: &BTreeMap<u32, String>,
) -> Vec<SarifResult> {
    let mut results = Vec::new();

    // Group by FunctionId, then map FormalIndex -> Set of Labels
    let mut grouped: BTreeMap<FunctionId, BTreeMap<FormalIndex, BTreeSet<String>>> =
        BTreeMap::new();

    for (fid, qe, formal) in absorbing_functions {
        grouped
            .entry(*fid)
            .or_default()
            .entry(*formal)
            .or_default()
            .insert(qe.label.0.to_string());
    }

    for (fid, formals_map) in grouped {
        let func_name = id_to_name
            .get(&fid.id)
            .cloned()
            .unwrap_or_else(|| "unknown".to_string());

        let msg_text = format!("Absorbing function: {} receives tainted data", func_name);

        // Convert the BTreeMap<FormalIndex, BTreeSet<String>> into a format for JSON serialization
        let mut tainted_formals_json: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (formal_idx, labels) in formals_map {
            let sorted_labels: Vec<String> = labels.into_iter().collect();
            tainted_formals_json.insert(formal_idx.to_string(), sorted_labels);
        }

        let properties = PropertyBag::builder()
            .additional_properties(BTreeMap::from([(
                "taintedFormals".to_string(),
                serde_json::json!(tainted_formals_json),
            )]))
            .build();

        // Logical location for the absorbing function
        let loc_idx = *sarif_data
            .global_logical_locations_map
            .entry(func_name.clone())
            .or_insert_with(|| {
                let idx = sarif_data.global_logical_locations.len();
                sarif_data.global_logical_locations.push(
                    LogicalLocation::builder()
                        .kind("function")
                        .name(func_name.clone())
                        .fully_qualified_name(func_name)
                        .build(),
                );
                idx
            });

        let logical_location = LogicalLocation::builder().index(loc_idx as i64).build();
        let location = Location::builder()
            .logical_locations(vec![logical_location])
            .build();

        let result = SarifResult::builder()
            .rule_id(ABSORBING_FUNCTION_RULE_ID.to_string())
            .kind(ResultKind::Informational)
            .level(ResultLevel::None)
            .message(Message::builder().text(msg_text).build())
            .locations(vec![location])
            .properties(properties)
            .build();
        results.push(result);
    }
    results
}

/// Look up the sites in the index source map and return their source spans.
///
/// Each span comes back with the import it was numbered in: the id alone is meaningless
/// project-wide (see [`SourceSpan`]).
pub async fn find_source_ids(
    source_map: &path::Path,
    tainted: &TaintedInstructions,
) -> Result<Vec<SourceSpan>, Error> {
    let mut ctx = SessionContext::new();
    register_parquet_checked(&ctx, "index_source_map", object_store_path(source_map)).await?;

    build_selector_table(&mut ctx, tainted)
        .await
        .err_context(|| "building selector tables")?;

    let sql = "
        SELECT index_source_map.source_span_id, index_source_map.import_id,
               index_source_map.func_id, index_source_map.insn_id
        FROM index_source_map
        JOIN site_id
        ON index_source_map.func_id = site_id.func_id
        AND index_source_map.insn_id = site_id.insn_id
        WHERE index_source_map.source_span_id != 0
        ORDER BY index_source_map.import_id, index_source_map.source_span_id
    ";

    let mut batches = ctx.sql(sql).await?.collect().await?;
    let mut result = Vec::new();

    for batch in batches.drain(..) {
        let span_ids = batch
            .column(0)
            .as_any()
            .downcast_ref::<UInt32Array>()
            .unwrap();
        let import_ids = batch
            .column(1)
            .as_any()
            .downcast_ref::<UInt32Array>()
            .unwrap();
        let func_ids = batch
            .column(2)
            .as_any()
            .downcast_ref::<UInt32Array>()
            .unwrap();
        let insn_ids = batch
            .column(3)
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap();

        for i in 0..batch.num_rows() {
            result.push(SourceSpan {
                span: FileSpanId(span_ids.value(i)),
                import: ImportId(import_ids.value(i)),
                func: FunctionId::new(func_ids.value(i)),
                insn: InsnId::new(insn_ids.value(i)),
            });
        }
    }
    Ok(result)
}

/// The functions of native code in the index at `index_dir`: those with an instruction from a
/// pcode import, whose locations are addresses. Empty, without reading the source map, when no
/// import is pcode.
pub fn native_functions(index_dir: &path::Path) -> Result<Vec<(FunctionId,)>, Error> {
    let pcode: Vec<u32> = load_import_sources(index_dir)?
        .iter()
        .filter(|i| i.language == ArtifactLanguage::Pcode)
        .map(|i| i.id.0)
        .collect();
    if pcode.is_empty() {
        return Ok(Vec::new());
    }
    let source_map = index_dir.join(schema::index_source_map::FILENAME);
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let ctx = SessionContext::new();
        register_parquet_checked(&ctx, "index_source_map", object_store_path(&source_map)).await?;
        let ids = pcode
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT DISTINCT func_id FROM index_source_map WHERE import_id IN ({ids}) \
             ORDER BY func_id"
        );
        let mut out = Vec::new();
        for batch in ctx.sql(&sql).await?.collect().await? {
            let func_ids = batch
                .column(0)
                .as_any()
                .downcast_ref::<UInt32Array>()
                .unwrap();
            out.extend(func_ids.iter().flatten().map(|f| (FunctionId::new(f),)));
        }
        Ok(out)
    })
}

/// The imports an index was built from, in the order it walked them, each paired with the
/// source-info database its spans are numbered in.
///
/// The names come from the index (`import_id.parquet`), not from the project config: a project
/// whose import list changed since it was indexed would otherwise shift every span onto the
/// wrong artifact, silently. An import named there but no longer loadable from the store is
/// kept as a hole, so the ids of the imports after it still line up; spans landing in that hole
/// simply go unresolved.
fn load_import_sources(index_dir: &path::Path) -> Result<Vec<ImportSource>, Error> {
    let names = schema::import_id::try_load(index_dir)?;
    let mut imports = Vec::with_capacity(names.len());
    for (id, name) in names {
        let import = match crate::project::ArtifactImport::load_by_name(&name) {
            Ok(import) => import,
            Err(e) => {
                log::warn!(
                    "index was built from import '{name}', which cannot be loaded now ({e}); \
                     source locations from it will be missing"
                );
                continue;
            }
        };
        // A `ghidra://…` artifact is a project URL, not a path, so it roots nothing; its
        // locations fall back to whatever the frontend recorded (see
        // `source_artifact_location`).
        let artifact_path = import
            .artifact_path
            .is_absolute()
            .then(|| import.artifact_path.clone());
        imports.push(ImportSource {
            id,
            name,
            source_info_dir: import.source_info_dir(),
            language: import.language,
            image_base: import.image_base,
            artifact_path,
        });
    }
    Ok(imports)
}

/// The store name of an import, for reporting. Falls back to the raw id for an import the
/// index named but the store no longer has (see [`load_import_sources`]).
fn import_name(imports: &[ImportSource], id: ImportId) -> String {
    imports
        .iter()
        .find(|i| i.id == id)
        .map(|i| i.name.clone())
        .unwrap_or_else(|| format!("import#{}", id.0))
}

/// Creates and registers a selector table 'site_id' with two columns: 'function_id' and 'insn_id'.
/// There's one row per tainted instruction.
async fn build_selector_table(
    ctx: &mut SessionContext,
    tainted: &TaintedInstructions,
) -> Result<(), Error> {
    let mut sites = BTreeSet::new();
    for (site_id, _, _, _) in &tainted.tainted_insn {
        let site_id = InsnSiteId::unpack(site_id).expect("unpack error");
        sites.insert((site_id.func_id.id, site_id.insn_id.id));
    }
    let tuples: Vec<_> = sites.into_iter().collect();
    let function_id_array =
        UInt32Array::from(tuples.iter().copied().map(|(id, _)| id).collect::<Vec<_>>());
    let insn_id_array =
        UInt64Array::from(tuples.iter().copied().map(|(_, id)| id).collect::<Vec<_>>());
    let schema = Arc::new(Schema::new(vec![
        Field::new("func_id", DataType::UInt32, false),
        Field::new("insn_id", DataType::UInt64, false),
    ]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![Arc::new(function_id_array), Arc::new(insn_id_array)],
    )
    .err_context(|| "building selector table")?;
    let table = MemTable::try_new(schema, vec![vec![batch]])?;
    ctx.register_table("site_id", Arc::new(table))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::FormalIndex;

    /// `CTADL0004` speaks Portcullis: a rule, its body, a local. A JSON file reaches the engine
    /// as its migration, so these are the words for it too.
    #[test]
    fn unmatched_messages_name_rules_and_locals() {
        let stats = |reasons: &[UnmatchedReason], functions| EndpointStats {
            ports_declared: 1,
            endpoints_matched: 0,
            functions_matched: functions,
            unmatched: reasons.iter().cloned().collect(),
        };
        let m = unmatched_message(
            3,
            "m.ctadl",
            "sink",
            &stats(&[UnmatchedReason::NoFunctionMatched], 0),
        );
        assert_eq!(m.message_id, DEAD_NO_FUNCTION);
        assert_eq!(
            m.text,
            "Model rule 3 in 'm.ctadl' declares a sink, but its body matched no function in the \
             program, so it contributes nothing to the query."
        );
        let m = unmatched_message(
            3,
            "m.ctadl",
            "source",
            &stats(&[UnmatchedReason::LocalNotFound("buf".to_string())], 2),
        );
        assert_eq!(m.message_id, DEAD_LOCAL_NOT_FOUND);
        assert_eq!(m.arguments, ["3", "m.ctadl", "source", "buf", "2"]);
        assert_eq!(
            m.text,
            "Model rule 3 in 'm.ctadl' declares a source on a local: its body matched 2 \
             function(s), but none of them has a local 'buf', so it contributes nothing to the \
             query."
        );
        assert_eq!(m.variable.as_deref(), Some("buf"));
        for m in [
            &m.text,
            &unmatched_message(
                0,
                "m.ctadl",
                "sink",
                &stats(
                    &[
                        UnmatchedReason::NoFunctionMatched,
                        UnmatchedReason::LocalNotFound("buf".to_string()),
                    ],
                    0,
                ),
            )
            .text,
        ] {
            for json in ["generator", "'where'", "Variable("] {
                assert!(!m.contains(json), "{m}");
            }
        }
    }

    #[test]
    fn object_store_path_absolutizes_relative_input() {
        // A relative path must be resolved to an absolute `file://` URL, not left
        // as a bogus `file:///<relative>` rooted at the filesystem root. Compute
        // the expectation from the cwd the same way the function does.
        let rel = path::Path::new("mystore/imports/bt/file_spans.parquet");
        let expected = url::Url::from_file_path(path::absolute(rel).unwrap())
            .unwrap()
            .to_string();
        assert_eq!(object_store_path(rel), expected);
        assert!(object_store_path(rel).starts_with("file:///"));
        // The relative components survive absolutization.
        assert!(object_store_path(rel).ends_with("mystore/imports/bt/file_spans.parquet"));
    }

    #[test]
    #[cfg(not(windows))]
    fn object_store_path_preserves_absolute_input() {
        let abs = path::Path::new("/var/data/store/file_spans.parquet");
        assert_eq!(
            object_store_path(abs),
            "file:///var/data/store/file_spans.parquet"
        );
    }

    #[test]
    #[cfg(windows)]
    fn object_store_path_handles_windows_verbatim() {
        // Verbatim `\\?\` paths are absolute; the `\\?\` prefix is stripped so
        // object_store gets a clean drive-letter URL.
        let verbatim = path::Path::new(r"\\?\C:\proj\store\file_spans.parquet");
        assert_eq!(
            object_store_path(verbatim),
            "file:///C:/proj/store/file_spans.parquet"
        );
        // A plain absolute Windows path round-trips too.
        let plain = path::Path::new(r"C:\proj\store\file_spans.parquet");
        assert_eq!(
            object_store_path(plain),
            "file:///C:/proj/store/file_spans.parquet"
        );
    }

    fn formal(i: i16) -> FlowVariable {
        FlowVariable::formal_index(FormalIndex::new(i))
    }

    /// An endpoint on `formal(0)` of `func`.
    fn endpoint(func: u32, label: &str, dir: TaintDirection) -> QueryEndpoint {
        endpoint_on(func, formal(0), label, dir)
    }

    /// An endpoint on an arbitrary vertex of `func`.
    fn endpoint_on(
        func: u32,
        var: FlowVariable,
        label: &str,
        dir: TaintDirection,
    ) -> QueryEndpoint {
        QueryEndpoint {
            infunc: FunctionId::new(func),
            vertex: FlowVertex::new(var, Path::empty()),
            label: Label(label.into()),
            direction: dir,
            call_site: None,
            saturating: false,
        }
    }

    /// A taint fact placing endpoint `ep` on the vertex `(func, var)`. The taint
    /// state is incidental (the graph nodes are bare vertices), so it is always
    /// `Free`.
    fn taint_fact(
        func: u32,
        var: FlowVariable,
        ep: QueryEndpoint,
    ) -> (FunctionId, TaintState, FlowVariable, Path, QueryEndpoint) {
        (
            FunctionId::new(func),
            TaintState::Free,
            var,
            Path::empty(),
            ep,
        )
    }

    /// A graph vertex `(func, var)` (with the empty path).
    fn node(func: u32, var: FlowVariable) -> FlowNode {
        (FunctionId::new(func), var, Path::empty())
    }

    /// An arbitrary call instruction to anchor `Call`/`Return` edges in tests.
    fn a_site() -> crate::facts::PackedInsnSiteId {
        crate::facts::PackedInsnSiteId::try_from_parts(FunctionId::new(9), InsnId::new(1)).unwrap()
    }

    fn taint_results(
        edges: Vec<(
            FlowEdge,
            FunctionId,
            FlowVariable,
            Path,
            FunctionId,
            FlowVariable,
            Path,
        )>,
    ) -> TaintAnalysisResults {
        TaintAnalysisResults {
            edges,
            tainted_insns: TaintedInstructions {
                tainted_insn: vec![],
            },
            absorbing_functions: vec![],
        }
    }

    /// A `label`-classified edge along which data flows `src -> dst`, in the same
    /// execution / data-flow order the query engine persists.
    #[allow(clippy::type_complexity)]
    fn edge(
        label: FlowEdge,
        src: FlowNode,
        dst: FlowNode,
    ) -> (
        FlowEdge,
        FunctionId,
        FlowVariable,
        Path,
        FunctionId,
        FlowVariable,
        Path,
    ) {
        (label, src.0, src.1, src.2, dst.0, dst.1, dst.2)
    }

    /// A source in function 1 connected by one propagation edge to a sink in
    /// function 2 yields exactly one source -> sink path, anchored at the right
    /// nodes.
    #[test]
    fn finds_path_for_connected_source_and_sink() {
        let source = endpoint(1, "X", TaintDirection::Forward);
        let sink = endpoint(2, "X", TaintDirection::Backward);
        let src_node = node(1, formal(0));
        let sink_node = node(2, formal(0));

        let facts = FormatFacts {
            taint: vec![
                // sink node is forward-tainted by the source endpoint
                taint_fact(2, formal(0), source.clone()),
                // source node is backward-tainted by the sink endpoint
                taint_fact(1, formal(0), sink.clone()),
            ],
            ..Default::default()
        };
        // One edge, oriented as data flows: source node -> sink node.
        let results = taint_results(vec![edge(FlowEdge::Intra, src_node, sink_node)]);

        let paths = find_endpoint_paths(&facts, &results);
        assert_eq!(paths.len(), 1, "expected exactly one source->sink path");
        assert_eq!(paths[0].source, source);
        assert_eq!(paths[0].sink, sink);

        let fg = build_taint_flow_graph(&facts, &results);
        assert_eq!(paths[0].nodes.first(), Some(&fg.node_to_id[&src_node]));
        assert_eq!(paths[0].nodes.last(), Some(&fg.node_to_id[&sink_node]));
    }

    /// With no propagation edge, the source cannot reach the sink, so the human
    /// profile reports no path.
    #[test]
    fn finds_no_path_when_disconnected() {
        let source = endpoint(1, "X", TaintDirection::Forward);
        let sink = endpoint(2, "X", TaintDirection::Backward);

        let facts = FormatFacts {
            taint: vec![
                taint_fact(2, formal(0), source),
                taint_fact(1, formal(0), sink),
            ],
            ..Default::default()
        };
        let results = taint_results(vec![]);

        let paths = find_endpoint_paths(&facts, &results);
        assert!(
            paths.is_empty(),
            "disconnected endpoints must not yield a path"
        );
    }

    /// Taint that enters a callee through a `Call` edge (moving the search's
    /// [`TaintState`] annotation to `Restricted`) must not then be spliced onto a
    /// `Return` edge: a `Restricted` return is exactly the unrealizable
    /// call/return mismatch the annotation prunes.
    ///
    /// Layout (forward analysis): source `S` in func 1 flows through a `Call`
    /// into callee formal `F` in func 2 (so the annotation becomes `Restricted`).
    /// From `F` a `Return` edge leads to `T` in func 1, where the sink lives.
    /// Because the annotation is `Restricted` at `F`, `TaintState::expand` prunes
    /// the `Return`, so no source -> sink path exists.
    #[test]
    fn taint_state_blocks_unrealizable_call_return() {
        let source = endpoint_on(1, formal(0), "X", TaintDirection::Forward);
        let sink = endpoint_on(1, formal(1), "X", TaintDirection::Backward);

        // s: source in caller; f: callee formal; t: returned-to vertex in caller.
        let s = node(1, formal(0));
        let f = node(2, formal(0));
        let t = node(1, formal(1));

        let facts = FormatFacts {
            taint: vec![
                taint_fact(1, formal(0), source.clone()),
                taint_fact(1, formal(1), sink.clone()),
            ],
            ..Default::default()
        };
        let results = taint_results(vec![
            // call: S flows into the callee formal (annotation -> Restricted).
            edge(FlowEdge::Call(a_site()), s, f),
            // return: F flows back out to T, but a Restricted return is pruned.
            edge(FlowEdge::Return(a_site()), f, t),
        ]);

        let paths = find_endpoint_paths(&facts, &results);
        assert!(
            paths.is_empty(),
            "call/return mismatch must not surface as a realizable path"
        );
    }

    /// The realizable counterpart: a source in the caller flows through a `Call`
    /// into a callee, where the sink lives. The `Call` moves the annotation to
    /// `Restricted` but the sink is right there, so the path is found.
    #[test]
    fn finds_realizable_path_through_call() {
        let source = endpoint_on(1, formal(0), "X", TaintDirection::Forward);
        let sink = endpoint_on(2, formal(0), "X", TaintDirection::Backward);

        let s = node(1, formal(0));
        let f = node(2, formal(0));

        let facts = FormatFacts {
            taint: vec![
                taint_fact(1, formal(0), source.clone()),
                // The sink endpoint sits on the callee formal.
                taint_fact(2, formal(0), sink.clone()),
            ],
            ..Default::default()
        };
        // call: S flows into the callee formal.
        let results = taint_results(vec![edge(FlowEdge::Call(a_site()), s, f)]);

        let paths = find_endpoint_paths(&facts, &results);
        assert_eq!(paths.len(), 1, "expected the realizable call path");
        assert_eq!(paths[0].source, source);
        assert_eq!(paths[0].sink, sink);

        // The path ends on the callee formal F.
        let fg = build_taint_flow_graph(&facts, &results);
        assert_eq!(paths[0].nodes.last(), Some(&fg.node_to_id[&f]));
    }

    /// A `Return` taken while still `Free` (the search has not descended through
    /// a `Call`) is realizable: entering a callee's returned value and flowing
    /// back to an unknown caller is allowed, and keeps the annotation `Free`.
    #[test]
    fn finds_realizable_return_path() {
        let source = endpoint_on(2, formal(0), "X", TaintDirection::Forward);
        let sink = endpoint_on(1, formal(1), "X", TaintDirection::Backward);

        // f: source on a callee vertex; t: returned-to vertex in the caller.
        let f = node(2, formal(0));
        let t = node(1, formal(1));

        let facts = FormatFacts {
            taint: vec![
                taint_fact(2, formal(0), source.clone()),
                taint_fact(1, formal(1), sink.clone()),
            ],
            ..Default::default()
        };
        // return: F flows out to T while the annotation is still Free.
        let results = taint_results(vec![edge(FlowEdge::Return(a_site()), f, t)]);

        let paths = find_endpoint_paths(&facts, &results);
        assert_eq!(paths.len(), 1, "expected the realizable return path");
        assert_eq!(paths[0].source, source);
        assert_eq!(paths[0].sink, sink);

        let fg = build_taint_flow_graph(&facts, &results);
        assert_eq!(paths[0].nodes.first(), Some(&fg.node_to_id[&f]));
        assert_eq!(paths[0].nodes.last(), Some(&fg.node_to_id[&t]));
    }

    fn site(insn: u64) -> PackedInsnSiteId {
        PackedInsnSiteId::try_from_parts(FunctionId::new(1), InsnId::new(insn)).unwrap()
    }

    fn names(pairs: &[(u32, &str)]) -> BTreeMap<u32, String> {
        pairs.iter().map(|&(id, n)| (id, n.to_string())).collect()
    }

    /// A site's callees are sorted by name and deduplicated, whatever order the call list
    /// gives them in.
    #[test]
    fn site_callees_sorted_by_name() {
        let (s, t) = (site(1), site(2));
        // Ids in the opposite order of the names, so a sort by id would fail.
        let (f_a, f_b, f_c) = (
            FunctionId::new(30),
            FunctionId::new(20),
            FunctionId::new(10),
        );
        let id_to_name = names(&[(30, "a"), (20, "b"), (10, "c")]);
        let mut rows = vec![(s, f_b), (s, f_a), (s, f_a), (t, f_c)];
        let expected = BTreeMap::from([(s, vec![f_a, f_b]), (t, vec![f_c])]);
        assert_eq!(site_callees(&rows, &id_to_name), expected);
        rows.reverse();
        assert_eq!(site_callees(&rows, &id_to_name), expected);
    }

    /// A function with no name sorts, and is written, as `func#<id>`.
    #[test]
    fn site_callees_unnamed() {
        let s = site(1);
        // `func#7` sorts after `fun` and before `g`; by id, 7 would come first.
        let (named_f, unnamed, named_g) =
            (FunctionId::new(8), FunctionId::new(7), FunctionId::new(9));
        let id_to_name = names(&[(8, "fun"), (9, "g")]);
        let callees = site_callees(&[(s, named_g), (s, unnamed), (s, named_f)], &id_to_name);
        assert_eq!(callees[&s], vec![named_f, unnamed, named_g]);

        let ep = QueryEndpoint {
            call_site: Some(s),
            ..endpoint(1, "L", TaintDirection::Backward)
        };
        let only_unnamed = site_callees(&[(s, unnamed)], &id_to_name);
        assert_eq!(endpoint_callee(&ep, &only_unnamed), unnamed);
        assert_eq!(endpoint_callees(&ep, &only_unnamed), [unnamed]);
    }

    /// Two functions with one name are one callee: nothing written tells them apart. The
    /// one kept does not depend on the order of the call list.
    #[test]
    fn site_callees_same_name_once() {
        let s = site(1);
        let (f1, f2) = (FunctionId::new(1), FunctionId::new(2));
        let id_to_name = names(&[(1, "same"), (2, "same")]);
        assert_eq!(
            site_callees(&[(s, f1), (s, f2)], &id_to_name),
            BTreeMap::from([(s, vec![f1])])
        );
        assert_eq!(
            site_callees(&[(s, f2), (s, f1)], &id_to_name),
            BTreeMap::from([(s, vec![f1])])
        );
    }

    /// An endpoint with no call site, or at a site with no callee, is named by `infunc`.
    #[test]
    fn endpoint_callees_fall_back_to_infunc() {
        let ep = endpoint(4, "L", TaintDirection::Forward);
        let empty = BTreeMap::new();
        assert_eq!(endpoint_callees(&ep, &empty), [FunctionId::new(4)]);
        let at_site = QueryEndpoint {
            call_site: Some(site(1)),
            ..ep.clone()
        };
        assert_eq!(endpoint_callee(&at_site, &empty), FunctionId::new(4));
    }
}
