//! What each form of a query reports, checked against an independent account of which sources
//! reach which sinks.
//!
//! A fixture's account is a [`Table`]: its sources and its sinks, each with its kinds, and the
//! pairs with a flow. A source is a start of the search, a vertex with its saturating flag; a sink
//! is a vertex. Every form is then checked against the table: each reported path runs from a
//! selected source to a selected sink that the table connects, each unit of the form is reported
//! once, and exactly the units the table gives are reported.
//!
//! `labels.c` goes through `ctadl query` and is read from its SARIF. Its table is written by hand:
//! two of its sources share the kind `Net`, so a kind would not name a source. The Flowy fixtures,
//! in each of which every source has one kind of its own, name each source by its kind, take their
//! table from the reach projection, which is per source, and are answered by the engine on the
//! index the reach projection and the reference evaluator are computed on. That is the Flowy
//! check's index, not the one `ctadl index` builds from a Flowy import, which finds fewer flows.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::OnceLock;

use ctadl_ascent::cli;
use ctadl_ascent::codegen::flowy::{engine_observable, get_endpoints};
use ctadl_ascent::codegen::{CallPolicy, CallResolutionStrategy, codegen_program};
use ctadl_ascent::facts::{
    FlowVertex, FormalIndex, FunctionId, IdMap, Label, PackedInsnSiteId, Path as AccessPath,
    TaintDirection,
};
use ctadl_ascent::index_engine::source_info::IndexSourceInfo;
use ctadl_ascent::index_engine::{IndexConfig, IndexFacts, func_name, taint_index_with_config};
use ctadl_ascent::models::portcullis::{QuerySpec, parse::parse_program};
use ctadl_ascent::project::{AnalysisProject, ArtifactImport, ArtifactLanguage, SubImports};
use ctadl_ascent::query_engine::{
    QueryEndpoint, QueryFacts, merge_endpoints, reach_projection, taint_analysis,
};
use serde_json::Value;

use crate::common::{self, reference_observable, store_dir};

/// A side's selection by kind, as the test reads it: written out here, not taken from the
/// product's evaluation of the query.
#[derive(Clone, Copy, Debug)]
enum Kinds {
    All,
    Eq(&'static str),
    Ne(&'static str),
    In(&'static [&'static str]),
}

impl Kinds {
    /// Whether a source or sink with `kinds` is selected: some endpoint on it has a kind that
    /// satisfies the constraint.
    fn selects(self, kinds: &BTreeSet<String>) -> bool {
        kinds.iter().any(|k| match self {
            Kinds::All => true,
            Kinds::Eq(want) => k == want,
            Kinds::Ne(not) => k != not,
            Kinds::In(set) => set.contains(&k.as_str()),
        })
    }

    fn side(self, each: bool, relation: &str) -> String {
        let each = if each { "each " } else { "" };
        let constraint = match self {
            Kinds::All => return format!("{each}{relation}"),
            Kinds::Eq(k) => format!("kind = {k:?}"),
            Kinds::Ne(k) => format!("kind != {k:?}"),
            Kinds::In(ks) => {
                let ks: Vec<String> = ks.iter().map(|k| format!("{k:?}")).collect();
                format!("kind in {{{}}}", ks.join(", "))
            }
        };
        format!("{each}{relation}({constraint})")
    }
}

/// A query: a quantifier and a selection on each side.
#[derive(Clone, Copy, Debug)]
struct Form {
    each_source: bool,
    source: Kinds,
    each_sink: bool,
    sink: Kinds,
}

impl Form {
    /// The argument of `query(...)`.
    fn text(&self) -> String {
        format!(
            "{} -> {}",
            self.source.side(self.each_source, "source"),
            self.sink.side(self.each_sink, "sink")
        )
    }

