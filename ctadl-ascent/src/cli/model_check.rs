/*! What a model file matches, when there is no index to query.

Model matching is split in two, and only the second half needs an index. **Stage 1** runs every
rule (a JSON generator as its migration) against one program's functions, method table and call
sites -- it reads an artifact import and nothing else. **Stage 2** resolves the matched names to
[`crate::facts::FunctionId`]s and fans endpoints out over call sites.

`ctadl query` runs Stage 1 either way. When the project has no index it cannot run Stage 2, and
instead of failing outright it reports what Stage 1 alone found (see [`super::query`]) -- which
is most of what a model file being written needs, because functions are never optimized out, so
a source or sink naming a function call is fully decided in Stage 1.

Two passes are joined into one [`ModelCheck`]:

- **Inventory**, per model file and needing no program at all: what each generator declares
  (`find`, its `model` keys) and what its `in` clause says. This is what makes the report honest
  about scope. A JSON file is matched as its DSL migration, where `in` is an ordinary attribute
  test, so a generator whose scope excludes every import runs and matches nothing --
  indistinguishable from a dead one if you only look at the matching pass.
- **Matching**, per import: the DSL engine, over every file, a JSON one migrated first.

# What it deliberately cannot tell you

Each of these is stated once, in the `CTADL0008` notification, rather than left implicit: a
count that looks like a match but is not is worse than no count.

- **`find: callsites`** -- Stage 1 counts the callees some call site names, not the sites, so
  "3 callees" says nothing about how many sites the endpoints land on.
- **`Argument(*)`** -- expands over an arity computed from actual parameters and call sites
  across every import, which only the fact base has.
- **A matched name can still vanish.** Stage 2 raises `CTADL0005` for a name the index does not
  contain.
- **Bridge pair counts.** A bridge that paired no functions is reported; the count of call
  pairs needs the fact base, so none is.
- **Cross-import bridges.** A bridge's sides can live in two imports, so a bridge verdict is
  only meaningful over every import the real project will index.
*/

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::error::{Error, ErrorContext};
use crate::facts::TaintDirection;
use crate::models::portcullis::ast::Target;
use crate::models::spec::{self, ProgramScope};
use crate::models::{
    self, EndpointStats, ImportScope, MatchedFunctions, ProgramMatchIndex, ProgramModelMatches,
    PropagationStats,
};
use crate::project::{AnalysisProject, ArtifactImport};
use crate::query_engine::formatter::{
    BridgeDiagnosis, GeneratorMatch, IndexTimeDead, ModelCheck, ModelFileError, QueryDiagnostics,
    ScopeExcluded,
};
use ctadl_ir::ProgramInfo;

/// How many matched function names to keep per generator, for the `CTADL0011` sample.
///
/// A cap and not a flag: the names answer "did this `where` select what I meant", which a
/// handful answers, and the exact count is reported beside them.
const SAMPLE_CAP: usize = 5;

/// Everything the check found, in the two pieces `cli::query` hands the SARIF writer.
#[derive(Debug, Default)]
pub struct ModelCheckOutcome {
    /// What only this pass knows, rendered as `CTADL0008`-`CTADL0012`.
    pub check: ModelCheck,
    /// Stage 1's per-declaration counters, keyed the way
    /// [`crate::query_engine::formatter::QueryDiagnostics::generator_stats`] wants them, so an
    /// endpoint that matched nothing raises the same `CTADL0004` it would after an index.
    pub endpoint_stats: BTreeMap<(PathBuf, usize, TaintDirection), EndpointStats>,
    /// What the right side of the files' query names: `sink` when they hold none.
    pub target: Target,
    /// [`Self::endpoint_stats`] for the generators that declare a sanitizer, which has no
    /// direction.
    pub sanitizer_stats: BTreeMap<(PathBuf, usize), EndpointStats>,
}

impl ModelCheckOutcome {
    /// Ports declared in one direction, over every file.
    pub fn ports_declared(&self, direction: TaintDirection) -> usize {
        self.endpoint_stats
            .iter()
            .filter(|((_, _, d), _)| *d == direction)
            .map(|(_, stats)| stats.ports_declared)
            .sum()
    }

