//! What each form of a query reports, checked against an independent account of which sources
//! reach which sinks.
//!
//! A fixture's account is a [`Table`]: its sources and its sinks, each with its kinds, and the
//! pairs with a flow. A source is a start of the search, a vertex with its saturating flag; a sink
//! is a vertex. Every form is then checked against the table: each reported path runs from a
//! selected source to a selected sink that the table connects, each unit of the form is reported
//! once, and exactly the units the table gives are reported.
//!
//! `labels.c` goes through `ctadl query` and is read from its SARIF, under two models: its own,
//! with kinds, and one with no `kind` at all, under which a bare side reports the same flows and a
//! side with constraints selects nothing. Its tables are written by hand: two of its sources share
//! the kind `Net`, so a kind would not name a source. The Flowy fixtures,
//! in each of which every source has one kind of its own, name each source by its kind, take their
//! table from the reach projection, which is per source, and are answered by the engine on the
//! index the reach projection and the reference evaluator are computed on. That is the Flowy
//! check's index, not the one `ctadl index` builds from a Flowy import, which finds fewer flows.
//! [`Shared`], whose vertices are both a source and a sink, is query facts written by hand with a
//! table written by hand, which the reach projection must give too, and is answered by the
//! engine. It is not compared with the reference evaluator, which cannot tell a source on a
//! sink's vertex from a route back to it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::OnceLock;

use ctadl_ascent::cli;
use ctadl_ascent::codegen::flowy::{engine_observable, get_endpoints};
use ctadl_ascent::codegen::{CallPolicy, CallResolutionStrategy, codegen_program};
use ctadl_ascent::facts::{
    FlowVariable, FlowVertex, FormalIndex, FunctionId, IdMap, InsnId, Label, PackedCallArg,
    PackedInsnSiteId, Path as AccessPath, TaintDirection,
};
use ctadl_ascent::index_engine::source_info::IndexSourceInfo;
use ctadl_ascent::index_engine::{IndexConfig, IndexFacts, func_name, taint_index_with_config};
use ctadl_ascent::models::portcullis::{QuerySpec, parse::parse_program};
use ctadl_ascent::project::{AnalysisProject, ArtifactImport, ArtifactLanguage};
use ctadl_ascent::query_engine::{
    QueryEndpoint, QueryFacts, merge_endpoints, reach_projection, taint_analysis,
};
use serde_json::Value;