    fn each_each() -> Self {
        Form {
            each_source: true,
            source: Kinds::All,
            each_sink: true,
            sink: Kinds::All,
        }
    }
}

/// The table of queries a fixture is checked under: the four forms, each bare and with each
/// selection of `sources` on the source side and of `sinks` on the sink side.
fn forms(sources: [Kinds; 3], sinks: [Kinds; 3]) -> Vec<Form> {
    let mut selections = vec![(Kinds::All, Kinds::All)];
    selections.extend(sources.iter().map(|&s| (s, Kinds::All)));
    selections.extend(sinks.iter().map(|&t| (Kinds::All, t)));
    let mut out = Vec::new();
    for each_source in [false, true] {
        for each_sink in [false, true] {
            for &(source, sink) in &selections {
                out.push(Form {
                    each_source,
                    source,
                    each_sink,
                    sink,
                });
            }
        }
    }
    out
}

/// Which sources reach which sinks in a fixture, by name, with the kinds on each.
#[derive(Debug, Default)]
struct Table {
    sources: BTreeMap<String, BTreeSet<String>>,
    sinks: BTreeMap<String, BTreeSet<String>>,
    reach: BTreeSet<(String, String)>,
}

impl Table {
    /// What is wrong with `answer`, the `(source, sink)` of each path a run of `form` reported,
    /// or `None` when it is what the form promises.
    fn problem(&self, form: &Form, answer: &[(String, String)]) -> Option<String> {
        let selected = |units: &BTreeMap<String, BTreeSet<String>>, kinds: Kinds| {
            units
                .iter()
                .filter(|(_, ks)| kinds.selects(ks))
                .map(|(name, _)| name.clone())
                .collect::<BTreeSet<_>>()
        };
        let s = selected(&self.sources, form.source);
        let t = selected(&self.sinks, form.sink);
        let unit = |(source, sink): &(String, String)| {
            (
                form.each_source.then(|| source.clone()),
                form.each_sink.then(|| sink.clone()),
            )
        };
        let mut reported = BTreeSet::new();
        for pair @ (source, sink) in answer {
            if !s.contains(source) || !t.contains(sink) {
                return Some(format!(
                    "a path from {source} to {sink}, not from S = {s:?} to T = {t:?}"
                ));
            }
            if !self.reach.contains(pair) {
                return Some(format!("a path from {source} to {sink}, which has no flow"));
            }
            if !reported.insert(unit(pair)) {
                return Some(format!("{:?} reported twice", unit(pair)));
            }
        }
        let expected: BTreeSet<_> = self
            .reach
            .iter()
            .filter(|(source, sink)| s.contains(source) && t.contains(sink))
            .map(unit)
            .collect();
        (reported != expected)
            .then(|| format!("reported the units {reported:?}, the table gives {expected:?}"))
    }
}

/// Checks every form of `forms` against `table`, `answer` giving the `(source, sink)` of each
/// path a run of the form reports.
fn check_forms(
    fixture: &str,
    table: &Table,
    forms: &[Form],
    mut answer: impl FnMut(&Form) -> Vec<(String, String)>,
) {
    let mut failed = Vec::new();
    for form in forms {
        let paths = answer(form);
        if let Some(problem) = table.problem(form, &paths) {
            failed.push(format!("query({}): {problem}", form.text()));
        }
    }
    assert!(
        failed.is_empty(),
        "{fixture}, table {table:#?}:\n{}",
        failed.join("\n")
    );
}

// `labels.c`, through `ctadl query`.

fn c_fixture(name: &str) -> PathBuf {
    [env!("CARGO_MANIFEST_DIR"), "tests", "c", name]
        .iter()
        .collect()
}

/// `labels.c` indexed with `labels.json`.
fn labels_project() -> &'static AnalysisProject {
    static PROJECT: OnceLock<AnalysisProject> = OnceLock::new();
    PROJECT.get_or_init(|| {
        store_dir();
        let name = "query_contract_labels";
        let import =
            ArtifactImport::try_create(name, ArtifactLanguage::C, &c_fixture("labels.c")).unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        let project =
            AnalysisProject::try_create("query_contract_labels_proj", &[name], SubImports::All)
                .unwrap();
        let models = [c_fixture("labels.json")];
        cli::index(&project, &[], &models, false, cli::IndexOptions::default()).unwrap();
        project
    })
}