    /// Stage-1 rows emitted in one direction, over every file. Pre-fan-out: see the module
    /// docs, and the `CTADL0100` wording that says so in the file itself.
    pub fn rows_matched(&self, direction: TaintDirection) -> usize {
        self.endpoint_stats
            .iter()
            .filter(|((_, _, d), _)| *d == direction)
            .map(|(_, stats)| stats.endpoints_matched)
            .sum()
    }

    /// Whether a model file could not be read, or holds a malformed generator. `ctadl query`
    /// fails the run on this *after* writing the report, which is what explains it.
    pub fn has_file_errors(&self) -> bool {
        !self.check.file_errors.is_empty()
    }

    /// How many declarations matched nothing: one per `CTADL0004` the report will carry.
    ///
    /// In declaration units, not generator ones -- a generator declaring both a source and a
    /// sink can be dead in one and live in the other, and counting it once would have to pick
    /// which.
    pub fn dead_declarations(&self) -> usize {
        self.endpoint_stats
            .values()
            .filter(|stats| stats.endpoints_matched == 0)
            .count()
            + self
                .sanitizer_stats
                .values()
                .filter(|stats| stats.endpoints_matched == 0)
                .count()
            + self.check.index_time_dead.len()
    }

    /// What the SARIF writer reports, minus the three fields only the process knows: the
    /// caller fills in `command_line`, `arguments` and `start_time_utc`.
    ///
    /// The declared counts mean exactly what they mean after an index -- model ports -- so
    /// `CTADL0001`--`CTADL0003` read the same either way. The matched counts do not: they are
    /// Stage-1 rows, which `CTADL0100`'s model-check message and `CTADL0008` both say.
    pub fn into_diagnostics(self) -> QueryDiagnostics {
        let (sources_declared, sinks_declared) = (
            self.ports_declared(TaintDirection::Forward),
            self.ports_declared(TaintDirection::Backward),
        );
        let (sources_matched, sinks_matched) = (
            self.rows_matched(TaintDirection::Forward),
            self.rows_matched(TaintDirection::Backward),
        );
        QueryDiagnostics {
            generator_stats: self.endpoint_stats,
            sanitizer_stats: self.sanitizer_stats,
            sources_declared,
            sinks_declared,
            sources_matched,
            sinks_matched,
            // Nothing was resolved against an index, so nothing can be reported as missing from
            // one: `CTADL0005` belongs to Stage 2.
            unresolved_functions: Default::default(),
            model_check: Some(self.check),
            target: self.target,
            ..Default::default()
        }
    }
}

/// Store-facing: checks every model file against every import of `project`.
///
/// The project need not have been indexed, or even created: see
/// [`AnalysisProject::ephemeral`], which is how `ctadl query my-import` works on a name that was
/// only ever imported.
pub fn check_models(
    project: &AnalysisProject,
    models: &[PathBuf],
) -> Result<ModelCheckOutcome, Error> {
    // Lazy on purpose: each item loads one import's IR, and the loop drops it before the next
    // one is loaded. A borrowed item would keep every import's IR alive for the whole loop,
    // which on a real APK is gigabytes.
    let programs = project.imports.iter().map(|name| {
        let import = ArtifactImport::load_by_name(name)
            .err_context(|| format!("loading import: '{name}'"))?;
        let scope = ImportScope::new(import.language, &import.name);
        let program_info = ctadl_import::load_import(&import, ctadl_import::SourceInfoMode::Skip)
            .err_context(|| format!("loading import: '{name}'"))?;
        Ok((scope, program_info))
    });
    check_programs(programs, models)
}