use crate::common::{self, c_fixture, reference_observable, store_dir, tnt_fixture};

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
    /// Whether a source or sink with `kinds` is selected: always by a bare side, and otherwise
    /// when one of its kinds satisfies the constraint, so never when it has none.
    fn selects(self, kinds: &BTreeSet<String>) -> bool {
        match self {
            Kinds::All => true,
            Kinds::Eq(want) => kinds.iter().any(|k| k == want),
            Kinds::Ne(not) => kinds.iter().any(|k| k != not),
            Kinds::In(set) => kinds.iter().any(|k| set.contains(&k.as_str())),
        }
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
#[derive(Debug, Default, PartialEq, Eq)]
struct Table {
    sources: BTreeMap<String, BTreeSet<String>>,
    sinks: BTreeMap<String, BTreeSet<String>>,
    reach: BTreeSet<(String, String)>,
}

/// The names of the units of `units` that `kinds` selects.
fn selected(units: &BTreeMap<String, BTreeSet<String>>, kinds: Kinds) -> BTreeSet<String> {
    units
        .iter()
        .filter(|(_, ks)| kinds.selects(ks))
        .map(|(name, _)| name.clone())
        .collect()
}

impl Table {
    /// The sides of `form`, `source` and `sink`, that select none of the table's units.
    fn sides_selecting_nothing(&self, form: &Form) -> BTreeSet<String> {
        [
            ("source", &self.sources, form.source),
            ("sink", &self.sinks, form.sink),
        ]
        .into_iter()
        .filter(|(_, units, kinds)| selected(units, *kinds).is_empty())
        .map(|(side, _, _)| side.to_string())
        .collect()
    }

    /// What is wrong with `answer`, the `(source, sink)` of each path a run of `form` reported,
    /// or `None` when it is what the form promises.
    fn problem(&self, form: &Form, answer: &[(String, String)]) -> Option<String> {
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

/// A model of `labels.c`.
#[derive(Clone, Copy, Debug)]
enum LabelsModel {
    /// `labels.json`, which gives every source and sink a kind.
    Kinds,
    /// The same sources and sinks with no `kind`, but for `src_msg`, which has only its
    /// saturating source.
    NoKind,
}

/// [`LabelsModel::NoKind`].
const LABELS_NO_KIND: &str = r#"source(F::return) :- fun(F, name = "src_net");
source(F::return) :- fun(F, name = "src_net_file");
source(F::return.deref, saturating = true) :- fun(F, name = "src_msg");
sink(F::arg(0)) :- fun(F, name = "sink_exec");
"#;

impl LabelsModel {
    const ALL: [LabelsModel; 2] = [LabelsModel::Kinds, LabelsModel::NoKind];

    /// The model file. [`LabelsModel::NoKind`]'s is written once, and stays for the index and
    /// every query to read.
    fn path(self) -> PathBuf {
        match self {
            LabelsModel::Kinds => c_fixture("labels.json"),
            LabelsModel::NoKind => {
                static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
                let dir = DIR.get_or_init(|| {
                    let dir = tempfile::tempdir().unwrap();
                    std::fs::write(dir.path().join("labels.ctadl"), LABELS_NO_KIND).unwrap();
                    dir
                });
                dir.path().join("labels.ctadl")
            }
        }
    }

    /// `labels.c` indexed with this model.
    fn project(self) -> &'static AnalysisProject {
        static KINDS: OnceLock<AnalysisProject> = OnceLock::new();
        static NO_KIND: OnceLock<AnalysisProject> = OnceLock::new();
        let (cell, name) = match self {
            LabelsModel::Kinds => (&KINDS, "query_contract_labels"),
            LabelsModel::NoKind => (&NO_KIND, "query_contract_labels_no_kind"),
        };
        cell.get_or_init(|| {
            common::indexed_project(
                name,
                ArtifactLanguage::C,
                &c_fixture("labels.c"),
                &[self.path()],
            )
        })
    }

    /// The known table of `labels.c` with this model. Each sink is `sink_exec`'s argument at
    /// one call, named by the function that makes it, and each source is named by its function
    /// and, for `src_msg`'s under `labels.json`, its kind. `src_net_file` returns one value with
    /// two sources on it, `Net` and `File`, so it is one source with two kinds. `src_msg`'s plain
    /// and saturating sources are two (see `labels.c`). With no kind, every source and sink has
    /// none, and the flows are the same.
    fn table(self) -> Table {
        let kinds = |ks: &[&str]| ks.iter().map(|k| k.to_string()).collect::<BTreeSet<_>>();
        let (sources, sink_kinds, msg): (&[(&str, &[&str])], &[&str], &str) = match self {
            LabelsModel::Kinds => (
                &[
                    ("src_net", &["Net"]),
                    ("src_net_file", &["File", "Net"]),
                    ("src_msg Plain", &["Plain"]),
                    ("src_msg Sat", &["Sat"]),
                ],
                &["Exec"],
                "src_msg Sat",
            ),
            LabelsModel::NoKind => (
                &[("src_net", &[]), ("src_net_file", &[]), ("src_msg", &[])],
                &[],
                "src_msg",
            ),
        };
        let mut table = Table::default();
        for (name, ks) in sources {
            table.sources.insert(name.to_string(), kinds(ks));
        }
        for name in ["cross_label", "two_source_labels", "by_vertex"] {
            table.sinks.insert(name.to_string(), kinds(sink_kinds));
        }
        for (source, sink) in [
            ("src_net", "cross_label"),
            ("src_net_file", "two_source_labels"),
            (msg, "by_vertex"),
        ] {
            table.reach.insert((source.to_string(), sink.to_string()));
        }
        table
    }
}

fn strings(result: &Value, key: &str) -> Vec<String> {
    result["properties"][key]
        .as_array()
        .unwrap_or_else(|| panic!("no {key}: {result}"))
        .iter()
        .map(|l| l.as_str().unwrap().to_string())
        .collect()
}

/// The SARIF of `labels.c` with `model` under `query`, the argument of a `query` statement
/// written in a model file of its own, or with no such file when `query` is `None`. It is the
/// text `ctadl query` wrote, but for the invocation's times, which are left out, and the run's
/// own directory, which reads `<out>`, so that two runs of one query give the same text.
fn labels_sarif(model: LabelsModel, query: Option<&str>) -> String {
    let out = tempfile::tempdir().unwrap();
    let sarif = out.path().join("out.sarif");
    let mut models = vec![model.path()];
    models.extend(query.map(|query| common::query_file(out.path(), query)));
    common::query(model.project(), &models, &sarif, None).unwrap();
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

/// The `(source, sink)` of each path result of `labels.c` with `model` under `form`, named as
/// [`LabelsModel::table`] names them. Checks that the run warns of exactly the sides that the
/// table says select nothing.
fn labels_answer(model: LabelsModel, form: &Form) -> Vec<(String, String)> {
    let doc: Value = serde_json::from_str(&labels_sarif(model, Some(&form.text()))).unwrap();
    let warned: BTreeSet<String> = selects_nothing_warnings(&doc)
        .map(|n| n["properties"]["side"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        warned,
        model.table().sides_selecting_nothing(form),
        "labels.c with {model:?}, query({}): the sides warned of selecting nothing",
        form.text()
    );
    labels_paths(&doc)
}

/// The CTADL0013 warnings of `doc`'s run, each of a side of its query that selects nothing.
fn selects_nothing_warnings(doc: &Value) -> impl Iterator<Item = &Value> {
    doc["runs"][0]["invocations"][0]["toolConfigurationNotifications"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| {
            n["descriptor"]["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("CTADL0013"))
        })
}

/// The `(source, sink)` of each path result of `doc`, a SARIF of `labels.c`, named as
/// [`LabelsModel::table`] names them. A source is told by its function and its labels; a sink by
/// the line of the call its sink step is at.
fn labels_paths(doc: &Value) -> Vec<(String, String)> {
    let mut answer = Vec::new();
    for result in doc["runs"][0]["results"].as_array().unwrap() {
        if result["ruleId"].as_str() != Some("C0001.tainted-path") || result["kind"] != "fail" {
            continue;
        }
        let functions = strings(result, "sourceFunctions");
        let labels = strings(result, "taintLabels");
        let source = match (functions.as_slice(), labels.as_slice()) {
            ([f], []) => f.clone(),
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

/// The SARIF of `labels.c` with `labels.json` under `each source -> sink`.
fn labels_each_source() -> &'static Value {
    static DOC: OnceLock<Value> = OnceLock::new();
    DOC.get_or_init(|| {
        serde_json::from_str(&labels_sarif(
            LabelsModel::Kinds,
            Some("each source -> sink"),
        ))
        .unwrap()
    })
}

/// The one path result of [`labels_each_source`] whose source function is `source`.
fn labels_result_from(source: &str) -> &'static Value {
    let doc = labels_each_source();
    let found: Vec<&Value> = doc["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["ruleId"] == "C0001.tainted-path" && r["kind"] == "fail")
        .filter(|r| strings(r, "sourceFunctions") == [source])
        .collect();
    assert_eq!(
        found.len(),
        1,
        "expected one path result from {source}: {doc}"
    );
    found[0]
}

/// A path result carries the labels of its sources in `taintLabels` and those of its sinks in
/// `sinkLabels`, both of a source with two kinds on one vertex. Which sources and sinks each
/// result connects is [`every_form_follows_from_the_table`]'s.
#[test]
fn a_path_result_carries_its_labels() {
    for (source, labels) in [
        ("src_net", &["Net"][..]),
        ("src_net_file", &["File", "Net"]),
    ] {
        let result = labels_result_from(source);
        assert_eq!(strings(result, "taintLabels"), labels, "{result}");
        assert_eq!(strings(result, "sinkLabels"), ["Exec"], "{result}");
        assert_eq!(strings(result, "sinkFunctions"), ["sink_exec"], "{result}");
    }
}

/// A query whose source side selects no matched source: the run warns, naming the side and the
/// query, records the query with no result, and reports no flow found, with the exit status of
/// a run whose query selects every endpoint.
#[test]
fn a_side_that_selects_nothing_is_named() {
    let form = r#"source(kind = "Nope") -> sink"#;
    let doc: Value = serde_json::from_str(&labels_sarif(LabelsModel::Kinds, Some(form))).unwrap();
    let text = format!("query({form});");
    let run = &doc["runs"][0];
    let warnings: Vec<&Value> = selects_nothing_warnings(&doc).collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let warning = warnings[0];
    assert_eq!(warning["level"], "warning", "{warning}");
    assert_eq!(warning["properties"]["side"], "source", "{warning}");
    assert_eq!(warning["properties"]["query"], text, "{warning}");

    assert_eq!(run["properties"]["query"]["text"], text, "{run}");
    assert_eq!(run["properties"]["query"]["results"], 0, "{run}");
    let path_rule: Vec<&Value> = run["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["ruleId"] == "C0001.tainted-path")
        .collect();
    assert_eq!(path_rule.len(), 1, "{path_rule:?}");
    assert_eq!(path_rule[0]["kind"], "open", "{}", path_rule[0]);

    let invocation = &run["invocations"][0];
    let selecting = &labels_each_source()["runs"][0]["invocations"][0];
    assert_eq!(invocation["executionSuccessful"], true, "{invocation}");
    for key in ["executionSuccessful", "exitCode"] {
        assert_eq!(invocation[key], selecting[key], "{key}");
    }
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
        let file = tnt_fixture(&format!("{name}.tnt"));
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

    /// A sink's name: its vertex.
    fn sink_name(&self, (function, vertex): (FunctionId, FlowVertex)) -> String {
        format!(
            "{} {}{}",
            func_name(Some(&self.sites), function),
            vertex.0,
            vertex.1.to_dot_string()
        )
    }

    /// A source's name, [`source_name`], or a sink's, its vertex.
    fn name(&self, e: &QueryEndpoint) -> String {
        match e.direction {
            TaintDirection::Forward => source_name(e),
            TaintDirection::Backward => self.sink_name((e.infunc, e.vertex)),
        }
    }

    /// The table, from the reach projection. A source is named by its one kind, which is its
    /// own: this checks that no two source endpoints have the same kind.
    fn table(&self) -> Table {
        projected_table(&self.file.display().to_string(), &self.facts, |e| {
            self.name(e)
        })
    }

    /// The `(source, sink)` of each path the engine answers `form` with.
    fn answer(&self, form: &Form) -> Vec<(String, String)> {
        self.answer_on(&self.facts, form)
    }

    /// As [`Flowy::answer`], on `facts` in place of the fixture's own: a copy of them that
    /// differs only in the order of a table's rows.
    fn answer_on(&self, facts: &QueryFacts, form: &Form) -> Vec<(String, String)> {
        engine_answer(facts, Some(&self.sites), form, |e| self.name(e))
    }
}

/// The table of `facts`, the fixture `fixture`'s, from the reach projection, with each source
/// and sink endpoint named by `name`. A sink's name is its vertex's: sinks on one vertex are one
/// sink with their kinds together. Checks that no two sources have the same name.
fn projected_table(
    fixture: &str,
    facts: &QueryFacts,
    name: impl Fn(&QueryEndpoint) -> String,
) -> Table {
    let endpoints = |direction| {
        facts
            .endpoints
            .iter()
            .map(|(e,)| e)
            .filter(move |e| e.direction == direction)
    };
    let mut table = Table::default();
    for e in endpoints(TaintDirection::Forward) {
        let kinds = e.labels.iter().map(|l| l.to_string()).collect();
        let fresh = table.sources.insert(name(e), kinds);
        assert!(fresh.is_none(), "{fixture}: two sources named {}", name(e));
    }
    let mut sinks: BTreeMap<(FunctionId, FlowVertex), String> = BTreeMap::new();
    for e in endpoints(TaintDirection::Backward) {
        sinks.insert((e.infunc, e.vertex), name(e));
        table
            .sinks
            .entry(name(e))
            .or_default()
            .extend(e.labels.iter().map(|l| l.to_string()));
    }
    for (function, _, var, path, source) in reach_projection(facts) {
        if let Some(sink) = sinks.get(&(function, FlowVertex::new(var, path))) {
            assert_eq!(
                source.direction,
                TaintDirection::Forward,
                "{fixture}: a row of a sink"
            );
            table.reach.insert((name(&source), sink.clone()));
        }
    }
    table
}

/// The `(source, sink)` of each path the engine answers `form` with on `facts`, each end named by
/// `name` as [`projected_table`] names it.
fn engine_answer(
    facts: &QueryFacts,
    sites: Option<&IdMap>,
    form: &Form,
    name: impl Fn(&QueryEndpoint) -> String,
) -> Vec<(String, String)> {
    let text = format!("query({});", form.text());
    let program = parse_program(&text).unwrap_or_else(|e| panic!("{text}: {e:?}"));
    let mut facts = facts.clone();
    facts.query = QuerySpec::from_query(&program.queries[0]);
    let endpoints = facts.endpoints.clone();
    let result = taint_analysis(facts, sites);
    result
        .paths
        .iter()
        .map(|path| {
            let sources: Vec<_> = endpoints
                .iter()
                .map(|(e,)| e)
                .filter(|e| path.starts_at(e))
                .collect();
            let sinks: BTreeSet<_> = endpoints
                .iter()
                .map(|(e,)| e)
                .filter(|e| path.ends_at(e))
                .map(&name)
                .collect();
            assert!(
                sources.len() == 1 && sinks.len() == 1,
                "a path not from one declared source to one sink vertex: {path:?}"
            );
            (name(sources[0]), sinks.into_iter().next().unwrap())
        })
        .collect()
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

// Shared vertices, built by hand.

/// Query facts with vertices that are both a source and a sink, written by hand: Flowy gives
/// each `source` and each `sink` a vertex of its own, so no Flowy fixture has one. All is in one
/// function, every endpoint has a kind of its own, and each is named by its variable:
///
/// - `v`, a source and a sink, is passed to a call whose summary copies its argument 0 into its
///   argument 1, which is read back into `v`: it reaches itself, across the summary;
/// - `w`, a source and a sink, is a copy of `u`, a source: `u` reaches `w`, and `w` does not
///   reach itself;
/// - `t`, a sink, is a copy of `v`: `v` reaches it.
struct Shared {
    facts: QueryFacts,
    names: [(FlowVariable, &'static str); 4],
}

impl Shared {
    fn new() -> Self {
        let f = FunctionId::new(0);
        let local = |name: &str| FlowVariable::local(name.into());
        let arg = |formal| {
            FlowVariable::call_arg_packed(
                PackedCallArg::try_from_parts(InsnId::new(10), FormalIndex::new(formal)).unwrap(),
            )
        };
        let [v, w, u, t] = ["v", "w", "u", "t"].map(local);
        let empty = AccessPath::empty();
        let endpoint = |var, kind: &str, direction| QueryEndpoint {
            infunc: f,
            vertex: FlowVertex::new(var, empty),
            labels: vec![Label(kind.into())],
            direction,
            call_site: None,
            saturating: false,
        };
        let mut endpoints = vec![
            (endpoint(v, "Src v", TaintDirection::Forward),),
            (endpoint(v, "Snk v", TaintDirection::Backward),),
            (endpoint(w, "Src w", TaintDirection::Forward),),
            (endpoint(w, "Snk w", TaintDirection::Backward),),
            (endpoint(u, "Src u", TaintDirection::Forward),),
            (endpoint(t, "Snk t", TaintDirection::Backward),),
        ];
        merge_endpoints(&mut endpoints);
        let facts = QueryFacts {
            assign: [(arg(0), v), (arg(1), arg(0)), (v, arg(1)), (w, u), (t, v)]
                .into_iter()
                .map(|(dst, src)| (f, dst, empty, src, empty))
                .collect(),
            paths: vec![(empty,)],
            endpoints,
            ..Default::default()
        };
        Shared {
            facts,
            names: [(v, "v"), (w, "w"), (u, "u"), (t, "t")],
        }
    }

    /// An endpoint's name: its variable's.
    fn name(&self, e: &QueryEndpoint) -> String {
        let (_, name) = self
            .names
            .iter()
            .find(|(var, _)| *var == e.vertex.0)
            .unwrap_or_else(|| panic!("an endpoint of no named variable: {e}"));
        name.to_string()
    }

    /// The table, written by hand.
    fn table() -> Table {
        let kinds = |k: &str| BTreeSet::from([k.to_string()]);
        Table {
            sources: ["v", "w", "u"]
                .map(|n| (n.to_string(), kinds(&format!("Src {n}"))))
                .into(),
            sinks: ["v", "w", "t"]
                .map(|n| (n.to_string(), kinds(&format!("Snk {n}"))))
                .into(),
            reach: [("v", "v"), ("u", "w"), ("v", "t")]
                .map(|(s, t)| (s.to_string(), t.to_string()))
                .into(),
        }
    }

    fn forms() -> Vec<Form> {
        forms(
            [
                Kinds::Eq("Src v"),
                Kinds::Ne("Src v"),
                Kinds::In(&["Src u", "Nope"]),
            ],
            [
                Kinds::Eq("Snk t"),
                Kinds::Ne("Snk t"),
                Kinds::In(&["Snk v", "Snk w"]),
            ],
        )
    }

    fn answer(&self, form: &Form) -> Vec<(String, String)> {
        engine_answer(&self.facts, None, form, |e| self.name(e))
    }
}

/// `each source -> each sink` reports a path for exactly the pairs with a flow. For `labels.c`
/// those are its known table. For [`Shared`] they are its known table, which is also what the
/// reach projection reaches. For a Flowy fixture they are what the reach projection reaches;
/// and restricted to the pairs whose sink is labelled with the source's kind, they are what
/// [`engine_observable`] and the reference evaluator observe.
#[test]
fn each_each_is_the_reach_table() {
    let each_each = Form::each_each();
    for model in LabelsModel::ALL {
        check_forms(
            &format!("labels.c with {model:?}"),
            &model.table(),
            &[each_each],
            |form| labels_answer(model, form),
        );
    }
    let shared = Shared::new();
    let table = Shared::table();
    assert_eq!(
        projected_table("shared", &shared.facts, |e| shared.name(e)),
        table,
        "shared: the reach projection is not the known table"
    );
    check_forms("shared", &table, &[each_each], |form| shared.answer(form));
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
/// the units the table gives. With no kind on any endpoint, the bare forms report the same flows
/// and every form that selects by kind reports none.
#[test]
fn every_form_follows_from_the_table() {
    for model in LabelsModel::ALL {
        check_forms(
            &format!("labels.c with {model:?}"),
            &model.table(),
            &labels_forms(),
            |form| labels_answer(model, form),
        );
    }

    // With no query written, the run answers `source -> sink`: the same SARIF as that query
    // written in a file of its own, which records it as the query it answered.
    let default = labels_sarif(LabelsModel::Kinds, None);
    let written = labels_sarif(LabelsModel::Kinds, Some("source -> sink"));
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
    for key in ["eachSource", "eachSink"] {
        assert_eq!(
            doc["runs"][0]["properties"]["query"][key], false,
            "labels.c: {key} of the query a run with no query answered"
        );
    }
    let any_any = Form {
        each_source: false,
        source: Kinds::All,
        each_sink: false,
        sink: Kinds::All,
    };
    assert_eq!(
        LabelsModel::Kinds
            .table()
            .problem(&any_any, &labels_paths(&doc)),
        None,
        "labels.c, with no query"
    );

    let shared = Shared::new();
    check_forms("shared", &Shared::table(), &Shared::forms(), |form| {
        shared.answer(form)
    });

    // The index saves `assign` in function order, but no reader may rely on that: an index in
    // any other row order gets the same answer. Reversed, the rows are in descending order.
    for (name, sources, sinks) in flowy_fixtures() {
        let flowy = flowy(name);
        let mut reversed = flowy.facts.clone();
        reversed.assign.reverse();
        check_forms(name, &flowy.table(), &forms(sources, sinks), |form| {
            let pairs = flowy.answer(form);
            assert_eq!(
                flowy.answer_on(&reversed, form),
                pairs,
                "{name}: {} depends on the order of assign's rows",
                form.text()
            );
            pairs
        });
    }
}