/// The known table of `labels.c` with `labels.json`. Each sink is `sink_exec`'s argument at one
/// call, named by the function that makes it, and each source is named by its function and kinds.
/// `src_net_file` returns one value with two sources on it, `Net` and `File`, so it is one source
/// with two kinds. `src_msg`'s plain and saturating sources are two (see `labels.c`).
fn labels_table() -> Table {
    let kinds = |ks: &[&str]| ks.iter().map(|k| k.to_string()).collect::<BTreeSet<_>>();
    let mut table = Table::default();
    for (name, ks) in [
        ("src_net", &["Net"][..]),
        ("src_net_file", &["File", "Net"]),
        ("src_msg Plain", &["Plain"]),
        ("src_msg Sat", &["Sat"]),
    ] {
        table.sources.insert(name.to_string(), kinds(ks));
    }
    for name in ["cross_label", "two_source_labels", "by_vertex"] {
        table.sinks.insert(name.to_string(), kinds(&["Exec"]));
    }
    for (source, sink) in [
        ("src_net", "cross_label"),
        ("src_net_file", "two_source_labels"),
        ("src_msg Sat", "by_vertex"),
    ] {
        table.reach.insert((source.to_string(), sink.to_string()));
    }
    table
}

fn strings(result: &Value, key: &str) -> Vec<String> {
    result["properties"][key]
        .as_array()
        .unwrap_or_else(|| panic!("no {key}: {result}"))
        .iter()
        .map(|l| l.as_str().unwrap().to_string())
        .collect()
}

/// The SARIF of `labels.c` under `query`, the argument of a `query` statement written in a model
/// file of its own, or with no such file when `query` is `None`. It is the text `ctadl query`
/// wrote, but for the invocation's times, which are left out, and the run's own directory, which
/// reads `<out>`, so that two runs of one query give the same text.
fn labels_sarif(query: Option<&str>) -> String {
    let out = tempfile::tempdir().unwrap();
    let sarif = out.path().join("out.sarif");
    let mut models = vec![c_fixture("labels.json")];
    models.extend(query.map(|query| common::query_file(out.path(), query)));
    common::query(labels_project(), &models, &sarif, None).unwrap();
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&sarif).unwrap()).unwrap();
    for invocation in doc["runs"][0]["invocations"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        let invocation = invocation.as_object_mut().unwrap();
        invocation.remove("startTimeUtc");
        invocation.remove("endTimeUtc");
    }
    serde_json::to_string_pretty(&doc)
        .unwrap()
        .replace(out.path().to_str().unwrap(), "<out>")
}

/// The `(source, sink)` of each path result of `labels.c` under `form`, named as
/// [`labels_table`] names them.
fn labels_answer(form: &Form) -> Vec<(String, String)> {
    labels_paths(&serde_json::from_str(&labels_sarif(Some(&form.text()))).unwrap())
}

/// The `(source, sink)` of each path result of `doc`, a SARIF of `labels.c`, named as
/// [`labels_table`] names them. A source is told by its function and its labels; a sink by the
/// line of the call its sink step is at.
fn labels_paths(doc: &Value) -> Vec<(String, String)> {
    let mut answer = Vec::new();
    for result in doc["runs"][0]["results"].as_array().unwrap() {
        if result["ruleId"].as_str() != Some("C0001.tainted-path") || result["kind"] != "fail" {
            continue;
        }
        let functions = strings(result, "sourceFunctions");
        let labels = strings(result, "taintLabels");
        let source = match (functions.as_slice(), labels.as_slice()) {
            ([f], _) if f != "src_msg" => f.clone(),
            ([f], [label]) => format!("{f} {label}"),
            _ => panic!("a result from an unknown source: {result}"),
        };
        let steps = result["codeFlows"][0]["threadFlows"][0]["locations"]
            .as_array()
            .unwrap_or_else(|| panic!("no code flow: {result}"));
        let last = steps.last().unwrap();
        let message = last["location"]["message"]["text"].as_str().unwrap();
        assert!(
            message.starts_with("sink "),
            "the last step is not a sink: {result}"
        );
        let sink = match last["location"]["physicalLocation"]["region"]["startLine"].as_u64() {
            Some(15) => "cross_label",
            Some(18) => "two_source_labels",
            Some(24) => "by_vertex",
            _ => panic!("a result to an unknown sink: {result}"),
        };
        answer.push((source, sink.to_string()));
    }
    answer
}

