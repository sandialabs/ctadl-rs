//! What the tests in this binary share.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ctadl_ascent::codegen::{CallPolicy, CallResolutionStrategy, codegen_program};
use ctadl_ascent::facts::{Function, FunctionId, IdMap, InsnId, Path as FactPath, Root};
use ctadl_ascent::index_engine::source_info::IndexSourceInfo;
use ctadl_ascent::index_engine::{
    Engine, IndexConfig, IndexFacts, IndexResult, taint_index_with_config, unpack_site,
};
use ctadl_ascent::project::init_store_path;
use ctadl_ir::ProgramInfo;
use ctadl_ir::semantics::{Config, Observer, Ports, Seed, evaluate_programs};
use tempfile::TempDir;

/// The store every test in this binary uses, set up on first call.
///
/// `init_store_path` sets a process-global root and fails if called twice, so all the tests in
/// the binary share one store. They keep out of each other's way by giving their imports and
/// projects distinct names. The directory is never deleted: a static is not dropped at exit.
pub fn store_dir() -> &'static Path {
    static DIR: OnceLock<TempDir> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().expect("temp store");
        init_store_path(Some(dir.path())).expect("init store");
        dir
    })
    .path()
}

/// The checked-in fixture `tests/<dir>/<name>`.
pub fn fixture(dir: &str, name: &str) -> PathBuf {
    [env!("CARGO_MANIFEST_DIR"), "tests", dir, name]
        .iter()
        .collect()
}

/// The C fixture `tests/c/<name>`.
pub fn c_fixture(name: &str) -> PathBuf {
    fixture("c", name)
}

/// The Flowy fixture `tests/tnt/<name>`.
pub fn tnt_fixture(name: &str) -> PathBuf {
    fixture("tnt", name)
}

/// The project `<name>_proj` of `src`, imported in `language` as `name` and indexed with
/// `models` as `ctadl index` does with no flags, in the store. `name` must be one no other test
/// in this binary uses.
pub fn indexed_project(
    name: &str,
    language: ctadl_ascent::project::ArtifactLanguage,
    src: &Path,
    models: &[PathBuf],
) -> ctadl_ascent::project::AnalysisProject {
    use ctadl_ascent::cli;
    use ctadl_ascent::project::{AnalysisProject, ArtifactImport, SubImports};
    store_dir();
    let import = ArtifactImport::try_create(name, language, src).unwrap();
    cli::import(&import, cli::ImportOptions::default()).unwrap();
    let project =
        AnalysisProject::try_create(&format!("{name}_proj"), &[name], SubImports::All).unwrap();
    cli::index(&project, &[], models, false, cli::IndexOptions::default()).unwrap();
    project
}

/// [`query`] of `project` with `models` and a [`query_file`] holding `form`, written beside
/// `sarif`, into `sarif`: the run's status and the SARIF it wrote.
pub fn query_form(
    project: &ctadl_ascent::project::AnalysisProject,
    models: &[PathBuf],
    form: &str,
    sarif: &Path,
) -> (ctadl_ascent::cli::QueryStatus, serde_json::Value) {
    let mut models = models.to_vec();
    models.push(query_file(sarif.parent().unwrap(), form));
    let status = query(project, &models, sarif, None).unwrap();
    let doc = serde_json::from_slice(&std::fs::read(sarif).unwrap()).unwrap();
    (status, doc)
}

/// A copy of the index directory `src`, its files only, as `index` in a temporary directory.
pub fn copy_index(src: &Path) -> (TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let copy = tmp.path().join("index");
    std::fs::create_dir(&copy).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            std::fs::copy(entry.path(), copy.join(entry.file_name())).unwrap();
        }
    }
    (tmp, copy)
}