/// The core. Needs no store.
///
/// The iterator's items are **owned**, and that is load-bearing: an owned item can be produced
/// lazily and dropped at the end of its loop iteration, which is the streaming posture
/// [`super::index`] keeps. An `Err` item is recorded and the loop continues -- one unreadable
/// import must not cost the report for the others.
pub fn check_programs(
    programs: impl IntoIterator<Item = Result<(ImportScope, ProgramInfo), Error>>,
    models: &[PathBuf],
) -> Result<ModelCheckOutcome, Error> {
    let mut outcome = ModelCheckOutcome::default();
    let mut files: Vec<FileState> = Vec::new();
    // Every file that loaded, matched by one matcher across every import exactly as
    // `cli::index` matches them. `portcullis_owners[i]` is the position in `files` of
    // `portcullis.files[i]`.
    let mut portcullis = models::PortcullisModelSet::default();
    let mut portcullis_owners: Vec<usize> = Vec::new();

    // Inventory: program-independent, so it runs once, before any IR is loaded.
    for path in models {
        let mut state = FileState::new(path.clone());
        let loaded = if models::is_portcullis_path(path) {
            models::portcullis::PortcullisFile::read(path).map(|file| {
                state.take_portcullis_inventory(&file);
                (file, None)
            })
        } else {
            // A JSON file is matched as its migration, but inventoried as the JSON: its `in`
            // clauses are what `CTADL0009` reports, and only the JSON still has them.
            let readable = state.take_inventory();
            match models::portcullis::PortcullisFile::read_json_lenient(path) {
                // Skipped when the inventory could not read the file: the migration fails on
                // the same thing, and saying it twice is noise.
                Err(_) if !readable => {
                    files.push(state);
                    continue;
                }
                loaded => loaded,
            }
        };
        match loaded {
            Ok((file, rejected)) => {
                if let Some(e) = rejected {
                    state.record_error(render_chain(&e));
                }
                portcullis_owners.push(files.len());
                portcullis.files.push(file);
            }
            Err(e) => state.record_error(render_chain(&e)),
        }
        files.push(state);
    }

    // Matching, per import. The gate is `cli::index`'s: some rule reading `callsig`, which a
    // migrated `find: "dispatch"` generator does.
    let wants_dispatch = portcullis.uses_callsig();
    let mut portcullis_matcher =
        models::PortcullisMatcher::new(&portcullis, models::PortcullisPhase::All);
    let mut matches = ProgramModelMatches::default();
    let mut imports_checked = 0usize;
    for item in programs {
        let (scope, program_info) = match item {
            Ok(loaded) => loaded,
            // An import that will not load is not the model file's fault, and it is not the
            // other imports' problem either: record it and check the rest.
            Err(e) => {
                outcome.check.file_errors.push(ModelFileError {
                    file: None,
                    message: render_chain(&e),
                });
                continue;
            }
        };
        // Without the signature keys a dispatch generator would report as matching nothing,
        // which is the opposite of what this command is for.
        let dispatch_keys = wants_dispatch
            .then(|| crate::models::DispatchKeys::from_program(&program_info.program));
        let match_index = ProgramMatchIndex::new_with_dispatch(
            &program_info,
            scope.clone(),
            dispatch_keys.as_ref(),
        );

        // Which generators this import's scope admits, accumulated per import. Computed here
        // and not from the matching pass because a scoped-out generator leaves no stats at all.
        for file in &mut files {
            file.note_applicable(&scope);
        }
        // The built-in default models are deliberately not loaded: `ctadl query` does not load
        // them either, and this is `ctadl query` reporting on the files it was given.
        portcullis_matcher.observe_import(&match_index, &mut matches);

        outcome.check.imports.push((
            scope.import.clone().unwrap_or_else(|| scope.describe()),
            program_info.program.functions.len(),
        ));
        imports_checked += 1;
        // `program_info` and `match_index` drop here -- the same streaming posture
        // `cli::index` keeps, which the owned iterator items exist to preserve.
    }

    // The DSL files, once, over every import. With no import there is nothing to absorb, the
    // same as for a JSON file: a rule that never ran did not match nothing.
    let portcullis_results = portcullis_matcher.finish_each(&mut matches);
    // A tie between two files' modes is the index's error too, and belongs to neither file.
    if let Err(e) = matches.check_mode_conflicts() {
        outcome.check.file_errors.push(ModelFileError {
            file: None,
            message: render_chain(&e),
        });
    }
    // A second query belongs to neither file either: the error names both.
    match portcullis.query_spec() {
        Ok(query) => outcome.target = query.target,
        Err(e) => outcome.check.file_errors.push(ModelFileError {
            file: None,
            message: render_chain(&e),
        }),
    }
    if imports_checked > 0 {
        for (owner, result) in portcullis_owners.into_iter().zip(portcullis_results) {
            let (load, errors) = match result {
                Ok(file) => (
                    models::ModelLoadReport::from_portcullis(models::PortcullisReport {
                        files: vec![file],
                    }),
                    Vec::new(),
                ),
                Err(e) => (models::ModelLoadReport::default(), vec![e]),
            };
            files[owner].absorb(load, errors);
        }
    }

    for file in files {
        file.finish(imports_checked > 0, &mut outcome);
    }
    Ok(outcome)
}