fn labels_forms() -> Vec<Form> {
    forms(
        [
            Kinds::Eq("Net"),
            Kinds::Ne("Net"),
            Kinds::In(&["Plain", "Sat"]),
        ],
        [
            Kinds::Eq("Exec"),
            Kinds::Ne("Exec"),
            Kinds::In(&["Exec", "Nope"]),
        ],
    )
}

// The Flowy fixtures, on the engine.

/// The Flowy fixtures, each with the selections it is checked under.
fn flowy_fixtures() -> [(&'static str, [Kinds; 3], [Kinds; 3]); 3] {
    let taint = (
        [
            Kinds::Eq("%Outer"),
            Kinds::Ne("%Outer"),
            Kinds::In(&["%Inner", "Nope"]),
        ],
        [
            Kinds::Eq("%Inner"),
            Kinds::Ne("%Inner"),
            Kinds::In(&["%Outer", "Nope"]),
        ],
    );
    [
        ("taint2", taint.0, taint.1),
        ("taint3", taint.0, taint.1),
        (
            "extra_actuals",
            [Kinds::Eq("%Hit"), Kinds::Ne("%Hit"), Kinds::In(&["%Extra"])],
            [
                Kinds::Eq("%Extra"),
                Kinds::Ne("%Extra"),
                Kinds::In(&["%Hit", "%Extra"]),
            ],
        ),
    ]
}

/// A Flowy fixture indexed as the Flowy check and [`engine_observable`] index it, with no models:
/// the facts the query reads, every declared endpoint among them, and what the engine names.
struct Flowy {
    file: PathBuf,
    facts: QueryFacts,
    sites: IdMap,
    /// Each named sink of the program (`function: name`, as [`engine_observable`] names it), with
    /// its label and the vertices it is on.
    named_sinks: Vec<(String, String, Vec<(FunctionId, FlowVertex)>)>,
}

/// The Flowy fixture `name`, set up on first call: it is imported under a name of its own, once.
fn flowy(name: &str) -> &'static Flowy {
    static FIXTURES: OnceLock<BTreeMap<&'static str, Flowy>> = OnceLock::new();
    &FIXTURES.get_or_init(|| {
        flowy_fixtures()
            .into_iter()
            .map(|(name, _, _)| (name, Flowy::new(name)))
            .collect()
    })[name]
}

impl Flowy {
    fn new(name: &str) -> Self {
        let file: PathBuf = [env!("CARGO_MANIFEST_DIR"), "tests", "tnt"]
            .iter()
            .collect::<PathBuf>()
            .join(format!("{name}.tnt"));
        store_dir();
        // The import holds the program's declared endpoints, which `get_endpoints` resolves.
        let import = ArtifactImport::try_create(
            &format!("query_contract_{name}"),
            ArtifactLanguage::Flowy,
            &file,
        )
        .unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        let programs = ctadl_flowy::compile_programs(&file).unwrap();
        let mut index_facts = IndexFacts::default();
        let mut source_info = IndexSourceInfo::default();
        let matches = ctadl_ascent::models::ProgramModelMatches::default();
        let mut sinks = Vec::new();
        for program in programs {
            sinks.extend(
                program
                    .named_sinks()
                    .into_iter()
                    .map(|s| (s.function, s.name, s.endpoint.clone())),
            );
            codegen_program(
                program.program_info,
                &mut index_facts,
                &mut source_info,
                CallResolutionStrategy::Mixed,
                CallPolicy::default(),
                &matches,
            );
        }
        let sites = source_info.sites;
        let index =
            taint_index_with_config(index_facts.clone(), IndexConfig::default(), Some(&sites));
        let call = index.final_call(&index_facts.call);
        let mut endpoints = get_endpoints(&import, &sites, &call).unwrap();
        merge_endpoints(&mut endpoints);
        let named_sinks = sinks
            .into_iter()
            .map(|(function, name, endpoint)| {
                let vertices = sink_vertices(&sites, &call, &endpoint);
                (format!("{function}: {name}"), endpoint.label, vertices)
            })
            .collect();
        let facts = QueryFacts {
            formal_param: index_facts.formal_param,
            actual_param: index_facts.actual_param,
            call,
            assign: index.assign_like,
            paths: index.paths,
            endpoints,
            ..Default::default()
        };
        Flowy {
            file,
            facts,
            sites,
            named_sinks,
        }
    }

