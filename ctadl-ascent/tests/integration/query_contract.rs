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
//! the kind `Net`, so a kind would not name a source. `absorbing.c` is checked the same way under
//! the absorbing forms, whose sinks are the absorptions its sources reach, under its model and the
//! same with no sink. `sanitize.c` goes the same way, with and without sanitizers passed to the
//! query; its table holds the flow paths no sanitizer cuts. The Flowy fixtures,
//! in each of which every source has one kind of its own, name each source by its kind, take their
//! table from the reach projection, which is per source, and are answered by the engine on the
//! index the reach projection and the reference evaluator are computed on. That is the Flowy
//! check's index, not the one `ctadl index` builds from a Flowy import, which finds fewer flows.
//! In `shared_vertices.tnt`, vertices are both a source and a sink; its `sink` and `errsink`
//! lines are its table, which the Flowy check holds the reach projection to. Its sinks that a
//! source of their own label is on are not compared with the reference evaluator
//! ([`without_sinks_on_own_source`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::OnceLock;

use ctadl_ascent::cli;
use ctadl_ascent::codegen::flowy::{
    engine_observable, get_endpoints, reference_observable, without_sinks_on_own_source,
};
use ctadl_ascent::codegen::{CallPolicy, CallResolutionStrategy, codegen_program};
use ctadl_ascent::facts::{
    FlowVertex, FormalIndex, FunctionId, IdMap, Label, PackedInsnSiteId, Path as AccessPath,
    TaintDirection,
};
use ctadl_ascent::index_engine::source_info::IndexSourceInfo;
use ctadl_ascent::index_engine::{IndexConfig, IndexFacts, func_name, taint_index_with_config};
use ctadl_ascent::models::portcullis::{QuerySpec, parse::parse_program};
use ctadl_ascent::project::{AnalysisProject, ArtifactImport, ArtifactLanguage};
use ctadl_ascent::query_engine::{
    QueryEndpoint, QueryFacts, merge_endpoints, reach_projection, taint_analysis,
};
use serde_json::Value;

use crate::common::{self, c_fixture, store_dir, tnt_fixture};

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

/// What the right side of a query names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Right {
    Sink,
    /// The absorptions: an argument of a call to a function with no body and no model. It takes
    /// no kind, so its side's selection is always [`Kinds::All`].
    Absorbing,
}

/// A query: a quantifier and a selection on each side, and what the right side names.
#[derive(Clone, Copy, Debug)]
struct Form {
    each_source: bool,
    source: Kinds,
    each_sink: bool,
    sink: Kinds,
    right: Right,
}

impl Form {
    /// The argument of `query(...)`.
    fn text(&self) -> String {
        let relation = match self.right {
            Right::Sink => "sink",
            Right::Absorbing => "absorbing",
        };
        format!(
            "{} -> {}",
            self.source.side(self.each_source, "source"),
            self.sink.side(self.each_sink, relation)
        )
    }

    fn each_each() -> Self {
        Form {
            each_source: true,
            source: Kinds::All,
            each_sink: true,
            sink: Kinds::All,
            right: Right::Sink,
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
                    right: Right::Sink,
                });
            }
        }
    }
    out
}

/// The table of absorbing queries a fixture is checked under: the four forms, each bare and with
/// each selection of `sources` on the source side.
fn absorbing_forms(sources: [Kinds; 3]) -> Vec<Form> {
    let mut out = Vec::new();
    for each_source in [false, true] {
        for each_sink in [false, true] {
            for source in std::iter::once(Kinds::All).chain(sources) {
                out.push(Form {
                    each_source,
                    source,
                    each_sink,
                    sink: Kinds::All,
                    right: Right::Absorbing,
                });
            }
        }
    }
    out
}

/// Which sources reach which sinks in a fixture, by name, with the kinds on each. For absorbing
/// queries the sinks are the absorptions, which have no kind.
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
    /// The sides of `form`, `source` and `sink`, that select none of the table's units. The
    /// right side of an absorbing form is never one: a run is not warned of it.
    fn sides_selecting_nothing(&self, form: &Form) -> BTreeSet<String> {
        [
            ("source", &self.sources, form.source),
            ("sink", &self.sinks, form.sink),
        ]
        .into_iter()
        .filter(|(side, _, _)| *side == "source" || form.right == Right::Sink)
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
    run_sarif(model.project(), &[model.path()], query)
}

/// The SARIF of `project` with the model files `models` under `query`, as [`labels_sarif`] gives
/// it.
fn run_sarif(project: &AnalysisProject, models: &[PathBuf], query: Option<&str>) -> String {
    let out = tempfile::tempdir().unwrap();
    let sarif = out.path().join("out.sarif");
    let mut models = models.to_vec();
    models.extend(query.map(|query| common::query_file(out.path(), query)));
    common::query(project, &models, &sarif, None).unwrap();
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
    configuration_notifications(doc, "CTADL0013")
}

/// The `(source, sink)` of each path result of `doc`, a SARIF of `labels.c`, named as
/// [`LabelsModel::table`] names them. A source is told by its function and its labels; a sink by
/// the line of the call its sink step is at.
fn labels_paths(doc: &Value) -> Vec<(String, String)> {
    path_results(doc)
        .map(|result| {
            let functions = strings(result, "sourceFunctions");
            let labels = strings(result, "taintLabels");
            let source = match (functions.as_slice(), labels.as_slice()) {
                ([f], []) => f.clone(),
                ([f], _) if f != "src_msg" => f.clone(),
                ([f], [label]) => format!("{f} {label}"),
                _ => panic!("a result from an unknown source: {result}"),
            };
            let sink = match sink_line(result) {
                15 => "cross_label",
                18 => "two_source_labels",
                24 => "by_vertex",
                _ => panic!("a result to an unknown sink: {result}"),
            };
            (source, sink.to_string())
        })
        .collect()
}