/// Every `warn`-level log message any test in this binary has emitted since the first call,
/// in order.
///
/// The logger is process-global and the tests run in parallel, so a test reads only the
/// messages that name something of its own — a file path, an import name.
pub fn warnings() -> Vec<String> {
    log_capture()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// The capture [`warnings`] reads, installed on first call. Nothing else in this binary
/// installs a logger, so this one always wins.
fn log_capture() -> &'static std::sync::Mutex<Vec<String>> {
    static CAPTURE: Capture = Capture(std::sync::Mutex::new(Vec::new()));
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        log::set_logger(&CAPTURE).expect("no other logger in this test binary");
        log::set_max_level(log::LevelFilter::Warn);
    });
    &CAPTURE.0
}

struct Capture(std::sync::Mutex<Vec<String>>);

impl log::Log for Capture {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Warn
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let mut held = self.0.lock().unwrap_or_else(|e| e.into_inner());
            held.push(record.args().to_string());
        }
    }

    fn flush(&self) {}
}

/// Installs the capture [`warnings`] reads, so what follows is recorded.
pub fn capture_warnings() {
    log_capture();
}

/// Loads `generators`, the generators of one JSON model file, against `index`, appending what
/// they matched to `out`: migrated to the DSL and run on its engine, which is how every JSON
/// model file is loaded.
pub fn load_json(
    index: &ctadl_ascent::models::ProgramMatchIndex<'_>,
    generators: impl IntoIterator<Item = serde_json::Value>,
    out: &mut ctadl_ascent::models::ProgramModelMatches,
) -> Result<ctadl_ascent::models::ModelLoadReport, ctadl_ascent::error::Error> {
    use ctadl_ascent::models::{
        ModelLoadReport, PortcullisFile, PortcullisMatcher, PortcullisModelSet, PortcullisPhase,
    };
    let generators: Vec<serde_json::Value> = generators.into_iter().collect();
    let file = PortcullisFile::from_json_generators("<models>", &generators)?;
    let set = PortcullisModelSet { files: vec![file] };
    let mut matcher = PortcullisMatcher::new(&set, PortcullisPhase::All);
    matcher.observe_import(index, out);
    matcher.finish(out).map(ModelLoadReport::from_portcullis)
}

/// `e` without the context it was wrapped in on the way out: the error the context is about,
/// such as the [`Error::JsonModel`](ctadl_ascent::error::Error::JsonModel) the migrator rejected
/// a model file with.
pub fn without_context(e: ctadl_ascent::error::Error) -> ctadl_ascent::error::Error {
    use ctadl_ascent::error::Error;
    match e {
        Error::Context { context, source } => match source.downcast::<Error>() {
            Ok(inner) => without_context(*inner),
            Err(source) => Error::Context { context, source },
        },
        e => e,
    }
}

/// [`cli::query`](ctadl_ascent::cli::query), then, when it wrote `output`, the check of every
/// step of every code flow in it ([`step_properties_problem`]) and of the labels of every path
/// result ([`label_properties_problem`]). Every test in this binary queries through this, so a
/// step or a result that says the wrong thing fails the test that wrote it.
pub fn query(
    project: &ctadl_ascent::project::AnalysisProject,
    models: &[PathBuf],
    output: &Path,
    dump_taint_graph: Option<&Path>,
) -> Result<ctadl_ascent::cli::QueryStatus, ctadl_ascent::error::Error> {
    let status = ctadl_ascent::cli::query(project, models, output, dump_taint_graph, false);
    if output.is_file() {
        let text = std::fs::read_to_string(output).expect("reading the SARIF query wrote");
        let doc: serde_json::Value =
            serde_json::from_str(&text).expect("parsing the SARIF query wrote");
        if let Some(problem) =
            step_properties_problem(&doc).or_else(|| label_properties_problem(&doc))
        {
            panic!("{}: {problem}", output.display());
        }
    }
    status
}