    fn endpoints(&self, direction: TaintDirection) -> impl Iterator<Item = &QueryEndpoint> {
        self.facts
            .endpoints
            .iter()
            .map(|(e,)| e)
            .filter(move |e| e.direction == direction)
    }

    /// A sink's name: its vertex.
    fn sink_name(&self, (function, vertex): (FunctionId, FlowVertex)) -> String {
        format!(
            "{} {}{}",
            func_name(Some(&self.sites), function),
            vertex.0,
            vertex.1.to_dot_string()
        )
    }

    /// The table, from the reach projection. A source is named by its one kind, which is its
    /// own: this checks that no two source endpoints have the same kind.
    fn table(&self) -> Table {
        let mut table = Table::default();
        for e in self.endpoints(TaintDirection::Forward) {
            let kinds = e.labels.iter().map(|l| l.to_string()).collect();
            let fresh = table.sources.insert(source_name(e), kinds);
            assert!(
                fresh.is_none(),
                "{}: two sources of kind {}",
                self.file.display(),
                source_name(e)
            );
        }
        let mut sinks: BTreeMap<(FunctionId, FlowVertex), BTreeSet<String>> = BTreeMap::new();
        for e in self.endpoints(TaintDirection::Backward) {
            sinks
                .entry((e.infunc, e.vertex))
                .or_default()
                .extend(e.labels.iter().map(|l| l.to_string()));
        }
        // The projection also lists each endpoint as reaching itself, sinks included: only the
        // rows of a source say what it reaches.
        for (function, _, var, path, source) in reach_projection(&self.facts) {
            let vertex = (function, FlowVertex::new(var, path));
            if source.direction == TaintDirection::Forward && sinks.contains_key(&vertex) {
                table
                    .reach
                    .insert((source_name(&source), self.sink_name(vertex)));
            }
        }
        for (vertex, kinds) in sinks {
            table.sinks.insert(self.sink_name(vertex), kinds);
        }
        table
    }

    /// The `(source, sink)` of each path the engine answers `form` with.
    fn answer(&self, form: &Form) -> Vec<(String, String)> {
        let text = format!("query({});", form.text());
        let program = parse_program(&text).unwrap_or_else(|e| panic!("{text}: {e:?}"));
        let mut facts = self.facts.clone();
        facts.query = QuerySpec::from_query(&program.queries[0]);
        let result = taint_analysis(facts, Some(&self.sites));
        result
            .paths
            .iter()
            .map(|path| {
                let sources: Vec<_> = self
                    .endpoints(TaintDirection::Forward)
                    .filter(|e| path.starts_at(e))
                    .collect();
                let sinks: BTreeSet<_> = self
                    .endpoints(TaintDirection::Backward)
                    .filter(|e| path.ends_at(e))
                    .map(|e| self.sink_name((e.infunc, e.vertex)))
                    .collect();
                assert!(
                    sources.len() == 1 && sinks.len() == 1,
                    "a path not from one declared source to one sink vertex: {path:?}"
                );
                (source_name(sources[0]), sinks.into_iter().next().unwrap())
            })
            .collect()
    }
}

/// A Flowy source's name: its kind. A fixture names each source by one kind, so a source with
/// several, as two declarations on one vertex give, fails here.
fn source_name(e: &QueryEndpoint) -> String {
    let [kind] = e.labels.as_slice() else {
        panic!("a Flowy source without exactly one kind: {e}");
    };
    kind.to_string()
}