// ---------------------------------------------------------------------------
// Per-file accumulation
// ---------------------------------------------------------------------------

/// One model file, accumulating across imports.
struct FileState {
    path: PathBuf,
    errors: Vec<String>,
    generators: Vec<GeneratorState>,
    /// Generator index -> position in [`Self::generators`]. Not the same thing: a stream error
    /// can truncate the inventory, leaving gaps the matching pass still reports on.
    positions: BTreeMap<usize, usize>,
}

/// What the inventory read about one generator, plus what matching added.
struct GeneratorState {
    index: usize,
    find: Option<String>,
    /// The `in` clause as the file spells it.
    scope_text: Option<String>,
    scope: ProgramScope,
    /// A generator whose `in` is malformed is admitted by nothing, exactly as the matcher
    /// treats it.
    scope_malformed: bool,
    /// Whether any checked import's scope admits it.
    applicable: bool,
    declares_endpoints: bool,
    declares_sanitizer: bool,
    declares_propagation: bool,
    declares_paths: bool,
    /// A `modes` directive.
    declares_modes: bool,
    /// A dispatch model: `find: "dispatch"` in JSON, a `dispatch` head in the DSL.
    declares_dispatch: bool,
    has_bridge: bool,
    matched: Option<MatchedFunctions>,
    endpoint_stats: BTreeMap<TaintDirection, EndpointStats>,
    /// Present when the generator declares a sanitizer.
    sanitizer_stats: Option<EndpointStats>,
    propagation_stats: PropagationStats,
    /// Bridges the generator's rules made, over every import.
    bridge_rows: usize,
}

