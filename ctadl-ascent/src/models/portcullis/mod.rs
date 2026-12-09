/*! The model-matching DSL: a small Datalog with an execution engine.

A model file is a list of rules. Each derives one or more *output* atoms — `source`, `sink`,
`propagation`, `bridge`, `access_paths`, `dispatch`, and the mode heads such as `skip_analysis` —
from a conjunction of atoms over the *input* relations the analyzer already has: `fun`,
`name_of`, `callsig`, `param`, `local`, `callsite`, `subclass`, `uses_field`. A file may also
hold a `query` statement, which is not a rule: it says which paths `ctadl query` reports
([`ast::Query`]), and a run answers one ([`PortcullisModelSet::query_spec`]).

```text
// java.net.URL.openConnection: the receiver flows to the return value, which is a source
source(F::return), propagation(F::return <- F::arg(0)) :-
  fun(F, name = "openConnection", parent = "Ljava/net/URL;");
```

There is no recursion, so no stratification is needed and the fixpoint is one pass.

# The pieces

| module | job |
| --- | --- |
| [`ast`] | the abstract syntax; program-independent |
| [`parse`] | PEG → AST, and the argument-position checks the grammar cannot make |
| [`check`] | relation shapes, **modes**, and the execution plan |
| [`relations`] | the input relations, materialized over one program |
| [`eval`] | the engine |
| [`emit`] | groundings → [`ProgramModelMatches`] |
| [`migrate`] | the JSON model-generator format, re-expressed in this one |

# Two phases, and the streaming posture

[`PortcullisMatcher`] is built before the import loop, fed one
program at a time, and finished after. Nearly every rule is emitted during the import that
satisfies it. What is retained between imports is only the *bindings* of bridging rules, plus
the head keys already emitted — never a program's tables, never its IR.

Finishing after the loop is what makes a bridging rule expressible at all. Such a rule names two
programs in one body, and no single import satisfies it; the body's connected components are
accumulated separately and joined at the end. See [`eval`].

The phase is fixed when the matcher is built. `index` keeps the propagation / bridge /
`access_paths` / dispatch / mode heads and `query` keeps the source / sink ones, and a rule with no
head for the phase is not evaluated. Each says how many rules contributed nothing to it, rather than
dropping them in silence; a rule contributing at least one head to the running phase is never
counted.
*/

use std::path::{Path as FsPath, PathBuf};

use crate::error::{Error, ErrorContext};
use crate::models::ProgramModelMatches;
use crate::models::match_index::ProgramMatchIndex;
use crate::models::matches::SanitizerMatch;

pub mod allocator;
pub mod ast;
pub mod check;
pub mod emit;
pub mod eval;
pub mod migrate;
pub mod parse;
pub mod relations;

#[cfg(test)]
mod tests;

pub use ast::{Program, Rule, Span};
pub use emit::{Phase, RuleStats};

/// The file extensions a `--models` path uses to select this loader.
///
/// `.ctadl` is the name to write; `.dl` is accepted because it is what a Datalog file is
/// conventionally called and a model author reaching for it should not have to find out the
/// hard way.
pub const PORTCULLIS_EXTENSIONS: &[&str] = &["ctadl", "dl"];

/// Whether `path` names a DSL model file.
pub fn is_portcullis_path(path: &FsPath) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| PORTCULLIS_EXTENSIONS.contains(&e))
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// One thing wrong with a model file.
#[derive(Clone, Debug)]
pub enum PortcullisError {
    /// The text does not parse. Reported alone: there is no resynchronization point, so
    /// everything after it is unknown rather than wrong.
    Syntax { message: String, span: Span },
    /// A rule parsed but does not mean anything: an unknown relation, an unbound variable in a
    /// head, an operator whose variables are not bound yet.
    Rule { message: String, span: Span },
}

impl PortcullisError {
    pub fn span(&self) -> Span {
        match self {
            PortcullisError::Syntax { span, .. } | PortcullisError::Rule { span, .. } => *span,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            PortcullisError::Syntax { message, .. } | PortcullisError::Rule { message, .. } => {
                message
            }
        }
    }
}