/// The vertices a Flowy sink endpoint is on, as the Flowy check resolves a declared endpoint:
/// at its function, or, on a parameter, at the argument of each call of its function.
fn sink_vertices(
    sites: &IdMap,
    call: &[(PackedInsnSiteId, FunctionId)],
    endpoint: &ctadl_flowy::Endpoint,
) -> Vec<(FunctionId, FlowVertex)> {
    let base = QueryEndpoint {
        infunc: sites
            .get_function_id(endpoint.infunc.clone().into())
            .unwrap(),
        vertex: FlowVertex::new(
            (&endpoint.port.base).try_into().unwrap(),
            AccessPath::from_accesses(endpoint.port.segments.iter().cloned()),
        ),
        labels: vec![Label(endpoint.label.clone().into())],
        direction: TaintDirection::Backward,
        call_site: None,
        saturating: false,
    };
    let endpoints = match endpoint.formal {
        Some(formal) => base.anchored_at_callsites(FormalIndex::from(formal), call),
        None => vec![base],
    };
    endpoints
        .into_iter()
        .map(|e| (e.infunc, e.vertex))
        .collect()
}

/// `each source -> each sink` reports a path for exactly the pairs with a flow. For `labels.c`
/// those are its known table. For a Flowy fixture they are what the reach projection reaches;
/// and restricted to the pairs whose sink is labelled with the source's kind, they are what
/// [`engine_observable`] and the reference evaluator observe.
#[test]
fn each_each_is_the_reach_table() {
    let each_each = Form::each_each();
    check_forms("labels.c", &labels_table(), &[each_each], labels_answer);
    for (name, _, _) in flowy_fixtures() {
        let flowy = flowy(name);
        let table = flowy.table();
        let answer = flowy.answer(&each_each);
        let pairs: BTreeSet<_> = answer.iter().cloned().collect();
        assert_eq!(
            pairs.len(),
            answer.len(),
            "{name}: a pair twice: {answer:?}"
        );
        assert_eq!(
            pairs, table.reach,
            "{name}: each -> each is not the reach table"
        );

        let own_label: BTreeSet<String> = flowy
            .named_sinks
            .iter()
            .filter(|(_, label, vertices)| {
                vertices.iter().any(|&v| {
                    let sink = flowy.sink_name(v);
                    pairs
                        .iter()
                        .any(|(s, t)| *t == sink && table.sources[s].contains(label))
                })
            })
            .map(|(sink, label, _)| format!("{sink} <- {label}"))
            .collect();
        let path = flowy.file.as_path();
        assert_eq!(
            own_label,
            engine_observable(path, IndexConfig::default()).unwrap(),
            "{name}: each -> each is not the reach projection"
        );
        assert_eq!(
            own_label,
            reference_observable(path),
            "{name}: each -> each is not the reference evaluator's answer"
        );
    }
}

/// Each of the four forms, bare and selecting by `kind =`, `!=` and `in` on either side, reports
/// paths from its sources to its sinks only, with a flow, each unit of the form once, and exactly
/// the units the table gives.
#[test]
fn every_form_follows_from_the_table() {
    check_forms("labels.c", &labels_table(), &labels_forms(), labels_answer);

    // With no query written, the run answers `source -> sink`: the same SARIF as that query
    // written in a file of its own, which records it as the query it answered.
    let default = labels_sarif(None);
    let written = labels_sarif(Some("source -> sink"));
    assert!(
        default == written,
        "labels.c: the SARIF with no query is not that of query(source -> sink);\n\
         with none: {default}\nwritten: {written}"
    );
    let doc: Value = serde_json::from_str(&default).unwrap();
    assert_eq!(
        doc["runs"][0]["properties"]["query"]["text"], "query(source -> sink);",
        "labels.c: the query a run with no query answered"
    );
    let any_any = Form {
        each_source: false,
        source: Kinds::All,
        each_sink: false,
        sink: Kinds::All,
    };
    assert_eq!(
        labels_table().problem(&any_any, &labels_paths(&doc)),
        None,
        "labels.c, with no query"
    );

    for (name, sources, sinks) in flowy_fixtures() {
        let flowy = flowy(name);
        check_forms(name, &flowy.table(), &forms(sources, sinks), |form| {
            flowy.answer(form)
        });
    }
}