/// A model file in `dir` holding only the statement `query(<form>);`, for a test whose
/// assertions need a query of its own: the caller adds it to the model files it passes to
/// [`query`]. The file is named after `form`, so tests that share `dir` and a form share the
/// file; it is written whole by a rename, so one test never reads another's half-written copy.
pub fn query_file(dir: &Path, form: &str) -> PathBuf {
    let mut stem = String::from("query-");
    for c in form.chars() {
        if c.is_ascii_alphanumeric() {
            stem.push(c);
        } else if !stem.ends_with('-') {
            stem.push('-');
        }
    }
    let path = dir.join(format!("{}.ctadl", stem.trim_end_matches('-')));
    let tmp = tempfile::NamedTempFile::new_in(dir).expect("a temporary query file");
    std::fs::write(tmp.path(), format!("query({form});\n")).expect("writing the query file");
    tmp.persist(&path).expect("naming the query file");
    path
}

/// What is wrong with the first code-flow step of `sarif` that does not say what it should,
/// or `None` when every step does. A step has a string `taintVertex`, and its message is
/// `<word> <taintVertex> in <function>`. A source or sink step, told by its message's first
/// word, has neither `callee` nor `summarized`; every other step has exactly one: `callee`, a
/// string, or `summarized`, `true`.
///
/// `xtask`'s regression suite has the same check (`check_result_properties`), for the flows it
/// queries.
pub fn step_properties_problem(sarif: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    let items = |v: &Value, key: &str| -> Vec<Value> {
        v.get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    for (r, run) in items(sarif, "runs").iter().enumerate() {
        for (n, result) in items(run, "results").iter().enumerate() {
            let rule = result.get("ruleId").and_then(Value::as_str).unwrap_or("");
            for (c, flow) in items(result, "codeFlows").iter().enumerate() {
                for (t, thread) in items(flow, "threadFlows").iter().enumerate() {
                    for (s, step) in items(thread, "locations").iter().enumerate() {
                        let message = step
                            .pointer("/location/message/text")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if let Some(problem) = step_problem(step, message) {
                            return Some(format!(
                                "run {r}, result {n} ({rule}), code flow {c}, thread flow {t}, \
                                 step {s} ({message:?}): {problem}"
                            ));
                        }
                    }
                }
            }
        }
    }
    None
}

/// What is wrong with the first `C0001` path result (`kind: "fail"`), `C0007` absorbing result
/// (`kind: "review"`) or `C0003`/`C0004` source or sink result of `sarif` that is not as it should
/// be, or `None` when every one is. A path result has `taintLabels`, its source labels, and
/// `sinkLabels`, its sink labels; an absorbing result has `taintLabels` and no `sinkLabels`; and a
/// source or sink result has `taintLabels`, its endpoint's labels: each an array of strings,
/// sorted and distinct, empty when there is no label. A path result's `taintVertices`, when
/// present, is an array of strings, sorted and distinct. A path result with no `codeFlows` has a
/// logical location, and a run's `CTADL0103.path-without-code-flow` notification counts exactly
/// those results in `pathsWithoutCodeFlow`, and is absent when there are none. An absorbing
/// result has a location, `flowPathLength`, a positive integer, and no `codeFlows` or
/// `taintVertices`. The ends of path and absorbing results, the `saturating` of source results
/// and the recorded query's form are as [`ends_problem`] says.
///
/// `xtask`'s regression suite has the same check of labels and ends
/// (`check_result_properties`), for the flows it queries.
pub fn label_properties_problem(sarif: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    let items = |v: &Value, key: &str| -> Vec<Value> {
        v.get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    for (r, run) in items(sarif, "runs").iter().enumerate() {
        let mut without_code_flow = 0u64;
        for (n, result) in items(run, "results").iter().enumerate() {
            let rule = result.get("ruleId").and_then(Value::as_str).unwrap_or("");
            // A path result is `C0001`'s `fail` and an absorbing result `C0007`'s `review`; a
            // rule's `open` or `notApplicable` result reports that none was found, and carries no
            // labels.
            let kind = result.get("kind").and_then(Value::as_str);
            let is_absorbing = rule.starts_with("C0007") && kind == Some("review");
            let is_path = is_absorbing || (rule.starts_with("C0001") && kind == Some("fail"));
            let keys: &[&str] = if is_absorbing {
                &["taintLabels"]
            } else if is_path {
                &["taintLabels", "sinkLabels"]
            } else if rule.starts_with("C0003") || rule.starts_with("C0004") {
                &["taintLabels"]
            } else {
                continue;
            };
            for key in keys {
                if let Some(problem) = labels_problem(result.pointer(&format!("/properties/{key}")))
                {
                    return Some(format!("run {r}, result {n} ({rule}): {key} {problem}"));
                }
            }
            if !is_path {
                continue;
            }
            if is_absorbing {
                let at = |problem: &str| Some(format!("run {r}, result {n} ({rule}): {problem}"));
                for key in ["sinkLabels", "taintVertices"] {
                    if result.pointer(&format!("/properties/{key}")).is_some() {
                        return at(&format!("has {key}"));
                    }
                }
                if result.get("codeFlows").is_some() {
                    return at("has codeFlows");
                }
                let length = result.pointer("/properties/flowPathLength");
                if length.and_then(Value::as_u64).is_none_or(|l| l == 0) {
                    return at(&format!(
                        "flowPathLength {length:?} is not a positive integer"
                    ));
                }
                if result.pointer("/locations/0").is_none() {
                    return at("has no location");
                }
                continue;
            }
            if let Some(vertices) = result.pointer("/properties/taintVertices")
                && let Some(problem) = labels_problem(Some(vertices))
            {
                return Some(format!(
                    "run {r}, result {n} ({rule}): taintVertices {problem}"
                ));
            }
            if result.get("codeFlows").is_none() {
                without_code_flow += 1;
                let logical = result
                    .pointer("/locations/0/logicalLocations")
                    .and_then(Value::as_array)
                    .is_some_and(|l| !l.is_empty());
                if !logical {
                    return Some(format!(
                        "run {r}, result {n} ({rule}): no code flow and no logical location"
                    ));
                }
            }
        }
        let counted: Vec<Option<u64>> = items(run, "invocations")
            .iter()
            .flat_map(|inv| items(inv, "toolExecutionNotifications"))
            .filter(|n| {
                n.pointer("/descriptor/id").and_then(Value::as_str)
                    == Some("CTADL0103.path-without-code-flow")
            })
            .map(|n| {
                n.pointer("/properties/pathsWithoutCodeFlow")
                    .and_then(Value::as_u64)
            })
            .collect();
        let expected: Vec<Option<u64>> = if without_code_flow == 0 {
            vec![]
        } else {
            vec![Some(without_code_flow)]
        };
        if counted != expected {
            return Some(format!(
                "run {r}: {without_code_flow} path result(s) without a code flow, but \
                 CTADL0103 counts {counted:?}"
            ));
        }
        if let Some(problem) = ends_problem(run) {
            return Some(format!("run {r}{problem}"));
        }
    }
    None
}

/// An end as compared: its vertex, its owner, its physical locations as sorted JSON text, and
/// a source's saturating flag (`None` for a sink).
type End = (String, String, Vec<String>, Option<bool>);

/// What is wrong with the ends of `run`'s path and absorbing results, its source and sink results,
/// or its recorded query's form, prefixed by where, or `None`. Every `C0003` source result has
/// `saturating`, a boolean, and no `C0004` sink result has it. Every path result has `source` and
/// `sink`, objects of `taintVertex` and `owner`, strings, `caller`, a string that an end at a call
/// has, and `physicalLocations`, a non-empty array, or absent; `source` also has `saturating`, a
/// boolean, and `sink` has not. Its `source` equals some source result, and its `sink` some sink
/// result, in `taintVertex`, in its set of physical locations, in `saturating`, and in owner:
/// `function ` or `global ` followed by the name the result's logical location resolves to. An
/// absorbing result's `source` is as a path result's. A recorded query has `eachSource` and
/// `eachSink`, booleans.
fn ends_problem(run: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    let results = run
        .get("results")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let logical = run
        .get("logicalLocations")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let sorted_text = |physical: Vec<&Value>| -> Vec<String> {
        let mut text: Vec<String> = physical.iter().map(|p| p.to_string()).collect();
        text.sort();
        text
    };
    // Each source result's end (`true`) and each sink result's (`false`).
    let mut endpoint_ends: Vec<(bool, End)> = Vec::new();
    for (n, result) in results.iter().enumerate() {
        let rule = result.get("ruleId").and_then(Value::as_str).unwrap_or("");
        let is_source = rule.starts_with("C0003");
        if !is_source && !rule.starts_with("C0004") {
            continue;
        }
        let at = |problem: String| Some(format!(", result {n} ({rule}): {problem}"));
        let saturating = match (is_source, result.pointer("/properties/saturating")) {
            (true, Some(Value::Bool(s))) => Some(*s),
            (false, None) => None,
            (true, s) => return at(format!("saturating {s:?} is not a boolean")),
            (false, Some(s)) => return at(format!("a sink result has saturating {s}")),
        };
        let Some(vertex) = result
            .pointer("/properties/taintVertex")
            .and_then(Value::as_str)
        else {
            return at("no string taintVertex".to_string());
        };
        let Some(named) = result
            .pointer("/locations/0/logicalLocations/0/index")
            .and_then(Value::as_u64)
            .and_then(|i| logical.get(i as usize))
        else {
            return at("its logical location resolves to nothing".to_string());
        };
        let Some(name) = named.get("fullyQualifiedName").and_then(Value::as_str) else {
            return at(format!("logical location {named} has no name"));
        };
        let word = if named.get("kind").and_then(Value::as_str) == Some("variable") {
            "global"
        } else {
            "function"
        };
        let physical = result
            .get("locations")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|l| l.get("physicalLocation"))
            .collect();
        endpoint_ends.push((
            is_source,
            (
                vertex.to_string(),
                format!("{word} {name}"),
                sorted_text(physical),
                saturating,
            ),
        ));
    }
    for (n, result) in results.iter().enumerate() {
        let rule = result.get("ruleId").and_then(Value::as_str).unwrap_or("");
        let kind = result.get("kind").and_then(Value::as_str);
        let ends: &[(&str, bool)] = if rule.starts_with("C0001") && kind == Some("fail") {
            &[("source", true), ("sink", false)]
        } else if rule.starts_with("C0007") && kind == Some("review") {
            &[("source", true)]
        } else {
            continue;
        };
        for &(key, is_source) in ends {
            let at = |problem: String| Some(format!(", result {n} ({rule}): {key} {problem}"));
            let Some(end) = result
                .pointer(&format!("/properties/{key}"))
                .and_then(Value::as_object)
            else {
                return at("is absent or not an object".to_string());
            };
            if let Some(extra) = end.keys().find(|k| {
                !matches!(
                    k.as_str(),
                    "taintVertex" | "owner" | "caller" | "physicalLocations" | "saturating"
                )
            }) {
                return at(format!("has {extra}"));
            }
            let (Some(vertex), Some(owner)) = (
                end.get("taintVertex").and_then(Value::as_str),
                end.get("owner").and_then(Value::as_str),
            ) else {
                return at("lacks a string taintVertex or owner".to_string());
            };
            match end.get("caller") {
                Some(Value::String(_)) => {}
                None if !vertex.starts_with("call-arg(") => {}
                c => return at(format!("at {vertex} has caller {c:?}")),
            }
            let saturating = match (is_source, end.get("saturating")) {
                (true, Some(Value::Bool(s))) => Some(*s),
                (false, None) => None,
                (_, s) => return at(format!("has saturating {s:?}")),
            };
            let physical = match end.get("physicalLocations") {
                None => Vec::new(),
                Some(Value::Array(p)) if !p.is_empty() => p.iter().collect(),
                Some(p) => return at(format!("physicalLocations {p} is not a non-empty array")),
            };
            let end: End = (
                vertex.to_string(),
                owner.to_string(),
                sorted_text(physical),
                saturating,
            );
            if !endpoint_ends.contains(&(is_source, end.clone())) {
                return at(format!("{end:?} matches no {key} result"));
            }
        }
    }
    if let Some(query) = run.pointer("/properties/query") {
        for key in ["eachSource", "eachSink"] {
            if !query.get(key).is_some_and(Value::is_boolean) {
                return Some(format!(": the recorded query's {key} is not a boolean"));
            }
        }
    }
    None
}

/// What is wrong with a property whose value is `labels`, which should be an array of strings,
/// sorted and distinct, possibly empty; or `None`.
fn labels_problem(labels: Option<&serde_json::Value>) -> Option<String> {
    let Some(labels) = labels else {
        return Some("is absent".to_string());
    };
    let Some(items) = labels.as_array() else {
        return Some(format!("{labels} is not an array"));
    };
    let Some(strings) = items.iter().map(|l| l.as_str()).collect::<Option<Vec<_>>>() else {
        return Some(format!("{labels} holds a non-string"));
    };
    if !strings.windows(2).all(|w| w[0] < w[1]) {
        return Some(format!("{labels} is not sorted and distinct"));
    }
    None
}

/// What is wrong with one step whose message is `message`, or `None`.
fn step_problem(step: &serde_json::Value, message: &str) -> Option<String> {
    use serde_json::Value;
    let props = step.get("properties");
    let prop = |key: &str| props.and_then(|p| p.get(key));
    let Some(vertex) = prop("taintVertex").and_then(Value::as_str) else {
        return Some("no string taintVertex".to_string());
    };
    let Some((word, rest)) = message.split_once(' ') else {
        return Some("the message has no vertex".to_string());
    };
    if !rest
        .strip_prefix(vertex)
        .is_some_and(|tail| tail.starts_with(" in "))
    {
        return Some(format!(
            "the message does not name taintVertex {vertex:?} as `{word} {vertex} in ...`"
        ));
    }
    let callee = prop("callee");
    let summarized = prop("summarized");
    if matches!(word, "source" | "sink") {
        if callee.is_some() || summarized.is_some() {
            return Some(format!("a {word} step has callee or summarized"));
        }
        return None;
    }
    match (callee, summarized) {
        (Some(Value::String(_)), None) | (None, Some(Value::Bool(true))) => None,
        (Some(_), Some(_)) => Some("both callee and summarized".to_string()),
        (None, None) => Some("neither callee nor summarized".to_string()),
        (Some(c), None) => Some(format!("callee {c} is not a string")),
        (None, Some(s)) => Some(format!("summarized {s} is not true")),
    }
}

/// The observable of the reference implementation of the IR's semantics (`docs/ir.md`) for the
/// flowy program `file`, each sink restricted to its own label, as `function: sink <- label`:
/// what [`engine_observable`](ctadl_ascent::codegen::flowy::engine_observable) computes with the
/// index and the query. A file of several programs is evaluated as one project.
pub fn reference_observable(file: &Path) -> BTreeSet<String> {
    let progs = ctadl_flowy::compile_programs(file).unwrap();
    let mut ports = Ports::default();
    let mut own_label = HashMap::new();
    for prog in &progs {
        for (function, endpoint) in prog.sources() {
            ports.seeds.push(Seed {
                function,
                path: endpoint.port.clone(),
                label: endpoint.label.clone(),
            });
        }
        for sink in prog.named_sinks() {
            own_label.insert(
                (sink.function.clone(), sink.name.clone()),
                sink.endpoint.label.clone(),
            );
            ports.observers.push(Observer {
                function: sink.function,
                path: sink.endpoint.port.clone(),
                name: sink.name,
            });
        }
    }
    let programs: Vec<&ctadl_ir::cir::Program> =
        progs.iter().map(|p| &p.program_info.program).collect();
    evaluate_programs(&programs, &ports, &Config::default())
        .observed
        .into_iter()
        .filter(|o| own_label.get(&(o.function.clone(), o.site.clone())) == Some(&o.label))
        .map(|o| o.to_string())
        .collect()
}

/// The sinks (`function: sink`) of the flowy program `file` that a source of their own label is
/// on. The reference evaluator observes such a sink at once, by the source itself, and cannot
/// tell that from a route back to it, which is all the engines report; so a comparison with the
/// reference leaves those sinks out.
pub fn sinks_on_own_source(file: &Path) -> BTreeSet<String> {
    let progs = ctadl_flowy::compile_programs(file).unwrap();
    let mut on_own = BTreeSet::new();
    for prog in &progs {
        let sources = prog.sources();
        for sink in prog.named_sinks() {
            if sources.iter().any(|(_, source)| {
                source.label == sink.endpoint.label && source.on_same_vertex(sink.endpoint)
            }) {
                on_own.insert(format!("{}: {}", sink.function, sink.name));
            }
        }
    }
    on_own
}

/// An observable (`function: sink <- label`) of the flowy program `file` without its
/// [`sinks_on_own_source`].
pub fn without_sinks_on_own_source(file: &Path, observable: &BTreeSet<String>) -> BTreeSet<String> {
    let skipped = sinks_on_own_source(file);
    observable
        .iter()
        .filter(|o| {
            let (sink, _) = o
                .rsplit_once(" <- ")
                .expect("an observation names its label");
            !skipped.contains(sink)
        })
        .cloned()
        .collect()
}

/// Lowers one C translation unit through SSA and code generation: the facts the index runs
/// on, and the source info that names their functions.
pub fn lower_c(src: &str) -> (IndexFacts, IndexSourceInfo) {
    let (program, failed, dump) = ctadl_c::parse_c_program(src).expect("parse the C program");
    assert!(!failed, "the C program failed to parse:\n{dump}");
    lower(ProgramInfo {
        program,
        ..Default::default()
    })
}

/// Verifies `program_info`, puts it in SSA form and lowers it under the mixed strategy.
pub fn lower(mut program_info: ProgramInfo) -> (IndexFacts, IndexSourceInfo) {
    program_info.program.verify().unwrap();
    ctadl_ir::ssa::transform_program(&mut program_info.program, true);
    let mut facts = IndexFacts::default();
    let mut source_info = IndexSourceInfo::default();
    codegen_program(
        program_info,
        &mut facts,
        &mut source_info,
        CallResolutionStrategy::Mixed,
        CallPolicy::default(),
        &Default::default(),
    );
    (facts, source_info)
}

/// Indexes `facts` with the simple engine, saves the tables into a temporary directory and
/// reads them back: what the query would read.
pub fn saved_tables(facts: IndexFacts, id_map: &IdMap) -> IndexResult {
    let config = IndexConfig {
        engine: Engine::Simple,
        ..IndexConfig::default()
    };
    let result = taint_index_with_config(facts, config, Some(id_map));
    let dir = tempfile::tempdir().unwrap();
    result.try_save(dir.path()).expect("save the tables");
    IndexResult::try_load(dir.path()).expect("load the saved tables")
}

/// The id of the function named `name`; panics when there is none.
pub fn func_id(id_map: &IdMap, name: &str) -> FunctionId {
    id_map
        .get_function_id(Function(name.into()))
        .unwrap_or_else(|| panic!("no function named {name:?}"))
}

/// The return root.
pub fn ret() -> Root {
    Root::formal((-1i16).into())
}

/// The root of formal `i`.
pub fn arg(i: i16) -> Root {
    Root::formal(i.into())
}

/// The path `.deref`.
pub fn deref() -> FactPath {
    FactPath::parse(".deref").unwrap()
}

/// The call sites in `caller` that call `callee` directly.
pub fn calls(facts: &IndexFacts, caller: FunctionId, callee: FunctionId) -> Vec<InsnId> {
    let mut insns: Vec<_> = facts
        .call
        .iter()
        .filter(|(_, t)| *t == callee)
        .map(|(site, _)| unpack_site(site))
        .filter(|s| s.func_id == caller)
        .map(|s| s.insn_id)
        .collect();
    insns.sort();
    insns
}