/// Everything wrong with one model file, in file order.
#[derive(Clone, Debug, Default)]
pub struct PortcullisErrors {
    errors: Vec<PortcullisError>,
}

impl PortcullisErrors {
    pub fn push(&mut self, e: PortcullisError) {
        self.errors.push(e);
    }

    pub fn len(&self) -> usize {
        self.errors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &PortcullisError> {
        self.errors.iter()
    }

    pub fn extend(&mut self, other: PortcullisErrors) {
        self.errors.extend(other.errors);
    }

    /// [`Self::extend`], dropping an error already held: same message at the same span.
    pub fn extend_unique(&mut self, other: PortcullisErrors) {
        for e in other.errors {
            if !self
                .errors
                .iter()
                .any(|held| held.span() == e.span() && held.message() == e.message())
            {
                self.errors.push(e);
            }
        }
    }

    /// Renders every error against the file it came from, one per line, with a `path:line:col`
    /// prefix an editor can jump to.
    pub fn render(&self, path: &FsPath, source: &str) -> String {
        self.render_with(path, |span| {
            let (line, col) = span.line_col(source);
            format!("{}:{line}:{col}", path.display())
        })
    }

    /// [`Self::render`], with each error's location spelled by `locate`.
    fn render_with(&self, path: &FsPath, locate: impl Fn(Span) -> String) -> String {
        let mut out = String::new();
        if self.errors.len() > 1 {
            out.push_str(&format!(
                "found {} problem(s) in {}\n",
                self.errors.len(),
                path.display()
            ));
        }
        for e in &self.errors {
            out.push_str(&format!("> {}: {}\n", locate(e.span()), e.message()));
        }
        out
    }

    /// The crate error a load returns.
    pub fn into_error(self, path: &FsPath, source: &str) -> Error {
        Error::PortcullisModel(self.render(path, source))
    }
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

/// One parsed, checked model file.
pub struct PortcullisFile {
    pub path: PathBuf,
    /// Retained so a diagnostic can name a line and column after loading.
    pub source: String,
    pub program: Program,
    /// Parallel to `program.rules`.
    pub plans: Vec<check::Plan>,
    /// Set when `path` is a JSON model file and `source` is its migration.
    pub origin: Option<JsonOrigin>,
}

/// What a migrated JSON model file keeps of the JSON, so that its diagnostics name what its
/// author wrote. The rules themselves are synthetic: a line and column in them points at
/// nothing the author can open.
#[derive(Clone, Debug)]
pub struct JsonOrigin {
    /// Parallel to `program.rules`: the generator each rule was migrated from. A generator with
    /// a disjunction in its `where` is several rules, and one that derives nothing is none.
    pub rule_generators: Vec<usize>,
}

impl PortcullisFile {
    /// Parses and checks `text`. `path` is used only in diagnostics.
    pub fn from_text(path: impl Into<PathBuf>, text: impl Into<String>) -> Result<Self, Error> {
        Self::from_parts(path.into(), text.into(), None)
    }

    fn from_parts(
        path: PathBuf,
        source: String,
        origin: Option<JsonOrigin>,
    ) -> Result<Self, Error> {
        let program = match parse::parse_program(&source) {
            Ok(program) => program,
            // A syntax error in a migration has no rule to be attributed to. It is the
            // migrator's bug, so it is reported against the text the migrator wrote.
            Err(e) if origin.is_some() => {
                return Err(Error::PortcullisModel(format!(
                    "{}{}",
                    e.render(&path, &source),
                    migrated_note(&path)
                )));
            }
            Err(e) => return Err(e.into_error(&path, &source)),
        };
        let mut errors = PortcullisErrors::default();
        let mut plans = Vec::with_capacity(program.rules.len());
        for rule in &program.rules {
            match check::plan_rule(rule, &mut errors) {
                Some(plan) => plans.push(plan),
                None => plans.push(check::Plan {
                    components: Vec::new(),
                    var_types: Default::default(),
                    local_probes: Vec::new(),
                    global_probes: Vec::new(),
                }),
            }
        }
        let file = PortcullisFile {
            path,
            source,
            program,
            plans,
            origin,
        };
        if !errors.is_empty() {
            return Err(file.error(errors));
        }
        Ok(file)
    }

    /// Reads a model file: a DSL one as written, a JSON / JSON5 / JSONL one through
    /// [`Self::read_json`]. Any path [`is_portcullis_path`] does not claim is read as JSON.
    pub fn read(path: impl AsRef<FsPath>) -> Result<Self, Error> {
        let path = path.as_ref();
        if !is_portcullis_path(path) {
            return Self::read_json(path);
        }
        let text = std::fs::read_to_string(path)
            .err_context(|| format!("reading Portcullis file: {}", path.display()))?;
        Self::from_text(path.to_path_buf(), text)
    }

    /// Migrates a JSON model file and loads the migration.
    ///
    /// Warns that the format is deprecated, once per file per process, and logs what the
    /// migration left out. A generator that does not translate exactly fails the load with
    /// the migrator's errors, each naming its generator.
    pub fn read_json(path: &FsPath) -> Result<Self, Error> {
        warn_json_deprecated(path);
        let (text, report) = migrate::migrate_file(path, None)
            .err_context(|| format!("migrating model file: {}", path.display()))?;
        Self::from_migration(path, text, report)
    }

    /// Migrates `generators`, a JSON model file's generators in file order, and loads the
    /// migration: [`Self::read_json`] for a caller that already has them. `path` names the file
    /// in diagnostics.
    pub fn from_json_generators(
        path: impl Into<PathBuf>,
        generators: &[serde_json::Value],
    ) -> Result<Self, Error> {
        let path = path.into();
        let (text, report) = migrate::migrate_generators(generators, None, None)
            .err_context(|| format!("migrating model file: {}", path.display()))?;
        Self::from_migration(&path, text, report)
    }

    /// [`Self::read_json`] for a linter: a generator that does not migrate is left out rather
    /// than costing the rest of the file. The second half is the error [`Self::read_json`]
    /// would have failed with, which names every generator left out.
    pub fn read_json_lenient(path: &FsPath) -> Result<(Self, Option<Error>), Error> {
        warn_json_deprecated(path);
        let context = || format!("migrating model file: {}", path.display());
        let mut generators = Vec::new();
        crate::models::spec::visit_model_file(path, |_, value| {
            generators.push(value.clone());
            Ok(())
        })
        .err_context(context)?;
        let mut rejected = None;
        let (text, report) = match migrate::migrate_generators(generators.iter(), None, None) {
            Err(Error::JsonModel(errors)) => {
                // A generator with no `model` derives nothing, so standing one in for each that
                // failed keeps every other generator at its own index.
                for e in errors.iter() {
                    generators[e.index()] = serde_json::json!({ "find": "methods" });
                }
                rejected = Some(
                    Err::<(), _>(Error::JsonModel(errors))
                        .err_context(context)
                        .unwrap_err(),
                );
                migrate::migrate_generators(generators.iter(), None, None).err_context(context)?
            }
            migrated => migrated.err_context(context)?,
        };
        Ok((Self::from_migration(path, text, report)?, rejected))
    }

    fn from_migration(
        path: &FsPath,
        text: String,
        report: migrate::MigrationReport,
    ) -> Result<Self, Error> {
        for warning in &report.warnings {
            log::warn!("{}: {warning}", path.display());
        }
        let origin = JsonOrigin {
            rule_generators: report.rule_generators,
        };
        Self::from_parts(path.to_path_buf(), text, Some(origin))
    }

    /// The index diagnostics name rule `rule` by: its position in a DSL file, its generator's
    /// in a migrated JSON one. The two play the same part, so every surface that reports one —
    /// provenance, `CTADL0004`, the dead-rule warning — reads the same whichever was given.
    pub fn label(&self, rule: usize) -> usize {
        label(self.origin.as_ref(), rule)
    }

    /// `path:index`, the provenance every diagnostic carries, with the index of
    /// [`Self::label`]. For a JSON file it is `file:generator-index`.
    pub fn provenance(&self, rule: usize) -> String {
        format!("{}:{}", self.path.display(), self.label(rule))
    }

    /// `name:index`: [`Self::provenance`] with the file's name in place of its path, so it is
    /// the same however the path was spelled.
    pub fn rule_name(&self, rule: usize) -> String {
        let name = self.path.file_name().unwrap_or(self.path.as_os_str());
        format!("{}:{}", name.to_string_lossy(), self.label(rule))
    }

    /// `path:line:col` of `span` in this file.
    pub fn location(&self, span: Span) -> String {
        let (line, col) = span.line_col(&self.source);
        format!("{}:{line}:{col}", self.path.display())
    }

    /// `errors`, rendered against this file. A migrated file's errors name the generator their
    /// rule came from, rather than a line of text its author has never seen.
    pub fn error(&self, errors: PortcullisErrors) -> Error {
        let Some(origin) = &self.origin else {
            return errors.into_error(&self.path, &self.source);
        };
        let rendered = errors.render_with(&self.path, |span| {
            let rule = self
                .program
                .rules
                .iter()
                .position(|r| r.span.start <= span.start && span.start <= r.span.end);
            match rule {
                Some(rule) => format!(
                    "{}: generator {}",
                    self.path.display(),
                    label(Some(origin), rule)
                ),
                None => {
                    let (line, col) = span.line_col(&self.source);
                    format!("{} (migrated, {line}:{col})", self.path.display())
                }
            }
        });
        Error::PortcullisModel(format!("{rendered}{}", migrated_note(&self.path)))
    }
}

/// The query a run answers, resolved from the model files: what the engine reads of a
/// [`ast::Query`].
#[derive(Clone, Debug)]
pub struct QuerySpec {
    pub name: Option<String>,
    /// [`ast::Query::canonical_text`].
    pub text: String,
    pub source: ast::Side,
    pub sink: ast::Side,
    pub target: ast::Target,
}

impl QuerySpec {
    /// The query a run answers when no model file holds one: `source -> sink`, one path.
    pub fn default_query() -> Self {
        const DEFAULT: &str = "query(source -> sink);";
        let program = parse::parse_program(DEFAULT).expect("the default query parses");
        Self::from_query(&program.queries[0])
    }

    pub fn from_query(query: &ast::Query) -> Self {
        Self {
            name: query.name.clone(),
            text: query.canonical_text(),
            source: query.source.clone(),
            sink: query.sink.clone(),
            target: query.target,
        }
    }
}

impl Default for QuerySpec {
    fn default() -> Self {
        Self::default_query()
    }
}

fn label(origin: Option<&JsonOrigin>, rule: usize) -> usize {
    origin
        .and_then(|o| o.rule_generators.get(rule).copied())
        .unwrap_or(rule)
}

/// What follows a migrated file's errors: where to read the rules they are about.
fn migrated_note(path: &FsPath) -> String {
    format!(
        "  (in the DSL translation of {0}; `ctadl migrate-models {0} -o -` prints it)\n",
        path.display()
    )
}

/// The warning a JSON model file draws.
pub fn json_deprecation_warning(path: &FsPath) -> String {
    format!(
        "{0}: JSON model files are deprecated and will be removed in a future release; convert \
         with 'ctadl migrate-models {0}'",
        path.display()
    )
}

/// Logs [`json_deprecation_warning`] for `path` unless this process already has, and returns
/// whether it did.
///
/// Once per process rather than once per load: `ctadl report` loads each file once per import,
/// and saying the same thing about the same file again tells the reader nothing.
pub fn warn_json_deprecated(path: &FsPath) -> bool {
    static WARNED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    let mut warned = WARNED.lock().unwrap_or_else(|e| e.into_inner());
    if warned.iter().any(|p| p == path) {
        return false;
    }
    warned.push(path.to_path_buf());
    log::warn!("{}", json_deprecation_warning(path));
    true
}

/// Every model file a run was given, parsed once before the import loop.
#[derive(Default)]
pub struct PortcullisModelSet {
    pub files: Vec<PortcullisFile>,
}

impl PortcullisModelSet {
    /// Parses and checks every file in `paths`, migrating the JSON ones; see
    /// [`PortcullisFile::read`].
    pub fn scan(paths: &[PathBuf]) -> Result<Self, Error> {
        let mut files = Vec::new();
        for path in paths {
            files.push(PortcullisFile::read(path)?);
        }
        if !files.is_empty() {
            log::debug!(
                "loaded {} Portcullis file(s), {} rule(s)",
                files.len(),
                files.iter().map(|f| f.program.rules.len()).sum::<usize>()
            );
        }
        Ok(Self { files })
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Whether any rule in the set reads `callsig`.
    ///
    /// The signature keys `callsig` ranges over cost a pass over every statement to collect, so
    /// `cli::index` collects them for an import only when this holds of the `--models` files or
    /// of the loaded defaults.
    pub fn uses_callsig(&self) -> bool {
        self.files.iter().any(|f| f.program.uses_callsig())
    }

    /// Whether any rule in the set has a `sanitizer` head.
    pub fn declares_sanitizer(&self) -> bool {
        self.files.iter().any(|f| {
            f.program.rules.iter().any(|r| {
                r.heads
                    .iter()
                    .any(|h| matches!(h.kind, ast::HeadKind::Sanitizer { .. }))
            })
        })
    }

    /// The files with a rule that has a `source` or `sink` head, whether or not it matches.
    /// What the endpoint digest an index records is taken over, so a property of the files
    /// alone: `ctadl index` and `ctadl query` must agree on it without matching anything.
    pub fn endpoint_files(&self) -> impl Iterator<Item = &PathBuf> {
        self.files
            .iter()
            .filter(|f| {
                f.program.rules.iter().any(|r| {
                    r.heads.iter().any(|h| {
                        matches!(
                            h.kind,
                            ast::HeadKind::Source { .. } | ast::HeadKind::Sink { .. }
                        )
                    })
                })
            })
            .map(|f| &f.path)
    }

    /// Every `query` statement of the set, with its file: files in order, then statements.
    pub fn queries(&self) -> impl Iterator<Item = (&PortcullisFile, &ast::Query)> {
        self.files
            .iter()
            .flat_map(|f| f.program.queries.iter().map(move |q| (f, q)))
    }

    /// The query the run answers: [`QuerySpec::default_query`] when no file holds one, the one
    /// query when one does. A run answers one query, so a second is an error naming each, even
    /// one that says the same as the first.
    pub fn query_spec(&self) -> Result<QuerySpec, Error> {
        let mut queries = self.queries();
        let Some((file, first)) = queries.next() else {
            return Ok(QuerySpec::default_query());
        };
        let first_at = file.location(first.span);
        let mut rendered = String::new();
        for (other_file, other) in queries {
            rendered.push_str(&format!(
                "> {}: a second 'query' statement; a run answers one query, and {first_at} \
                 holds one already\n",
                other_file.location(other.span)
            ));
        }
        if rendered.is_empty() {
            Ok(QuerySpec::from_query(first))
        } else {
            Err(Error::PortcullisModel(rendered))
        }
    }

    /// The input relations some rule in the set reads, so an import builds only those.
    pub fn needs(&self) -> relations::Needs {
        Self::needs_of(&self.files)
    }

    fn needs_of(files: &[PortcullisFile]) -> relations::Needs {
        let mut needs = relations::Needs::default();
        for file in files {
            needs.union(relations::Needs::of_program(&file.program));
        }
        needs
    }
}

// ---------------------------------------------------------------------------
// Matching
// ---------------------------------------------------------------------------

/// Matches a model set across the import loop, for one phase.
///
/// One per run, not one per import: see the module docs for why a bridging rule's join cannot
/// happen while a single program is in hand. The lifecycle is [`Self::new`] before the loop,
/// [`Self::observe_import`] (or [`Self::observe_facts`]) once per import, [`Self::finish`]
/// after.
///
/// What it holds between imports is no more than that join needs:
///
/// - a rule the phase keeps no head of is never evaluated;
/// - a rule whose body is one component is emitted into `out` *during* the import that
///   satisfied it and its solutions dropped, since its solution set is the union over imports
///   anyway. Only the head keys it emitted are kept, to drop a row a later import would repeat;
/// - only a bridging rule — two or more components — keeps its solutions until `finish`.
pub struct PortcullisMatcher<'a> {
    files: &'a [PortcullisFile],
    phase: Phase,
    /// `[file][rule]`. `None` for a rule the phase skips.
    rules: Vec<Vec<Option<RuleState>>>,
    /// Per file, what emission reported so far. Held to `finish`, which is where a load reports
    /// them, and deduplicated, since a per-import rule says the same thing about every import.
    errors: Vec<PortcullisErrors>,
    /// Per file, the rows each label emitted so far.
    emitted: Vec<emit::Emitted>,
}

/// One rule the phase keeps.
struct RuleState {
    /// For a per-import rule, this import's solutions, cleared after each; for a bridging rule,
    /// the union so far.
    solutions: eval::RuleSolutions,
    emitter: emit::RuleEmitter,
    per_import: bool,
}

impl<'a> PortcullisMatcher<'a> {
    pub fn new(set: &'a PortcullisModelSet, phase: Phase) -> Self {
        let rules = set
            .files
            .iter()
            .map(|file| {
                file.program
                    .rules
                    .iter()
                    .zip(&file.plans)
                    .map(|(rule, plan)| {
                        let per_import = plan.components.len() <= 1;
                        let emitter = emit::RuleEmitter::new(rule, plan, phase, per_import);
                        emitter.is_live().then(|| RuleState {
                            solutions: eval::RuleSolutions::for_plan(plan),
                            emitter,
                            per_import,
                        })
                    })
                    .collect()
            })
            .collect();
        Self {
            files: &set.files,
            phase,
            rules,
            errors: vec![PortcullisErrors::default(); set.files.len()],
            emitted: set.files.iter().map(|_| emit::Emitted::default()).collect(),
        }
    }

    /// Whether no rule is live for the phase, so an import need not build relations for it.
    pub fn is_empty(&self) -> bool {
        self.rules.iter().flatten().all(Option::is_none)
    }

    /// The relations the set's rules read; see [`PortcullisModelSet::needs`].
    pub fn needs(&self) -> relations::Needs {
        PortcullisModelSet::needs_of(self.files)
    }

    /// Builds this import's relations and observes them. A caller running several matchers
    /// over one import builds the relations once instead, with the union of their
    /// [`Self::needs`], and calls [`Self::observe_facts`] on each.
    pub fn observe_import(&mut self, index: &ProgramMatchIndex<'_>, out: &mut ProgramModelMatches) {
        if self.is_empty() {
            return;
        }
        let facts = program_facts(index, &self.needs());
        self.observe_facts(&facts, out);
    }

    /// Evaluates every live rule against one program. A per-import rule's heads go into `out`
    /// now; a bridging rule's solutions are folded in for [`Self::finish`].
    ///
    /// Emitting into the caller's accumulator rather than a buffer of its own is what keeps
    /// the posture streaming: a buffer would hold every row until the end, which is what this
    /// exists not to do. `out` must be the same accumulator on every call and at `finish`.
    pub fn observe_facts(
        &mut self,
        facts: &relations::ProgramFacts,
        out: &mut ProgramModelMatches,
    ) {
        for (fi, file) in self.files.iter().enumerate() {
            let mut errors = PortcullisErrors::default();
            for (ri, rule) in file.program.rules.iter().enumerate() {
                let Some(state) = &mut self.rules[fi][ri] else {
                    continue;
                };
                eval::evaluate_rule(rule, &file.plans[ri], facts, &mut state.solutions);
                if state.per_import {
                    state.emitter.emit(
                        rule,
                        &state.solutions,
                        &file.provenance(ri),
                        &file.rule_name(ri),
                        file.label(ri),
                        out,
                        &mut self.emitted[fi],
                        &mut errors,
                    );
                    state.solutions.clear();
                }
            }
            self.errors[fi].extend_unique(errors);
        }
    }

    /// Instantiates the bridging rules' heads into `out`, and reports on every rule. Fails on
    /// the first file emission found a problem in.
    pub fn finish(self, out: &mut ProgramModelMatches) -> Result<PortcullisReport, Error> {
        let mut report = PortcullisReport::default();
        for file in self.finish_each(out) {
            report.files.push(file?);
        }
        Ok(report)
    }

    /// [`Self::finish`], reporting each file separately, for a caller that attributes a
    /// problem to the file it is in rather than failing the run.
    pub fn finish_each(
        self,
        out: &mut ProgramModelMatches,
    ) -> Vec<Result<PortcullisFileReport, Error>> {
        let Self {
            files,
            phase,
            rules,
            errors,
            emitted: rows,
        } = self;
        // One sanitizer per port, over every file as within one.
        let mut sanitizers: hashbrown::HashSet<_> = out.sanitizers.iter().copied().collect();
        files
            .iter()
            .zip(rules)
            .zip(errors)
            .zip(rows)
            .map(|(((file, rules), mut errors), mut rows)| {
                let mut file_report = PortcullisFileReport {
                    path: file.path.clone(),
                    phase,
                    rules: Vec::with_capacity(rules.len()),
                    labels: (0..rules.len()).map(|ri| file.label(ri)).collect(),
                    skipped_rules: 0,
                    queries: file.program.queries.len(),
                    sanitizers: Vec::new(),
                };
                let mut emitted = PortcullisErrors::default();
                for (ri, state) in rules.into_iter().enumerate() {
                    let Some(mut state) = state else {
                        file_report.rules.push(RuleStats::default());
                        continue;
                    };
                    if !state.per_import {
                        state.emitter.emit(
                            &file.program.rules[ri],
                            &state.solutions,
                            &file.provenance(ri),
                            &file.rule_name(ri),
                            file.label(ri),
                            out,
                            &mut rows,
                            &mut emitted,
                        );
                    }
                    let mut stats = state.emitter.finish();
                    let plan = &file.plans[ri];
                    for (p, functions) in state.solutions.missed_locals() {
                        let name = plan.local_probes[p].clone();
                        if plan.global_probes[p] {
                            stats.missed_globals.push(name);
                        } else {
                            stats.missed_locals.push((name, functions));
                        }
                    }
                    file_report.rules.push(stats);
                }
                for sanitizer in rows.sanitizer_order {
                    if sanitizers.insert(sanitizer) {
                        out.sanitizers.push(sanitizer);
                    }
                }
                file_report.sanitizers = rows.sanitizers.into_iter().collect();
                errors.extend_unique(emitted);
                if !errors.is_empty() {
                    return Err(file.error(errors));
                }
                file_report.skipped_rules = file_report
                    .by_label()
                    .filter(|(_, rules)| rules.iter().all(|r| r.live_heads == 0))
                    .count();
                Ok(file_report)
            })
            .collect()
    }
}

/// Materializes the relations `needs` names for the program `index` was built from.
pub fn program_facts(
    index: &ProgramMatchIndex<'_>,
    needs: &relations::Needs,
) -> relations::ProgramFacts {
    let facts = relations::ProgramFacts::build(index, needs);
    log::trace!(
        "DSL relations for {}: {} function(s), {} call site(s), {} field use(s)",
        index.scope.describe(),
        facts.funs.len(),
        facts.callsites.len(),
        facts.uses_field.len()
    );
    facts
}

/// Loads one model file against one program, in one shot; a JSON one is migrated first, see
/// [`PortcullisFile::read`].
///
/// For a caller with a single program in hand. A run with several imports uses
/// [`PortcullisMatcher`] directly so a rule spanning two of them can still fire.
pub fn try_load_portcullis_models(
    index: &ProgramMatchIndex<'_>,
    path: impl AsRef<FsPath>,
    phase: Phase,
    out: &mut ProgramModelMatches,
) -> Result<PortcullisReport, Error> {
    let file = PortcullisFile::read(path)?;
    let set = PortcullisModelSet { files: vec![file] };
    let mut matcher = PortcullisMatcher::new(&set, phase);
    matcher.observe_import(index, out);
    matcher.finish(out)
}

// ---------------------------------------------------------------------------
// Reporting
// ---------------------------------------------------------------------------

/// What a whole load did, per file.
#[derive(Clone, Debug, Default)]
pub struct PortcullisReport {
    pub files: Vec<PortcullisFileReport>,
}

impl PortcullisReport {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Rules that contributed no head to the running phase, across every file.
    pub fn skipped_rules(&self) -> usize {
        self.files.iter().map(|f| f.skipped_rules).sum()
    }

    /// Rules that contributed a head to the phase but matched nothing. These are what a model
    /// author is usually looking for: a rule that is live for this phase and silently inert.
    ///
    /// A rule the phase skipped entirely is *not* here. It is reported by
    /// [`Self::phase_warning`], and saying it "matched nothing" as well would name the wrong
    /// problem: it was never run.
    pub fn dead_rules(&self) -> Vec<String> {
        let mut out = Vec::new();
        for file in &self.files {
            for (label, rules) in file.by_label() {
                let mut live = rules.iter().filter(|r| r.live_heads > 0).peekable();
                if live.peek().is_some() && live.all(|r| r.total_rows() == 0) {
                    out.push(format!("{}:{label}", file.path.display()));
                }
            }
        }
        out
    }

    /// `query` statements across every file.
    pub fn queries(&self) -> usize {
        self.files.iter().map(|f| f.queries).sum()
    }

    /// The one-line summary each phase logs. `None` when there is nothing to say.
    ///
    /// The index phase ignores `query` statements as it ignores a rule with only
    /// source/sink/sanitizer heads, and counts them beside those.
    pub fn phase_warning(&self) -> Option<String> {
        let phase = self.files.first().map(|f| f.phase)?;
        let skipped = self.skipped_rules();
        let queries = match phase {
            Phase::Index => self.queries(),
            Phase::Query | Phase::All => 0,
        };
        if skipped == 0 && queries == 0 {
            return None;
        }
        let (running, other) = match phase {
            Phase::Index => ("index", "source/sink/sanitizer"),
            Phase::Query => ("query", "propagation/bridge/access_paths/dispatch/mode"),
            Phase::All => return None,
        };
        let mut ignored = Vec::new();
        if skipped > 0 {
            ignored.push(format!(
                "{skipped} model rule(s) that declare only {other} heads"
            ));
        }
        if queries > 0 {
            ignored.push(format!("{queries} 'query' statement(s)"));
        }
        Some(format!(
            "ctadl {running} is ignoring {}; they take effect in the other phase",
            ignored.join(" and ")
        ))
    }

    /// Total rows emitted, by kind.
    pub fn totals(&self) -> RuleStats {
        let mut total = RuleStats::default();
        for file in &self.files {
            for stats in &file.rules {
                total.merge(stats);
            }
        }
        total
    }
}

/// One file's contribution.
#[derive(Clone, Debug)]
pub struct PortcullisFileReport {
    pub path: PathBuf,
    pub phase: Phase,
    /// Parallel to the file's rules.
    pub rules: Vec<RuleStats>,
    /// Parallel to `rules`: what diagnostics call each, [`PortcullisFile::label`].
    pub labels: Vec<usize>,
    /// Rules whose heads all belong to the other phase. Counted by label, so a JSON generator
    /// migrated to several rules counts once.
    pub skipped_rules: usize,
    /// The file's `query` statements, which only `ctadl query` reads.
    pub queries: usize,
    /// Each sanitizer the file emitted, once per label that emitted it, in no particular order.
    /// The run keeps one sanitizer per port over every rule and file; this names the rules
    /// behind one.
    pub sanitizers: Vec<(usize, SanitizerMatch)>,
}

impl PortcullisFileReport {
    /// The rules' stats grouped by label, in label order.
    pub fn by_label(&self) -> impl Iterator<Item = (usize, Vec<&RuleStats>)> + '_ {
        let mut groups: std::collections::BTreeMap<usize, Vec<&RuleStats>> = Default::default();
        for (label, stats) in self.labels.iter().zip(&self.rules) {
            groups.entry(*label).or_default().push(stats);
        }
        groups.into_iter()
    }
}