impl FileState {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            errors: Vec::new(),
            generators: Vec::new(),
            positions: BTreeMap::new(),
        }
    }

    /// Shape errors are a property of the file, and the file is matched once per import, so the
    /// same error arrives once per import. Dedup by rendered text.
    fn record_error(&mut self, text: String) {
        if !self.errors.contains(&text) {
            self.errors.push(text);
        }
    }

    /// Reads what every generator declares, without any program. Returns whether the file was
    /// read to the end.
    fn take_inventory(&mut self) -> bool {
        let path = self.path.clone();
        let outcome = spec::visit_model_file(&path, |n, value| {
            // The errors are dropped: the matching pass parses the same clause and reports
            // them, once, as the model errors they are. What is wanted here is only whether
            // the clause can admit anything at all.
            let mut scope_errors = Vec::new();
            let scope = ProgramScope::parse(value.get("in"), n, &mut scope_errors);
            let state = GeneratorState {
                index: n,
                find: value
                    .get("find")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                scope_text: value.get("in").map(render_scope),
                scope,
                scope_malformed: !scope_errors.is_empty(),
                applicable: false,
                declares_endpoints: has_entries(value, "sources") || has_entries(value, "sinks"),
                declares_sanitizer: false,
                declares_propagation: has_entries(value, "propagation"),
                declares_paths: has_entries(value, "access_paths"),
                declares_modes: has_entries(value, "modes"),
                declares_dispatch: value.get("find").and_then(|v| v.as_str()) == Some("dispatch"),
                has_bridge: value.pointer("/model/bridge").is_some(),
                matched: None,
                endpoint_stats: BTreeMap::new(),
                sanitizer_stats: None,
                propagation_stats: PropagationStats::default(),
                bridge_rows: 0,
            };
            self.positions.insert(n, self.generators.len());
            self.generators.push(state);
            Ok(())
        });
        match outcome {
            Ok(()) => true,
            Err(e) => {
                self.record_error(render_chain(&e));
                false
            }
        }
    }

    /// [`Self::take_inventory`] for a Portcullis file: one entry per rule.
    ///
    /// A rule has no `in` clause — a DSL rule scopes itself with `fun(F, language = …)`, which
    /// is an ordinary attribute and cannot be read off without a program. So every rule is
    /// reported as applicable and `CTADL0009` ("this generator's scope admits no import") never
    /// fires for one. The rule that matched nothing is still reported, through `CTADL0004`,
    /// which is the diagnostic that actually distinguishes the two cases.
    fn take_portcullis_inventory(&mut self, file: &models::portcullis::PortcullisFile) {
        for rule in &file.program.rules {
            use models::portcullis::ast::HeadKind;
            let state = GeneratorState {
                index: rule.index,
                find: Some("rule".to_string()),
                scope_text: None,
                scope: ProgramScope::default(),
                scope_malformed: false,
                applicable: true,
                declares_endpoints: rule
                    .heads
                    .iter()
                    .any(|h| matches!(h.kind, HeadKind::Source { .. } | HeadKind::Sink { .. })),
                declares_sanitizer: rule
                    .heads
                    .iter()
                    .any(|h| matches!(h.kind, HeadKind::Sanitizer { .. })),
                declares_propagation: rule
                    .heads
                    .iter()
                    .any(|h| matches!(h.kind, HeadKind::Propagation { .. })),
                declares_paths: rule
                    .heads
                    .iter()
                    .any(|h| matches!(h.kind, HeadKind::DeclaredPath { .. })),
                declares_modes: rule
                    .heads
                    .iter()
                    .any(|h| matches!(h.kind, HeadKind::Mode(_))),
                declares_dispatch: rule
                    .heads
                    .iter()
                    .any(|h| matches!(h.kind, HeadKind::Dispatch { .. })),
                has_bridge: rule
                    .heads
                    .iter()
                    .any(|h| matches!(h.kind, HeadKind::Bridge { .. })),
                matched: None,
                endpoint_stats: BTreeMap::new(),
                sanitizer_stats: None,
                propagation_stats: PropagationStats::default(),
                bridge_rows: 0,
            };
            self.positions.insert(rule.index, self.generators.len());
            self.generators.push(state);
        }
    }

    /// Records whether this import's scope admits each generator.
    fn note_applicable(&mut self, scope: &ImportScope) {
        for generator in &mut self.generators {
            generator.applicable |= !generator.scope_malformed && generator.scope.admits(scope);
        }
    }

    /// Folds in the load of this file, over every import.
    fn absorb(&mut self, load: models::ModelLoadReport, errors: Vec<Error>) {
        for file in load.portcullis.iter().flat_map(|report| &report.files) {
            for (label, stats) in file.labels.iter().zip(&file.rules) {
                if let Some(generator) = self.generator_mut(*label) {
                    generator.bridge_rows += stats.bridges;
                }
            }
        }
        for error in errors {
            self.record_error(render_chain(&error));
        }
        for ((index, direction), stats) in &load.endpoint_stats {
            if let Some(generator) = self.generator_mut(*index) {
                generator
                    .endpoint_stats
                    .entry(*direction)
                    .or_default()
                    .merge(stats);
            }
        }
        for (index, stats) in &load.sanitizer_stats {
            if let Some(generator) = self.generator_mut(*index) {
                generator
                    .sanitizer_stats
                    .get_or_insert_with(EndpointStats::default)
                    .merge(stats);
            }
        }
        for (index, matched) in &load.matched {
            if let Some(generator) = self.generator_mut(*index) {
                generator
                    .matched
                    .get_or_insert_with(MatchedFunctions::default)
                    .merge(matched, SAMPLE_CAP);
            }
        }
        for (index, stats) in &load.propagation_stats {
            if let Some(generator) = self.generator_mut(*index) {
                generator.propagation_stats.merge(stats);
            }
        }
    }

    fn generator_mut(&mut self, index: usize) -> Option<&mut GeneratorState> {
        let position = *self.positions.get(&index)?;
        self.generators.get_mut(position)
    }

    /// Folds this file's findings into the run's, in the categories the SARIF writer reports.
    fn finish(self, matched_against_a_program: bool, outcome: &mut ModelCheckOutcome) {
        for message in self.errors {
            outcome.check.file_errors.push(ModelFileError {
                file: Some(self.path.clone()),
                message,
            });
        }
        for generator in self.generators {
            // Re-keyed by file (see [`models::ModelLoadReport::endpoint_stats`], built by
            // [`models::portcullis_endpoint_stats`]). A generator no import's scope admits has
            // none: the rules migrated from it ran and matched nothing, which is not the same
            // thing as never being attempted, and `CTADL0009` says which it was.
            let attempted = generator.applicable || !matched_against_a_program;
            for (direction, stats) in generator.endpoint_stats.iter().filter(|_| attempted) {
                outcome
                    .endpoint_stats
                    .entry((self.path.clone(), generator.index, *direction))
                    .or_default()
                    .merge(stats);
            }
            if let Some(stats) = generator.sanitizer_stats.as_ref().filter(|_| attempted) {
                outcome
                    .sanitizer_stats
                    .entry((self.path.clone(), generator.index))
                    .or_default()
                    .merge(stats);
            }
            if !matched_against_a_program {
                continue;
            }
            let declares_a_model = generator.declares_endpoints
                || generator.declares_sanitizer
                || generator.declares_propagation
                || generator.declares_paths
                || generator.declares_modes
                || generator.declares_dispatch
                || generator.has_bridge;
            // Reported only for a generator that declares a model: a scoped-out generator
            // declaring nothing is nothing to act on.
            if !generator.applicable {
                if declares_a_model {
                    outcome.check.scope_excluded.push(ScopeExcluded {
                        file: self.path.clone(),
                        index: generator.index,
                        scope: generator.scope_text.clone(),
                    });
                }
                continue;
            }
            // A propagation that emitted no row is dead exactly as an endpoint that produced no
            // row is; the phase that would have consumed it is `ctadl index`.
            if generator.declares_propagation
                && generator.propagation_stats.rows + generator.propagation_stats.deep_rows == 0
            {
                outcome.check.index_time_dead.push(IndexTimeDead {
                    file: self.path.clone(),
                    index: generator.index,
                    kind: "propagation".to_string(),
                });
            }
            // A bridge that paired nothing, over every import: its two sides may live in two
            // of them, so this is only a verdict about the imports checked. Which side failed
            // is not known here; the rule's dead-rule warning at index time says the same.
            if generator.has_bridge && generator.bridge_rows == 0 {
                outcome.check.bridges.push(BridgeDiagnosis {
                    file: self.path.clone(),
                    index: generator.index,
                    message: "the bridge matched no pair of functions in the checked import(s)"
                        .to_string(),
                });
            }
            // A `modes` directive that matched no function. Reported off the match set rather
            // than an emitted-row count, because the directive emits no rows at all: what it
            // does is take rows *away*.
            if generator.declares_modes && generator.matched.as_ref().map(|m| m.total) == Some(0) {
                outcome.check.index_time_dead.push(IndexTimeDead {
                    file: self.path.clone(),
                    index: generator.index,
                    kind: "mode head".to_string(),
                });
            }
            // What the `where` selected, for the generators that selected something. A zero is
            // not reported here: that is what `CTADL0004` and the bridge verdict are for, and
            // saying it twice in two vocabularies is worse than saying it once.
            let Some(matched) = &generator.matched else {
                continue;
            };
            if !declares_a_model || matched.total == 0 {
                continue;
            }
            outcome.check.matched.push(GeneratorMatch {
                file: self.path.clone(),
                index: generator.index,
                find: generator.find.clone(),
                total: matched.total,
                sample: matched.names.iter().cloned().collect(),
            });
        }
    }
}