/// The path results of `doc`'s run: those of `C0001` that report a flow.
fn path_results(doc: &Value) -> impl Iterator<Item = &Value> {
    doc["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["ruleId"].as_str() == Some("C0001.tainted-path") && r["kind"] == "fail")
}

/// The line of the sink step a path result ends at.
fn sink_line(result: &Value) -> u64 {
    let steps = result["codeFlows"][0]["threadFlows"][0]["locations"]
        .as_array()
        .unwrap_or_else(|| panic!("no code flow: {result}"));
    let last = steps.last().unwrap();
    let message = last["location"]["message"]["text"].as_str().unwrap();
    assert!(
        message.starts_with("sink "),
        "the last step is not a sink: {result}"
    );
    last["location"]["physicalLocation"]["region"]["startLine"]
        .as_u64()
        .unwrap_or_else(|| panic!("a sink step with no line: {result}"))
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
/// a run whose query selects every endpoint. An absorbing query does the same, with `C0007`'s
/// status.
#[test]
fn a_side_that_selects_nothing_is_named() {
    let form = r#"source(kind = "Nope") -> sink"#;
    let doc: Value = serde_json::from_str(&labels_sarif(LabelsModel::Kinds, Some(form))).unwrap();
    check_side_selects_nothing(form, &doc, TAINTED_PATH, labels_each_source());

    let form = r#"source(kind = "Nope") -> absorbing"#;
    let doc = absorbing_doc(AbsorbingModel::Sink.path(), form);
    check_side_selects_nothing(form, &doc, ABSORBING_FUNCTION, absorbing_each_each());
}

const TAINTED_PATH: &str = "C0001.tainted-path";
const ABSORBING_FUNCTION: &str = "C0007.absorbing-function";

/// Checks `doc`, the SARIF of a run of `query(<form>);` whose source side selects no matched
/// source, against `selecting`, that of a run of the same kind whose query selects every source.
/// `rule` is the run's rule, [`TAINTED_PATH`] or [`ABSORBING_FUNCTION`]: it reports its `open`
/// status, and the other rule reports nothing.
fn check_side_selects_nothing(form: &str, doc: &Value, rule: &str, selecting: &Value) {
    let text = format!("query({form});");
    let run = &doc["runs"][0];
    let warnings: Vec<&Value> = selects_nothing_warnings(doc).collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let warning = warnings[0];
    assert_eq!(warning["level"], "warning", "{warning}");
    assert_eq!(warning["properties"]["side"], "source", "{warning}");
    assert_eq!(warning["properties"]["query"], text, "{warning}");

    assert_eq!(run["properties"]["query"]["text"], text, "{run}");
    assert_eq!(run["properties"]["query"]["results"], 0, "{run}");
    let of_rule = |rule: &str| -> Vec<&Value> {
        run["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["ruleId"] == rule)
            .collect()
    };
    let status = of_rule(rule);
    assert_eq!(status.len(), 1, "{text}: the results of {rule}: {status:?}");
    assert_eq!(status[0]["kind"], "open", "{}", status[0]);
    let other = if rule == TAINTED_PATH {
        ABSORBING_FUNCTION
    } else {
        TAINTED_PATH
    };
    assert_eq!(
        of_rule(other),
        Vec::<&Value>::new(),
        "{text}: results of {other}"
    );

    let invocation = &run["invocations"][0];
    let selecting = &selecting["runs"][0]["invocations"][0];
    assert_eq!(invocation["executionSuccessful"], true, "{invocation}");
    for key in ["executionSuccessful", "exitCode"] {
        assert_eq!(invocation[key], selecting[key], "{key}");
    }
}

// `absorbing.c`, through `ctadl query`.

/// A model of `absorbing.c`.
#[derive(Clone, Copy, Debug)]
enum AbsorbingModel {
    /// `absorbing.ctadl`, under which `sink_out`'s argument 0 is a sink.
    Sink,
    /// The same with no sink, under which `sink_out`'s argument 0 absorbs too.
    NoSink,
}

impl AbsorbingModel {
    const ALL: [AbsorbingModel; 2] = [AbsorbingModel::Sink, AbsorbingModel::NoSink];

    fn path(self) -> PathBuf {
        match self {
            AbsorbingModel::Sink => c_fixture("absorbing.ctadl"),
            AbsorbingModel::NoSink => absorbing_variant("no-sink", |rule| {
                (!rule.starts_with("sink(")).then(|| rule.to_string())
            }),
        }
    }

    /// The known table of `absorbing.c` with this model. Each source is named by its function,
    /// each called once, and each absorption by its callee and argument, `callee#k`.
    fn table(self) -> Table {
        let mut table = Table::default();
        for (name, kind) in [("src_a", "A"), ("src_b", "B")] {
            table
                .sources
                .insert(name.to_string(), BTreeSet::from([kind.to_string()]));
        }
        let mut reach = vec![
            ("src_a", "log_one#0"),
            ("src_a", "log_two#0"),
            ("src_b", "log_two#1"),
            ("src_b", "sink_out#1"),
            ("src_b", "log_field#0"),
        ];
        if let AbsorbingModel::NoSink = self {
            reach.push(("src_a", "sink_out#0"));
        }
        for (source, absorption) in reach {
            table.sinks.insert(absorption.to_string(), BTreeSet::new());
            table
                .reach
                .insert((source.to_string(), absorption.to_string()));
        }
        table
    }
}

/// `absorbing.c` indexed with `absorbing.ctadl`. Every model of it is a query-time change of
/// sources and sinks, so every query of it runs on this index.
fn absorbing_project() -> &'static AnalysisProject {
    static PROJECT: OnceLock<AnalysisProject> = OnceLock::new();
    PROJECT.get_or_init(|| {
        common::indexed_project(
            "query_contract_absorbing",
            ArtifactLanguage::C,
            &c_fixture("absorbing.c"),
            &[c_fixture("absorbing.ctadl")],
        )
    })
}

/// A model file `<name>.ctadl` of its own: `absorbing.ctadl` with each rule, one per line, as
/// `edit` gives it, or left out when it gives `None`. It is written whole by a rename, so that
/// tests that write the same variant at once read it whole.
fn absorbing_variant(name: &str, edit: impl Fn(&str) -> Option<String>) -> PathBuf {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = DIR.get_or_init(|| tempfile::tempdir().unwrap()).path();
    let text: String = std::fs::read_to_string(c_fixture("absorbing.ctadl"))
        .unwrap()
        .lines()
        .filter_map(|line| edit(line).map(|line| line + "\n"))
        .collect();
    let path = dir.join(format!("{name}.ctadl"));
    let tmp = tempfile::NamedTempFile::new_in(dir).unwrap();
    std::fs::write(tmp.path(), text).unwrap();
    tmp.persist(&path).unwrap();
    path
}

/// The SARIF of `absorbing.c` with the model file `model` under `query(<form>);`.
fn absorbing_doc(model: PathBuf, form: &str) -> Value {
    serde_json::from_str(&run_sarif(absorbing_project(), &[model], Some(form))).unwrap()
}

/// The `(source, absorption)` of each absorbing result of `absorbing.c` with `model` under `form`,
/// named as [`AbsorbingModel::table`] names them. Checks that the run warns of exactly the sides
/// that the table says select nothing.
fn absorbing_answer(model: AbsorbingModel, form: &Form) -> Vec<(String, String)> {
    let doc = absorbing_doc(model.path(), &form.text());
    let warned: BTreeSet<String> = selects_nothing_warnings(&doc)
        .map(|n| n["properties"]["side"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        warned,
        model.table().sides_selecting_nothing(form),
        "absorbing.c with {model:?}, query({}): the sides warned of selecting nothing",
        form.text()
    );
    absorbing_paths(&doc)
}

/// The `C0007` absorbing results (`kind: "review"`) of `doc`'s run.
fn absorbing_results(doc: &Value) -> Vec<&Value> {
    doc["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["ruleId"] == ABSORBING_FUNCTION && r["kind"] == "review")
        .collect()
}

/// The `(source, absorption)` of each absorbing result of `doc`, a SARIF of `absorbing.c`, named as
/// [`AbsorbingModel::table`] names them. Checks that the run, which answers an absorbing query,
/// reports no `C0001` result.
fn absorbing_paths(doc: &Value) -> Vec<(String, String)> {
    let run = &doc["runs"][0];
    let path_results: Vec<&Value> = run["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["ruleId"] == TAINTED_PATH)
        .collect();
    assert!(
        path_results.is_empty(),
        "{}: an absorbing run reports C0007 results, not C0001 results: {path_results:?}",
        run["properties"]["query"]["text"]
    );
    absorbing_results(doc)
        .into_iter()
        .map(|result| {
            let [source] = strings(result, "sourceFunctions")
                .try_into()
                .unwrap_or_else(|f| {
                    panic!("a result not from one source function, {f:?}: {result}")
                });
            let absorbed = &result["properties"]["absorbed"];
            let (Some(callee), Some(k)) =
                (absorbed["callee"].as_str(), absorbed["argument"].as_i64())
            else {
                panic!("a result with no callee and argument: {result}");
            };
            (source, format!("{callee}#{k}"))
        })
        .collect()
}

/// The source selections the absorbing forms of `absorbing.c` are checked under: one source by
/// its kind, the other by not having it, and neither.
fn absorbing_selections() -> [Kinds; 3] {
    [Kinds::Eq("A"), Kinds::Ne("A"), Kinds::In(&["Nope"])]
}

/// The SARIF of `absorbing.c` with `absorbing.ctadl` under `each source -> each absorbing`.
fn absorbing_each_each() -> &'static Value {
    static DOC: OnceLock<Value> = OnceLock::new();
    DOC.get_or_init(|| absorbing_doc(AbsorbingModel::Sink.path(), "each source -> each absorbing"))
}

/// The notifications of `doc`'s run, configuration and execution, whose descriptor's id starts
/// with `id`.
fn notifications<'a>(doc: &'a Value, id: &'a str) -> impl Iterator<Item = &'a Value> + 'a {
    let invocation = &doc["runs"][0]["invocations"][0];
    [
        "toolConfigurationNotifications",
        "toolExecutionNotifications",
    ]
    .into_iter()
    .flat_map(move |key| invocation[key].as_array().into_iter().flatten())
    .filter(move |n| {
        n["descriptor"]["id"]
            .as_str()
            .is_some_and(|d| d.starts_with(id))
    })
}

/// The ids of the rules `doc`'s tool lists.
fn rule_ids(doc: &Value) -> BTreeSet<String> {
    doc["runs"][0]["tool"]["driver"]["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

/// An absorbing result carries its source's labels and no sink's; its `absorbed` end names the
/// callee, the argument, the caller and the call; under `each absorbing` it counts the calls its
/// source reaches the argument at; it has no code flow but the length of its flow path, and is
/// located at the call. An absorbing run lists
/// `C0007`, writes no `C0001` result but still `C0004` results for its sinks, needs no sink, names
/// `C0007` where a sink run names `C0001`, and names only callees `CTADL0111` names. Which
/// sources reach which absorptions is [`every_form_follows_from_the_table`]'s.
#[test]
fn an_absorbing_result_carries_its_ends() {
    let doc = absorbing_each_each();
    let run = &doc["runs"][0];
    let results = absorbing_results(doc);
    // `log_one` is called twice, at lines 26 and 27, and `src_a` reaches its argument at both;
    // which of them the witness flow path ends at is the search's choice. A source's value
    // reaches an argument it is passed as in two steps, the copy out of the source call's return
    // and the one into the argument; through `pass_model` in five, and through `r.val` in three.
    for (source, labels, callee, argument, lines, calls, length) in [
        ("src_a", "A", "log_one", 0, &[26, 27][..], 2, 2),
        ("src_a", "A", "log_two", 0, &[28], 1, 5),
        ("src_b", "B", "log_two", 1, &[28], 1, 2),
        ("src_b", "B", "sink_out", 1, &[29], 1, 2),
        ("src_b", "B", "log_field", 0, &[32], 1, 3),
    ] {
        let found: Vec<&&Value> = results
            .iter()
            .filter(|r| {
                strings(r, "sourceFunctions") == [source]
                    && r["properties"]["absorbed"]["callee"] == callee
                    && r["properties"]["absorbed"]["argument"] == argument
            })
            .collect();
        assert_eq!(
            found.len(),
            1,
            "expected one absorbing result from {source} to {callee}#{argument}: {doc}"
        );
        let result = found[0];
        assert_eq!(result["kind"], "review", "{result}");
        assert_eq!(result["level"], "none", "{result}");
        assert_eq!(
            result["message"]["text"],
            format!(
                "Taint reaches argument {argument} of {callee}, which has no body and no model"
            ),
            "{result}"
        );
        let props = &result["properties"];
        assert_eq!(strings(result, "taintLabels"), [labels], "{result}");
        for key in ["sinkLabels", "sink", "sinkFunctions"] {
            assert!(
                props.get(key).is_none(),
                "an absorbing result has {key}: {result}"
            );
        }
        assert_eq!(props["callSitesReached"], calls, "{result}");

        let absorbed = &props["absorbed"];
        assert_eq!(absorbed["caller"], "flows", "{result}");
        assert_eq!(absorbed["owner"], format!("function {callee}"), "{result}");
        let vertex = absorbed["taintVertex"].as_str().unwrap_or_default();
        assert!(
            vertex.starts_with("call-arg(") && vertex.contains(&format!(", {argument})")),
            "the absorbed end is not at argument {argument} of a call: {result}"
        );
        let at: BTreeSet<u64> = absorbed["physicalLocations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["region"]["startLine"].as_u64())
            .collect();
        let [line] = at.into_iter().collect::<Vec<_>>()[..] else {
            panic!("the absorbed end is not at one line: {result}");
        };
        assert!(
            lines.contains(&line),
            "the absorbed end is not at a call of {callee}: {result}"
        );
        assert_eq!(
            result["locations"][0]["physicalLocation"]["region"]["startLine"], line,
            "the result is not at its absorbed end: {result}"
        );
        assert!(result.get("codeFlows").is_none(), "{result}");
        assert_eq!(props["flowPathLength"], length, "{result}");
    }

    let query = &run["properties"]["query"];
    assert_eq!(
        query["text"], "query(each source -> each absorbing);",
        "{query}"
    );
    assert_eq!(query["eachSource"], true, "{query}");
    assert_eq!(query["eachSink"], true, "{query}");
    assert_eq!(query["results"], results.len(), "{query}");

    // One question per run: no path result, but the sinks still match.
    let sink_run = absorbing_doc(AbsorbingModel::Sink.path(), "each source -> each sink");
    assert!(
        rule_ids(doc).contains(ABSORBING_FUNCTION),
        "{}",
        run["tool"]
    );
    assert!(
        !rule_ids(&sink_run).contains(ABSORBING_FUNCTION),
        "{}",
        sink_run["runs"][0]["tool"]
    );
    let rules: Vec<&str> = run["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["ruleId"].as_str())
        .collect();
    assert!(!rules.iter().any(|r| r.starts_with("C0001")), "{rules:?}");
    assert!(
        run["results"].as_array().unwrap().iter().any(|r| {
            r["ruleId"]
                .as_str()
                .is_some_and(|id| id.starts_with("C0004"))
                && strings(r, "taintLabels") == ["Out"]
        }),
        "no C0004 result for sink_out's sink: {rules:?}"
    );

    // Every callee an absorbing result names is one `CTADL0111` names.
    let named: BTreeSet<&str> = results
        .iter()
        .filter_map(|r| r["properties"]["absorbed"]["callee"].as_str())
        .collect();
    let bodiless: BTreeSet<&str> = notifications(doc, "CTADL0111")
        .filter_map(|n| n["message"]["arguments"][0].as_str())
        .collect();
    assert!(
        !named.is_empty() && named.is_subset(&bodiless),
        "{named:?} not in {bodiless:?}"
    );

    // With no sink the run answers all the same, and says nothing of the sink side.
    let no_sink = absorbing_doc(
        AbsorbingModel::NoSink.path(),
        "each source -> each absorbing",
    );
    assert!(
        absorbing_paths(&no_sink).contains(&("src_a".to_string(), "sink_out#0".to_string())),
        "with no sink, sink_out#0 absorbs: {no_sink}"
    );
    assert_eq!(notifications(&no_sink, "CTADL0003").count(), 0, "{no_sink}");
    assert!(
        selects_nothing_warnings(&no_sink).all(|n| n["properties"]["side"] != "sink"),
        "{no_sink}"
    );
    assert_eq!(
        no_sink["runs"][0]["invocations"][0]["executionSuccessful"], true,
        "{no_sink}"
    );

    // With neither a source nor a sink, `CTADL0002` in place of `CTADL0001`, with no word of
    // sinks.
    let neither = absorbing_doc(
        absorbing_variant("propagation-only", |rule| {
            rule.starts_with("propagation(").then(|| rule.to_string())
        }),
        "each source -> each absorbing",
    );
    assert_eq!(notifications(&neither, "CTADL0001").count(), 0, "{neither}");
    let no_sources: Vec<&Value> = notifications(&neither, "CTADL0002").collect();
    let [no_sources] = no_sources[..] else {
        panic!("not one CTADL0002: {neither}");
    };
    assert_eq!(
        no_sources["message"]["text"],
        "No taint sources were configured. A taint query with no source is vacuous.",
        "{no_sources}"
    );
    let id = no_sources["message"]["id"].as_str().unwrap_or("default");
    assert_ne!(
        id, "default",
        "CTADL0002 selects its text with no sink: {no_sources}"
    );
    let descriptor = neither["runs"][0]["tool"]["driver"]["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == no_sources["descriptor"]["id"])
        .unwrap_or_else(|| panic!("no descriptor for {no_sources}"));
    let selected = descriptor["messageStrings"][id]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        !selected.is_empty() && !selected.contains("sink"),
        "the descriptor's {id} message: {descriptor}"
    );

    // A notification that names the rule it is about names `C0007`.
    let unmatched = absorbing_doc(
        absorbing_variant("sources-unmatched", |rule| {
            Some(rule.replace(r#"name = "src_"#, r#"name = "no_such_src_"#))
        }),
        "each source -> each absorbing",
    );
    let unmatched: Vec<&Value> = notifications(&unmatched, "CTADL0006").collect();
    assert_eq!(unmatched.len(), 1, "{unmatched:?}");
    assert_eq!(
        unmatched[0]["associatedRule"]["id"], ABSORBING_FUNCTION,
        "{}",
        unmatched[0]
    );

    // Declared sinks that match nothing do not fail an absorbing run, as they do a sink run: the
    // rule is named, and the argument the sink would have been on absorbs.
    let lost_sink = absorbing_variant("sink-unmatched", |rule| {
        Some(rule.replace(r#"name = "sink_out""#, r#"name = "no_such_sink""#))
    });
    let absorbing = absorbing_doc(lost_sink.clone(), "each source -> each absorbing");
    assert_eq!(
        notifications(&absorbing, "CTADL0007").count(),
        0,
        "{absorbing}"
    );
    assert!(
        notifications(&absorbing, "CTADL0004").any(|n| n["properties"]["direction"] == "sink"),
        "no CTADL0004 for the sink rule: {absorbing}"
    );
    assert_eq!(
        absorbing["runs"][0]["invocations"][0]["executionSuccessful"], true,
        "{absorbing}"
    );
    assert!(
        absorbing_paths(&absorbing).contains(&("src_a".to_string(), "sink_out#0".to_string())),
        "with its sink unmatched, sink_out#0 absorbs: {absorbing}"
    );
    let sink_run = absorbing_doc(lost_sink, "each source -> each sink");
    assert_eq!(
        notifications(&sink_run, "CTADL0007").count(),
        1,
        "{sink_run}"
    );
}

// `sanitize.c`, through `ctadl query`.

/// A file of sanitizers for `sanitize.c`, passed to `ctadl query` beside `sanitize.ctadl`. The
/// index is built from `sanitize.ctadl` alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SanitizeModel {
    /// `esc`'s return.
    Esc,
    /// A rule that names no function of the fixture.
    Unmatched,
    /// Rules 0, 1 and 2: `esc`'s return, which has call sites; `esc_unused`'s, which is called
    /// nowhere; and `ext_escape`'s, whose one call no step of the index crosses.
    Unsited,
}

impl SanitizeModel {
    /// The sanitizer file, written once, which stays for every query to read.
    fn path(self) -> PathBuf {
        static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
        let dir = DIR.get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let rule = |name: &str| format!("sanitizer(F::return) :- fun(F, name = {name:?});\n");
            for (model, functions) in [
                (SanitizeModel::Esc, &["esc"][..]),
                (SanitizeModel::Unmatched, &["nosuchfunction"]),
                (SanitizeModel::Unsited, &["esc", "esc_unused", "ext_escape"]),
            ] {
                let text: String = functions.iter().map(|f| rule(f)).collect();
                std::fs::write(dir.path().join(model.file_name()), text).unwrap();
            }
            dir
        });
        dir.path().join(self.file_name())
    }

    fn file_name(self) -> String {
        format!("sanitizers-{self:?}.ctadl")
    }

    /// `sanitize.c` indexed with `sanitize.ctadl`, which every model shares.
    fn project() -> &'static AnalysisProject {
        static PROJECT: OnceLock<AnalysisProject> = OnceLock::new();
        PROJECT.get_or_init(|| {
            common::indexed_project(
                "query_contract_sanitize",
                ArtifactLanguage::C,
                &c_fixture("sanitize.c"),
                &[c_fixture("sanitize.ctadl")],
            )
        })
    }

    /// The known table of `sanitize.c` with the sanitizers of `model`, or none. Each caller has
    /// a source and a sink of its own, and both are named by the caller. The flow paths through
    /// `esc` (`sql_escaped`, `html_escaped`) are there only when `esc` is not sanitized; the one
    /// through `wrap`, which calls `esc` in its body, always; the one through `ext_escape`,
    /// which has no body, never.
    fn table(model: Option<SanitizeModel>) -> Table {
        let kinds = |k: &str| BTreeSet::from([k.to_string()]);
        let mut table = Table::default();
        for (caller, source, sink) in [
            ("sql_escaped", "Cut", "Sql"),
            ("sql_raw", "Kept", "Sql"),
            ("html_escaped", "Cut", "Html"),
            ("wrapped", "Kept", "Sql"),
            ("ext_escaped", "Ext", "Sql"),
        ] {
            table.sources.insert(caller.to_string(), kinds(source));
            table.sinks.insert(caller.to_string(), kinds(sink));
        }
        let esc_sanitized = matches!(model, Some(SanitizeModel::Esc | SanitizeModel::Unsited));
        let mut reach = vec!["sql_raw", "wrapped"];
        if !esc_sanitized {
            reach.extend(["sql_escaped", "html_escaped"]);
        }
        table.reach = reach
            .into_iter()
            .map(|c| (c.to_string(), c.to_string()))
            .collect();
        table
    }
}

/// The SARIF of `sanitize.c` with the sanitizers of `model`, or none, under `query`, as
/// [`run_sarif`] gives it, parsed.
fn sanitize_sarif(model: Option<SanitizeModel>, query: Option<&str>) -> Value {
    let mut models = vec![c_fixture("sanitize.ctadl")];
    models.extend(model.map(SanitizeModel::path));
    serde_json::from_str(&run_sarif(SanitizeModel::project(), &models, query)).unwrap()
}

/// The `(source, sink)` of each path result of `sanitize.c` with `model` under `form`, named as
/// [`SanitizeModel::table`] names them: a source by its function, less `src_`, and a sink by the
/// caller on whose line it is. Checks that the run warns of exactly the sides that the table
/// says select nothing.
fn sanitize_answer(model: Option<SanitizeModel>, form: &Form) -> Vec<(String, String)> {
    let doc = sanitize_sarif(model, Some(&form.text()));
    let warned: BTreeSet<String> = selects_nothing_warnings(&doc)
        .map(|n| n["properties"]["side"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        warned,
        SanitizeModel::table(model).sides_selecting_nothing(form),
        "sanitize.c with {model:?}, query({}): the sides warned of selecting nothing",
        form.text()
    );
    let callers = sanitize_callers();
    path_results(&doc)
        .map(|result| {
            let source = match strings(result, "sourceFunctions").as_slice() {
                [f] => f
                    .strip_prefix("src_")
                    .unwrap_or_else(|| panic!("a result from an unknown source: {result}"))
                    .to_string(),
                _ => panic!("a result from more than one source: {result}"),
            };
            let sink = callers
                .get(&sink_line(result))
                .unwrap_or_else(|| panic!("a result to an unknown sink: {result}"));
            (source, sink.clone())
        })
        .collect()
}

/// The callers of `sanitize.c` by the line each is on: the functions defined on one line that
/// call a sink.
fn sanitize_callers() -> BTreeMap<u64, String> {
    let text = std::fs::read_to_string(c_fixture("sanitize.c")).unwrap();
    text.lines()
        .zip(1..)
        .filter(|(line, _)| line.contains("{ sink_"))
        .map(|(line, n)| {
            let name = line
                .strip_prefix("void ")
                .and_then(|l| l.split_once('('))
                .unwrap_or_else(|| panic!("sanitize.c:{n}: not a caller: {line}"))
                .0;
            (n, name.to_string())
        })
        .collect()
}

fn sanitize_forms() -> Vec<Form> {
    forms(
        [
            Kinds::Eq("Kept"),
            Kinds::Ne("Kept"),
            Kinds::In(&["Cut", "Nope"]),
        ],
        [
            Kinds::Eq("Sql"),
            Kinds::Ne("Sql"),
            Kinds::In(&["Html", "Nope"]),
        ],
    )
}

/// The notifications of `doc`'s run in `list`, `toolConfigurationNotifications` or
/// `toolExecutionNotifications`, whose id starts with `prefix`.
fn notifications_in<'a>(
    doc: &'a Value,
    list: &'a str,
    prefix: &'a str,
) -> impl Iterator<Item = &'a Value> {
    doc["runs"][0]["invocations"][0][list]
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |n| {
            n["descriptor"]["id"]
                .as_str()
                .is_some_and(|id| id.starts_with(prefix))
        })
}

fn configuration_notifications<'a>(
    doc: &'a Value,
    prefix: &'a str,
) -> impl Iterator<Item = &'a Value> {
    notifications_in(doc, "toolConfigurationNotifications", prefix)
}

/// The one `CTADL0100` notification of `doc`'s run.
fn match_summary(doc: &Value) -> &Value {
    let found: Vec<&Value> =
        notifications_in(doc, "toolExecutionNotifications", "CTADL0100").collect();
    assert_eq!(found.len(), 1, "one CTADL0100: {found:?}");
    found[0]
}

/// A sanitizer rule that matches no function changes no flow path result, no run property and
/// no notification but its own `CTADL0004`, which `CTADL0100` counts among the unmatched
/// declarations.
#[test]
fn sanitizers_do_not_change_a_run_without_sites() {
    let query = Some("each source -> each sink");
    let without = sanitize_sarif(None, query);
    let with = sanitize_sarif(Some(SanitizeModel::Unmatched), query);
    let (run_without, run_with) = (&without["runs"][0], &with["runs"][0]);
    assert_eq!(run_with["results"], run_without["results"], "results");
    assert_eq!(
        run_with["properties"], run_without["properties"],
        "run properties"
    );

    let configuration =
        |doc: &Value| -> Vec<Value> { configuration_notifications(doc, "").cloned().collect() };
    let (before, after) = (configuration(&without), configuration(&with));
    let added: Vec<&Value> = after.iter().filter(|n| !before.contains(n)).collect();
    assert!(
        before.iter().all(|n| after.contains(n)),
        "a configuration notification of the run without sanitizers is gone: {before:#?}\n\
         with: {after:#?}"
    );
    assert_eq!(added.len(), 1, "one notification added: {added:#?}");
    let id = added[0]["descriptor"]["id"].as_str().unwrap();
    assert!(id.starts_with("CTADL0004"), "{:#}", added[0]);
    assert_eq!(
        added[0]["properties"]["generatorIndex"], 0,
        "{:#}",
        added[0]
    );

    let executions = |doc: &Value| -> Vec<Value> {
        notifications_in(doc, "toolExecutionNotifications", "")
            .filter(|n| {
                !n["descriptor"]["id"]
                    .as_str()
                    .unwrap()
                    .starts_with("CTADL0100")
            })
            .cloned()
            .collect()
    };
    assert_eq!(
        executions(&with),
        executions(&without),
        "execution notifications"
    );
    let unmatched = |doc: &Value| {
        match_summary(doc)["properties"]["unmatchedDeclarations"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(unmatched(&with), unmatched(&without) + 1, "CTADL0100");
}

/// A run with sanitizer sites records how many in the `query` run property and in `CTADL0100`;
/// a run with none records neither, whether or not its models hold a sanitizer. `esc` is called
/// in `sql_escaped`, `html_escaped` and `wrap`: three sites.
#[test]
fn a_sanitized_run_is_recorded() {
    for (model, sites) in [
        (Some(SanitizeModel::Esc), Some(3)),
        (Some(SanitizeModel::Unmatched), None),
        (None, None),
    ] {
        let doc = sanitize_sarif(model, Some("each source -> each sink"));
        let sites = sites.map(Value::from).unwrap_or(Value::Null);
        assert_eq!(
            doc["runs"][0]["properties"]["query"]["sanitizerSites"], sites,
            "{model:?}: the query run property"
        );
        assert_eq!(
            match_summary(&doc)["properties"]["sanitizerSites"],
            sites,
            "{model:?}: CTADL0100"
        );
    }
}

/// A sanitizer rule that matched a function but applies at no site is named, with why: rule 1's
/// `esc_unused` has no call site, and rule 2's `ext_escape` has one, but no body and no summary,
/// so no step crosses it. Rule 0, on `esc`, has sites and is not named. The descriptor is in the
/// driver's, as every notification's is.
#[test]
fn a_sanitizer_without_a_site_is_named() {
    let doc = sanitize_sarif(
        Some(SanitizeModel::Unsited),
        Some("each source -> each sink"),
    );
    let file = SanitizeModel::Unsited.path().display().to_string();
    let named: Vec<&Value> =
        configuration_notifications(&doc, "CTADL0014.sanitizer-without-site").collect();
    let mut reasons = BTreeMap::new();
    for n in &named {
        assert_eq!(n["level"], "warning", "{n:#}");
        assert_eq!(n["properties"]["file"], file.as_str(), "{n:#}");
        let generator = n["properties"]["generatorIndex"]
            .as_u64()
            .unwrap_or_else(|| panic!("no generatorIndex: {n:#}"));
        let reason = n["properties"]["reason"]
            .as_str()
            .unwrap_or_else(|| panic!("no reason: {n:#}"));
        // Compared without case, spaces or punctuation, so that an id (`noCallSite`) and a
        // phrase (`no call site`) read the same.
        let reason: String = reason
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        assert!(
            reasons.insert(generator, reason).is_none(),
            "rule {generator} named twice: {named:#?}"
        );
    }
    assert_eq!(
        reasons.keys().copied().collect::<Vec<_>>(),
        [1, 2],
        "the rules named: {named:#?}"
    );
    assert!(reasons[&1].contains("nocallsite"), "{named:#?}");
    assert!(
        reasons[&2].contains("body") && !reasons[&2].contains("nocallsite"),
        "{named:#?}"
    );

    let declared: Vec<&str> = doc["runs"][0]["tool"]["driver"]["notifications"]
        .as_array()
        .expect("driver notifications")
        .iter()
        .filter_map(|d| d["id"].as_str())
        .collect();
    assert!(
        declared.contains(&"CTADL0014.sanitizer-without-site"),
        "{declared:?}"
    );
}

/// `sanitize.c` under an absorbing query, with its sources and no sink, so that a sink's argument
/// absorbs: a sanitizer on `esc` leaves no absorption past its calls, and a sanitizer on
/// `ext_escape`, which has no body, takes its argument out of the absorptions.
#[test]
fn a_sanitized_callee_does_not_absorb() {
    static SOURCES: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = SOURCES.get_or_init(|| tempfile::tempdir().unwrap()).path();
    let sources = dir.join("sanitize-sources.ctadl");
    if !sources.exists() {
        let text: String = std::fs::read_to_string(c_fixture("sanitize.ctadl"))
            .unwrap()
            .lines()
            .filter(|line| !line.starts_with("sink("))
            .map(|line| format!("{line}\n"))
            .collect();
        let tmp = tempfile::NamedTempFile::new_in(dir).unwrap();
        std::fs::write(tmp.path(), text).unwrap();
        tmp.persist(&sources).unwrap();
    }
    // Each absorption, `callee#k`, with the calls its argument is reached at.
    let absorptions = |model: Option<SanitizeModel>| -> BTreeMap<String, u64> {
        let mut models = vec![sources.clone()];
        models.extend(model.map(SanitizeModel::path));
        let doc: Value = serde_json::from_str(&run_sarif(
            SanitizeModel::project(),
            &models,
            Some("source -> each absorbing"),
        ))
        .unwrap();
        let named = absorbing_paths(&doc);
        absorbing_results(&doc)
            .into_iter()
            .zip(named)
            .map(|(result, (_, absorption))| {
                let calls = result["properties"]["callSitesReached"]
                    .as_u64()
                    .unwrap_or_else(|| panic!("no callSitesReached: {result}"));
                (absorption, calls)
            })
            .collect()
    };
    let expected = |rows: &[(&str, u64)]| -> BTreeMap<String, u64> {
        rows.iter().map(|&(a, n)| (a.to_string(), n)).collect()
    };
    // Without sanitizers, `sink_sql`'s argument is reached at its calls in `sql_escaped`,
    // `sql_raw` and `wrapped`.
    assert_eq!(
        absorptions(None),
        expected(&[("ext_escape#0", 1), ("sink_html#0", 1), ("sink_sql#0", 3)])
    );
    // With `esc` sanitized, the flow paths through its calls reach no absorption.
    assert_eq!(
        absorptions(Some(SanitizeModel::Esc)),
        expected(&[("ext_escape#0", 1), ("sink_sql#0", 2)])
    );
    // With `ext_escape`'s return sanitized too, its argument is no absorption.
    assert_eq!(
        absorptions(Some(SanitizeModel::Unsited)),
        expected(&[("sink_sql#0", 2)])
    );
}

// The Flowy fixtures, on the engine.

/// The Flowy fixtures, each with the selections it is checked under.
fn flowy_fixtures() -> [(&'static str, [Kinds; 3], [Kinds; 3]); 4] {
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
        (
            "shared_vertices",
            [Kinds::Eq("%V"), Kinds::Ne("%V"), Kinds::In(&["%U", "Nope"])],
            [Kinds::Eq("%W"), Kinds::Ne("%W"), Kinds::In(&["%V", "Nope"])],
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
            cond_edge: index.cond_edge,
            cond_call: index.cond_call,
            cond_guard: index.cond_guard,
            settle: index.settle,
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

/// `each source -> each sink` reports a path for exactly the pairs with a flow. For `labels.c`
/// those are its known table. For a Flowy fixture they are what the reach projection reaches;
/// and restricted to the pairs whose sink is labelled with the source's kind, they are what
/// [`engine_observable`] observes, and what the reference evaluator observes at every sink but
/// one that a source of its own label is on.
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
        let programs = ctadl_flowy::compile_programs(path).unwrap();
        assert_eq!(
            without_sinks_on_own_source(&programs, &own_label),
            without_sinks_on_own_source(&programs, &reference_observable(&programs)),
            "{name}: each -> each is not the reference evaluator's answer"
        );
    }
}

/// Each of the four forms, bare and selecting by `kind =`, `!=` and `in` on either side, reports
/// paths from its sources to its sinks only, with a flow, each unit of the form once, and exactly
/// the units the table gives. With no kind on any endpoint, the bare forms report the same flows
/// and every form that selects by kind reports none. The four absorbing forms report flow paths to
/// the absorptions their sources reach the same way.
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
    // The absorbing forms, under a model with a sink and one without.
    for model in AbsorbingModel::ALL {
        check_forms(
            &format!("absorbing.c with {model:?}"),
            &model.table(),
            &absorbing_forms(absorbing_selections()),
            |form| absorbing_answer(model, form),
        );
    }
    // sanitize.c, without sanitizers and with one on `esc`'s return: every form reports exactly
    // the unsanitized flow paths, none through a call of `esc`, to a sink of either kind, and the
    // one through `wrap`, whose own summary crosses the call.
    for model in [None, Some(SanitizeModel::Esc)] {
        check_forms(
            &format!("sanitize.c with {model:?}"),
            &SanitizeModel::table(model),
            &sanitize_forms(),
            |form| sanitize_answer(model, form),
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
        right: Right::Sink,
    };
    assert_eq!(
        LabelsModel::Kinds
            .table()
            .problem(&any_any, &labels_paths(&doc)),
        None,
        "labels.c, with no query"
    );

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