/// Whether a `model` key holds at least one entry.
fn has_entries(value: &serde_json::Value, key: &str) -> bool {
    value
        .pointer(&format!("/model/{key}"))
        .and_then(|v| v.as_array())
        .is_some_and(|items| !items.is_empty())
}

/// The whole error chain on one line.
///
/// [`Error::Context`] displays as its context alone, so rendering only the top of the chain
/// prints "opening model JSON file: x.json" and drops the half that says why -- which is the
/// only half a reader can act on.
fn render_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let next = cause.to_string();
        // A delegating `Display` would otherwise repeat itself.
        if !text.ends_with(&next) {
            text.push_str(": ");
            text.push_str(&next);
        }
        source = cause.source();
    }
    text
}

/// How to spell an `in` clause on one line.
///
/// A JSON `in` clause as the attribute tests its migration makes of it: `language = "dex"`,
/// `language in {"dex", "jvm"}`, `import = "app"`. A shape that is not one of those is shown
/// as written; its migration fails and says so.
fn render_scope(value: &serde_json::Value) -> String {
    let quote = |v: &serde_json::Value| match v.as_str() {
        Some(s) => format!("{s:?}"),
        None => v.to_string(),
    };
    let Some(clause) = value.as_object() else {
        return value.to_string();
    };
    let tests: Vec<String> = clause
        .iter()
        .map(|(key, v)| match (key.as_str(), v.as_array()) {
            ("languages", Some(items)) => format!(
                "language in {{{}}}",
                items.iter().map(quote).collect::<Vec<_>>().join(", ")
            ),
            (key, _) => format!("{key} = {}", quote(v)),
        })
        .collect();
    tests.join(", ")
}
