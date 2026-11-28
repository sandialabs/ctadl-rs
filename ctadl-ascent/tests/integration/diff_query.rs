//! `diff-query` on SARIF from real `ctadl query` runs. An edit that changes nothing compared
//! (order where SARIF gives it none, including the order of execution notifications; the
//! numbering of `run.logicalLocations`; instruction and function ids, also inside a step's
//! `taintVertex`; message text, and a notification's message arguments) reports nothing. An
//! edit that changes something compared (a result, a step's `taintVertex`, `callee` or
//! `summarized`, a notification's level or property, an invocation's `executionSuccessful` or
//! `exitCode`) is reported as exactly what it changed, and nothing else.
//!
//! The fixture is `ties.c` indexed with `ties.json` and queried for a path per connected pair.
//! Its interior steps are all summarized, so the tests of step properties also run on a Flowy
//! fixture whose interior steps have a `callee`. The step properties are the ones `ctadl query`
//! wrote. Each test edits that SARIF as JSON, or queries a program indexed with other ids, and
//! first checks that the edit changed something, so an edit that is a no-op cannot pass. A
//! program whose one call site has two callees is indexed twice with the two callees' ids in
//! opposite orders.
//!
//! Compared by label pairs, the same files differ only in the pairs their path results witness,
//! which the tests compute from the JSON on their own, and in everything that is not a path
//! result, as in the full comparison.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ctadl_ascent::cli;
use ctadl_ascent::project::{AnalysisProject, ArtifactImport, ArtifactLanguage, SubImports};
use ctadl_query_diff::{ENDPOINTS_RULE, LabelPairs, Mode, Options, Report, Samples, diff_query};
use serde_json::{Map, Value, json};
use tempfile::TempDir;

use crate::common::{self, store_dir};

const IMPORT: &str = "diff_query_ties";

fn fixture(name: &str) -> PathBuf {
    [env!("CARGO_MANIFEST_DIR"), "tests", "c", name]
        .iter()
        .collect()
}

/// The query of `ties.c`'s SARIF and of [`renumbered`]'s, which the tests compare with each
/// other: the tests of label pairs read every pair that has a flow.
const TIES_QUERY: &str = "each source -> each sink";

/// The query of the Flowy fixtures: their tests read the flow into each sink.
const FLOWY_QUERY: &str = "source -> each sink";

/// Queries `project` with `models` and a file holding `query`, writing `<out>.sarif` in the
/// store, and returns its path.
fn query_one(project: &AnalysisProject, models: &[PathBuf], query: &str, out: &str) -> PathBuf {
    let sarif = store_dir().join(format!("{out}.sarif"));
    let mut models = models.to_vec();
    models.push(common::query_file(store_dir(), query));
    common::query(project, &models, &sarif, None).unwrap();
    sarif
}

/// `ties.c`'s SARIF.
fn ties() -> &'static Path {
    static TIES: OnceLock<PathBuf> = OnceLock::new();
    TIES.get_or_init(|| {
        store_dir();
        let import =
            ArtifactImport::try_create(IMPORT, ArtifactLanguage::C, &fixture("ties.c")).unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        let project =
            AnalysisProject::try_create("diff_query_ties_proj", &[IMPORT], SubImports::All)
                .unwrap();
        let models = [fixture("ties.json")];
        cli::index(&project, &[], &models, false, cli::IndexOptions::default()).unwrap();
        query_one(&project, &models, TIES_QUERY, "diff_query_ties")
    })
}

/// `ties.c`'s SARIF.
fn sarif() -> PathBuf {
    ties().to_path_buf()
}

/// A program with no sources or sinks, imported before `ties.c` in [`renumbered`].
const PAD_C: &str =
    "int pad_one(int v) { return v + 1; }\nint pad_two(int v) { return pad_one(v) * 2; }\n";

/// The SARIF of `ties.c` indexed after an import that takes the first function and instruction
/// ids, so `ties.c`'s are all different.
///
/// It is a new index rather than `ties.c`'s with its ids rewritten: `query` resolves an
/// index's function and instruction ids against the imports too (callee names, for one), so
/// an index renumbered on its own no longer agrees with them. Span ids are numbered per
/// import, so they stay the same.
fn renumbered() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        // Imports `ties.c`.
        ties();
        let pad = "diff_query_aaa_pad";
        let src = store_dir().join("diff_query_aaa_pad.c");
        std::fs::write(&src, PAD_C).unwrap();
        let import = ArtifactImport::try_create(pad, ArtifactLanguage::C, &src).unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        let project = AnalysisProject::try_create(
            "diff_query_ties_renumbered_proj",
            &[pad, IMPORT],
            SubImports::All,
        )
        .unwrap();
        let models = [fixture("ties.json")];
        cli::index(&project, &[], &models, false, cli::IndexOptions::default()).unwrap();
        query_one(&project, &models, TIES_QUERY, "diff_query_ties_renumbered")
    })
}

/// Imports the Flowy program `src` as `name`.
fn import_flowy(name: &str, src: &Path) {
    store_dir();
    let import = ArtifactImport::try_create(name, ArtifactLanguage::Flowy, src).unwrap();
    cli::import(&import, cli::ImportOptions::default()).unwrap();
}

/// Indexes the project `<name>_proj` of `imports`, which hold their own sources and sinks, and
/// queries it into `<name>.sarif` in the store.
fn index_flowy(name: &str, imports: &[&str]) -> PathBuf {
    let project =
        AnalysisProject::try_create(&format!("{name}_proj"), imports, SubImports::All).unwrap();
    cli::index(&project, &[], &[], false, cli::IndexOptions::default()).unwrap();
    query_one(&project, &[], FLOWY_QUERY, name)
}

fn tnt_fixture(name: &str) -> PathBuf {
    [env!("CARGO_MANIFEST_DIR"), "tests", "tnt", name]
        .iter()
        .collect()
}

/// The fixture [`one_frame_down`] queries: a function pointer called one frame below `main`,
/// which resolves to two functions. Each of its flows enters `get` and then one of the two, so
/// its interior step has a `callee`.
const ONE_FRAME_DOWN: &str = "funcptr_one_frame_down.tnt";

/// The SARIF of [`ONE_FRAME_DOWN`].
fn one_frame_down() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let name = "diff_query_one_frame_down";
        import_flowy(name, &tnt_fixture(ONE_FRAME_DOWN));
        index_flowy(name, &[name])
    })
}

/// The import of `tests/tnt/step_props_two_callees.tnt`, whose one indirect call resolves to
/// `get_a` and `get_b`.
const TWO_CALLEES: &str = "diff_query_two_callees";

/// A program that mentions the two callees of [`TWO_CALLEES`] in the opposite order to the
/// fixture's, without defining or calling them. A function's id is given the first time any
/// import of the project mentions its name, in the order the project lists its imports.
const PAD_TNT: &str =
    "def pad(o) {\nstart:\n  o.x = ptr<get_b>;\n  o.y = ptr<get_a>;\n  return;\n}\n";

/// The SARIF of [`TWO_CALLEES`] indexed alone and indexed after [`PAD_TNT`], so that `get_a` and
/// `get_b` take ids in opposite orders. The fixture and its import are the same in both, so every
/// location and name is too.
fn two_callees() -> &'static (PathBuf, PathBuf) {
    static DIRS: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    DIRS.get_or_init(|| {
        import_flowy(TWO_CALLEES, &tnt_fixture("step_props_two_callees.tnt"));
        let pad = "diff_query_two_callees_pad";
        let src = store_dir().join(format!("{pad}.tnt"));
        std::fs::write(&src, PAD_TNT).unwrap();
        import_flowy(pad, &src);
        (
            index_flowy("diff_query_two_callees_alone", &[TWO_CALLEES]),
            index_flowy("diff_query_two_callees_padded", &[pad, TWO_CALLEES]),
        )
    })
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// Writes `doc` into a new temporary directory.
fn write(doc: &Value) -> (TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("edited.sarif");
    std::fs::write(&path, serde_json::to_vec(doc).unwrap()).unwrap();
    (tmp, path)
}

/// Asserts that `a` and `b` serialize differently: key order counts.
fn assert_changed(a: &Value, b: &Value, what: &str) {
    assert_ne!(
        a.to_string(),
        b.to_string(),
        "{what}: the edit changed nothing"
    );
}

fn results(doc: &Value) -> &Vec<Value> {
    doc["runs"][0]["results"].as_array().unwrap()
}

fn results_mut(doc: &mut Value) -> &mut Vec<Value> {
    doc["runs"][0]["results"].as_array_mut().unwrap()
}

/// The execution notifications of `doc`'s only invocation.
fn notifications(doc: &Value) -> &Vec<Value> {
    doc["runs"][0]["invocations"][0]["toolExecutionNotifications"]
        .as_array()
        .unwrap()
}

fn notifications_mut(doc: &mut Value) -> &mut Vec<Value> {
    doc["runs"][0]["invocations"][0]["toolExecutionNotifications"]
        .as_array_mut()
        .unwrap()
}

fn rule(result: &Value) -> &str {
    result["ruleId"].as_str().unwrap()
}

/// The steps of a result's first thread flow, if it has one.
fn steps_mut(result: &mut Value) -> Option<&mut Vec<Value>> {
    result
        .pointer_mut("/codeFlows/0/threadFlows/0/locations")?
        .as_array_mut()
}

fn steps(result: &Value) -> Option<&Vec<Value>> {
    result
        .pointer("/codeFlows/0/threadFlows/0/locations")?
        .as_array()
}

/// A step without what the comparison drops from it, so two steps with equal keys compare
/// equal.
fn step_key(step: &Value) -> String {
    let mut s = step.clone();
    let obj = s.as_object_mut().unwrap();
    obj.remove("executionOrder");
    if let Some(loc) = obj.get_mut("location").and_then(Value::as_object_mut) {
        loc.remove("message");
    }
    s.to_string()
}

/// Every step of every thread flow of every result of `doc`, in file order.
fn for_each_step(doc: &mut Value, f: &mut dyn FnMut(&mut Value)) {
    for result in results_mut(doc) {
        let Some(flows) = result.get_mut("codeFlows").and_then(Value::as_array_mut) else {
            continue;
        };
        for flow in flows {
            for thread in flow["threadFlows"].as_array_mut().unwrap() {
                for step in thread["locations"].as_array_mut().unwrap() {
                    f(step);
                }
            }
        }
    }
}

/// A SARIF file a test edits, and its contents.
struct Base {
    /// What the file is: its program.
    name: String,
    path: PathBuf,
    doc: Value,
}

impl Base {
    /// The SARIF at `path`, one of the files [`query_one`] writes, of the program `program`.
    fn new(path: &Path, program: &str) -> Self {
        Base {
            name: program.to_string(),
            path: path.to_path_buf(),
            doc: read(path),
        }
    }
}

/// The SARIF of `ties.c`.
fn base() -> Base {
    Base::new(ties(), "ties.c")
}

/// The files the tests of step properties edit: `ties.c`'s and [`one_frame_down`]'s.
fn step_bases() -> Vec<Base> {
    vec![base(), Base::new(one_frame_down(), ONE_FRAME_DOWN)]
}

/// `vertex`, a `call-arg(<id>, <formal>)...` vertex, with the next formal, where the return
/// is formal -1.
fn next_formal(vertex: &str) -> String {
    let (head, tail) = vertex
        .split_once(", ")
        .unwrap_or_else(|| panic!("{vertex} is not a call-arg vertex"));
    let (formal, rest) = tail.split_once(')').unwrap();
    let formal: i64 = formal.parse().unwrap();
    format!("{head}, {}){rest}", (formal + 1) % 3)
}

/// `s` with the instruction id of each `call-arg(<id>,` in it increased by `by`.
fn shift_call_args(s: &str, by: u64) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(at) = rest.find("call-arg(") {
        let after = at + "call-arg(".len();
        out.push_str(&rest[..after]);
        let digits: String = rest[after..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        out.push_str(&(digits.parse::<u64>().unwrap() + by).to_string());
        rest = &rest[after + digits.len()..];
    }
    out.push_str(rest);
    out
}

/// Numbers `steps` 1, 2, ... in array order.
fn renumber_steps(steps: &mut [Value]) {
    for (k, step) in steps.iter_mut().enumerate() {
        step["executionOrder"] = json!(k + 1);
    }
}

fn diff(a: &Path, b: &Path, endpoints_only: bool) -> Report {
    let opts = Options {
        limit: usize::MAX,
        mode: if endpoints_only {
            Mode::EndpointsOnly
        } else {
            Mode::Full
        },
    };
    diff_query(a, b, &opts).unwrap_or_else(|e| panic!("{e}"))
}

/// Asserts `a` and `b` are identical, with and without the endpoints rule.
fn assert_identical(a: &Path, b: &Path, what: &str) {
    for endpoints_only in [false, true] {
        let report = diff(a, b, endpoints_only);
        assert!(
            report.identical(),
            "{what} (endpoints only: {endpoints_only}):\n{}",
            report.to_text()
        );
    }
}

/// The `(count in A, count in B)` of each result one side of a report shows.
type Counts = Vec<(usize, usize)>;

/// How many differing rows `report` has, more in A then more in B, for results, then
/// notifications, then invocation statuses, then queries.
fn totals(report: &Report) -> [usize; 8] {
    [
        report.more_in_a.total(),
        report.more_in_b.total(),
        report.notifications_more_in_a.total(),
        report.notifications_more_in_b.total(),
        report.invocations_more_in_a.total(),
        report.invocations_more_in_b.total(),
        report.queries_more_in_a.total(),
        report.queries_more_in_b.total(),
    ]
}

fn counts(s: &ctadl_query_diff::Samples) -> Counts {
    s.rows.iter().map(|r| (r.count_a, r.count_b)).collect()
}

/// Asserts that `report` has `in_a` results more often in A and `in_b` more often in B, and
/// no differing notification, invocation status or query, and returns each side's counts.
fn assert_reported(report: &Report, in_a: usize, in_b: usize, what: &str) -> (Counts, Counts) {
    let text = report.to_text();
    assert_eq!(
        totals(report),
        [in_a, in_b, 0, 0, 0, 0, 0, 0],
        "{what}:\n{text}"
    );
    (counts(&report.more_in_a), counts(&report.more_in_b))
}

/// A seeded generator of permutations.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % n
    }

    /// A permutation of `0..n` that moves something when `n >= 2`: `p[j]` is the old position
    /// of what goes to `j`.
    fn permutation(&mut self, n: usize) -> Vec<usize> {
        let mut p: Vec<usize> = (0..n).collect();
        for i in (1..n).rev() {
            p.swap(i, self.below(i + 1));
        }
        if p.iter().enumerate().all(|(j, &i)| i == j) {
            p.rotate_left(1);
        }
        p
    }
}

/// How many arrays and objects of each kind a shuffle reordered.
type Reordered = BTreeMap<&'static str, usize>;

fn shuffle_array(v: Option<&mut Value>, what: &'static str, rng: &mut Rng, out: &mut Reordered) {
    let Some(a) = v.and_then(Value::as_array_mut) else {
        return;
    };
    if a.len() < 2 {
        return;
    }
    let before = serde_json::to_string(a).unwrap();
    let old = std::mem::take(a);
    *a = rng
        .permutation(old.len())
        .into_iter()
        .map(|i| old[i].clone())
        .collect();
    if serde_json::to_string(a).unwrap() != before {
        *out.entry(what).or_default() += 1;
    }
}

/// Reorders the keys of an object of arrays, and shuffles each array.
fn shuffle_object(
    v: Option<&mut Value>,
    keys: &'static str,
    values: &'static str,
    rng: &mut Rng,
    out: &mut Reordered,
) {
    let Some(obj) = v.and_then(Value::as_object_mut) else {
        return;
    };
    for value in obj.values_mut() {
        shuffle_array(Some(value), values, rng, out);
    }
    if obj.len() < 2 {
        return;
    }
    let before: Vec<String> = obj.keys().cloned().collect();
    let entries: Vec<(String, Value)> = std::mem::take(obj).into_iter().collect();
    let order = rng.permutation(entries.len());
    *obj = order
        .into_iter()
        .map(|i| entries[i].clone())
        .collect::<Map<_, _>>();
    if obj.keys().cloned().collect::<Vec<_>>() != before {
        *out.entry(keys).or_default() += 1;
    }
}

fn shuffle_location(loc: &mut Value, rng: &mut Rng, out: &mut Reordered) {
    shuffle_array(
        loc.get_mut("logicalLocations"),
        "location.logicalLocations",
        rng,
        out,
    );
}

/// Shuffles every collection of `doc` whose order SARIF gives no meaning: results, a result's
/// locations and code flows, a code flow's thread flows, a location's logical locations, a
/// step's kinds, the set- and map-valued properties, and the execution notifications. Steps
/// keep their order.
fn shuffle(doc: &mut Value, rng: &mut Rng) -> Reordered {
    let mut out = Reordered::new();
    for result in results_mut(doc) {
        if let Some(locs) = result.get_mut("locations").and_then(Value::as_array_mut) {
            for loc in locs {
                shuffle_location(loc, rng, &mut out);
            }
        }
        shuffle_array(
            result.get_mut("locations"),
            "result.locations",
            rng,
            &mut out,
        );
        if let Some(flows) = result.get_mut("codeFlows").and_then(Value::as_array_mut) {
            for flow in flows {
                if let Some(threads) = flow.get_mut("threadFlows").and_then(Value::as_array_mut) {
                    for thread in threads {
                        for step in thread["locations"].as_array_mut().unwrap() {
                            shuffle_array(step.get_mut("kinds"), "step.kinds", rng, &mut out);
                            if let Some(loc) = step.get_mut("location") {
                                shuffle_location(loc, rng, &mut out);
                            }
                        }
                    }
                }
                shuffle_array(flow.get_mut("threadFlows"), "threadFlows", rng, &mut out);
            }
        }
        shuffle_array(result.get_mut("codeFlows"), "codeFlows", rng, &mut out);
        if let Some(props) = result.get_mut("properties") {
            for key in [
                "taintLabels",
                "sinkLabels",
                "sourceFunctions",
                "sinkFunctions",
            ] {
                shuffle_array(props.get_mut(key), key, rng, &mut out);
            }
            let vertices = props.get_mut("taintVertices");
            if vertices.as_deref().is_some_and(Value::is_array) {
                shuffle_array(vertices, "taintVertices values", rng, &mut out);
            } else {
                shuffle_object(
                    vertices,
                    "taintVertices keys",
                    "taintVertices values",
                    rng,
                    &mut out,
                );
            }
            shuffle_object(
                props.get_mut("taintedFormals"),
                "taintedFormals keys",
                "taintedFormals values",
                rng,
                &mut out,
            );
        }
    }
    shuffle_array(
        Some(&mut doc["runs"][0]["results"]),
        "results",
        rng,
        &mut out,
    );
    shuffle_array(
        doc.pointer_mut("/runs/0/invocations/0/toolExecutionNotifications"),
        "notifications",
        rng,
        &mut out,
    );
    out
}

/// Writes each result's `taintVertices` in the other shape it may have: an array becomes an
/// object with one key holding it, and an object becomes the array of its values concatenated.
/// Returns how many it rewrote.
fn other_vertices_shape(doc: &mut Value) -> usize {
    let mut changed = 0;
    for result in results_mut(doc) {
        let Some(v) = result.pointer_mut("/properties/taintVertices") else {
            continue;
        };
        *v = match v.take() {
            Value::Array(xs) => json!({ "L": xs }),
            Value::Object(m) => Value::Array(
                m.into_iter()
                    .flat_map(|(_, xs)| xs.as_array().unwrap().clone())
                    .collect(),
            ),
            other => panic!("taintVertices is neither an array nor an object: {other}"),
        };
        changed += 1;
    }
    changed
}

/// Applies `f` to every `logicalLocations[].index` under `v`, and returns how many it changed.
fn map_logical_refs(v: &mut Value, f: &dyn Fn(u64) -> u64) -> usize {
    let mut changed = 0;
    match v {
        Value::Object(obj) => {
            for (key, value) in obj.iter_mut() {
                if key == "logicalLocations"
                    && let Value::Array(refs) = value
                {
                    for r in refs.iter_mut() {
                        if let Some(i) = r.get("index").and_then(Value::as_u64) {
                            changed += usize::from(f(i) != i);
                            r["index"] = json!(f(i));
                        }
                    }
                }
                changed += map_logical_refs(value, f);
            }
        }
        Value::Array(items) => {
            for item in items {
                changed += map_logical_refs(item, f);
            }
        }
        _ => {}
    }
    changed
}

fn logical_count(doc: &Value) -> u64 {
    doc["runs"][0]["logicalLocations"].as_array().unwrap().len() as u64
}

/// `v` with every logical location reference under it moved `k` entries along the table of
/// `n` entries: a value that names other functions.
fn shifted(v: &Value, k: u64, n: u64) -> Value {
    let mut v = v.clone();
    map_logical_refs(&mut v, &|i| (i + k) % n);
    v
}

/// Every location under `v`: a value holding `logicalLocations`.
fn for_each_location(v: &mut Value, f: &mut dyn FnMut(&mut Value)) {
    match v {
        Value::Object(obj) => {
            for value in obj.values_mut() {
                for_each_location(value, f);
            }
            if obj.contains_key("logicalLocations") {
                f(v);
            }
        }
        Value::Array(items) => {
            for item in items {
                for_each_location(item, f);
            }
        }
        _ => {}
    }
}

/// `doc` with a second, different element in each collection that has one, so that shuffling
/// has something to reorder at every level: each location names a second function, each
/// result has a second location, each code flow a second thread flow, each result a second
/// code flow, and each step a second kind.
fn widened(doc: &Value) -> Value {
    let mut doc = doc.clone();
    let n = logical_count(&doc);
    for result in results_mut(&mut doc) {
        for_each_location(result, &mut |loc| {
            let refs = loc["logicalLocations"].as_array_mut().unwrap();
            if let Some(i) = refs.first().and_then(|r| r["index"].as_u64()) {
                refs.push(json!({"index": (i + 1) % n}));
            }
        });
        if let Some(locs) = result.get_mut("locations").and_then(Value::as_array_mut)
            && let Some(first) = locs.first()
        {
            locs.push(shifted(first, 2, n));
        }
        if let Some(flows) = result.get_mut("codeFlows").and_then(Value::as_array_mut) {
            for flow in flows.iter_mut() {
                let threads = flow["threadFlows"].as_array_mut().unwrap();
                threads.push(shifted(&threads[0], 3, n));
                for thread in threads {
                    for step in thread["locations"].as_array_mut().unwrap() {
                        if let Some(kinds) = step.get_mut("kinds").and_then(Value::as_array_mut) {
                            let other = if kinds.contains(&json!("call")) {
                                "return"
                            } else {
                                "call"
                            };
                            kinds.push(json!(other));
                        }
                    }
                }
            }
            let first = flows[0].clone();
            flows.push(shifted(&first, 4, n));
        }
    }
    doc
}

/// The one output holds results of `C0001`, `C0003` and `C0004`, the rules the tool declares are
/// exactly those, and nothing is configured off.
#[test]
fn one_output_has_expected_rules() {
    let expected = BTreeSet::from(["C0001", "C0003", "C0004"]);
    let doc = read(&sarif());
    assert_eq!(doc["runs"].as_array().unwrap().len(), 1);
    let rules: BTreeSet<&str> = results(&doc)
        .iter()
        .map(|r| rule(r).split('.').next().unwrap())
        .collect();
    assert_eq!(rules, expected);
    let declared: BTreeSet<&str> = doc["runs"][0]["tool"]["driver"]["rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().split('.').next().unwrap())
        .collect();
    assert_eq!(declared, expected);
    assert_eq!(
        doc["runs"][0]["tool"]["driver"]["rules"]
            .as_array()
            .unwrap()
            .len(),
        expected.len()
    );
    let invocations = doc["runs"][0]["invocations"].as_array().unwrap();
    assert!(!invocations.is_empty());
    for invocation in invocations {
        assert!(
            invocation.get("ruleConfigurationOverrides").is_none(),
            "{invocation}"
        );
    }
    let flows = results(&doc).iter().filter(|r| steps(r).is_some()).count();
    assert!(flows > 0, "{flows} thread flows");
    let query = &doc["runs"][0]["properties"]["query"];
    assert_eq!(
        query["text"],
        json!(format!("query({TIES_QUERY});")),
        "{query}"
    );
    assert!(query.get("name").is_none(), "{query}");
    let fails = results(&doc)
        .iter()
        .filter(|r| r["kind"].as_str() == Some("fail"))
        .count();
    assert!(fails > 0, "{fails} fail results");
    assert_eq!(query["results"], json!(fails), "{query}");
}

/// Every sink in `ties.c` has the labels `alpha` and `zeta` on one argument, and every source
/// one of the two, so every path result carries both sink labels and one source label, and
/// each sink port is one sink, with both kinds.
#[test]
fn ties_results_carry_both_sink_labels() {
    let labels = |result: &Value, key: &str| -> Vec<String> {
        result["properties"][key]
            .as_array()
            .unwrap_or_else(|| panic!("no {key}: {result}"))
            .iter()
            .map(|l| l.as_str().unwrap().to_string())
            .collect()
    };
    let doc = read(&sarif());
    let paths: Vec<&Value> = results(&doc)
        .iter()
        .filter(|r| rule(r).starts_with("C0001"))
        .collect();
    assert!(!paths.is_empty(), "ties.c: no path results");
    for result in paths {
        assert_eq!(
            labels(result, "sinkLabels"),
            ["alpha", "zeta"],
            "ties.c: {result}"
        );
        let taint = labels(result, "taintLabels");
        assert!(
            taint == ["alpha"] || taint == ["zeta"],
            "ties.c: taintLabels {taint:?}: {result}"
        );
    }
    let sinks: Vec<&Value> = results(&doc)
        .iter()
        .filter(|r| rule(r).starts_with("C0004"))
        .collect();
    assert!(!sinks.is_empty(), "ties.c: no sink results");
    let mut ports = BTreeSet::new();
    for result in sinks {
        assert_eq!(
            labels(result, "taintLabels"),
            ["alpha", "zeta"],
            "ties.c: {result}"
        );
        assert!(
            ports.insert((
                result["locations"].to_string(),
                result["message"].to_string()
            )),
            "ties.c: two sink results on one port: {result}"
        );
    }
}

#[test]
fn self_identical() {
    let a = sarif();
    assert_identical(&a, &a, "ties.c");
}

#[test]
fn shuffled_arrays() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let Base {
        name,
        path,
        doc: base,
        ..
    } = &base();
    let what = format!("{name}: shuffled");
    let mut doc = base.clone();
    let reordered = shuffle(&mut doc, &mut rng);
    assert_changed(base, &doc, &what);
    for k in ["results", "notifications"] {
        assert!(
            reordered.contains_key(k),
            "{what}: no {k} reordered: {reordered:?}"
        );
    }
    assert!(
        [
            "taintLabels",
            "sinkLabels",
            "taintVertices keys",
            "taintVertices values"
        ]
        .iter()
        .any(|k| reordered.contains_key(k)),
        "{what}: no property was reordered: {reordered:?}"
    );
    let (_tmp, b) = write(&doc);
    assert_identical(path, &b, &what);

    // The real SARIF has one location per result, one flow and so on, so the same
    // with a second element everywhere.
    let what = format!("{name}: widened, shuffled");
    let wide = widened(base);
    let mut doc = wide.clone();
    let reordered = shuffle(&mut doc, &mut rng);
    assert_changed(&wide, &doc, &what);
    let mut expected = vec![
        "results",
        "result.locations",
        "location.logicalLocations",
        "notifications",
    ];
    expected.extend(["codeFlows", "threadFlows", "step.kinds"]);
    for k in expected {
        assert!(
            reordered.contains_key(k),
            "{what}: no {k} reordered: {reordered:?}"
        );
    }
    let (_tmp_a, a) = write(&wide);
    let (_tmp_b, b) = write(&doc);
    assert_identical(&a, &b, &what);

    // `taintVertices` in the other shape, then back, reads the same.
    let what = format!("{name}: taintVertices in the other shape");
    let mut other = base.clone();
    assert!(
        other_vertices_shape(&mut other) > 0,
        "{what}: none rewritten"
    );
    assert_changed(base, &other, &what);
    let mut back = other.clone();
    assert!(
        other_vertices_shape(&mut back) > 0,
        "{what}: none rewritten back"
    );
    assert_changed(&other, &back, &what);
    let (_tmp_o, o) = write(&other);
    let (_tmp_b, b) = write(&back);
    assert_identical(path, &o, &what);
    assert_identical(path, &b, &what);
    assert_identical(&o, &b, &what);
}

#[test]
fn renumbered_logical_locations() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let Base {
        name,
        path: a,
        doc: base,
        ..
    } = &base();
    let what = format!("{name}: logicalLocations renumbered");
    let mut doc = base.clone();
    let table = doc["runs"][0]["logicalLocations"].as_array_mut().unwrap();
    assert!(table.len() >= 2, "{what}: {} entries", table.len());
    let p = rng.permutation(table.len());
    let old = std::mem::take(table);
    *table = p.iter().map(|&i| old[i].clone()).collect();
    let mut new_of = vec![0; p.len()];
    for (j, &i) in p.iter().enumerate() {
        new_of[i] = j as u64;
    }
    let changed = map_logical_refs(&mut doc["runs"][0]["results"], &|i| new_of[i as usize]);
    assert!(changed > 0, "{what}: no reference changed");
    assert_changed(base, &doc, &what);
    let (_tmp, b) = write(&doc);
    assert_identical(a, &b, &what);
}

/// The instruction ids in the `call-arg` vertices of `doc`'s result properties.
fn call_arg_ids(doc: &Value) -> BTreeSet<u64> {
    let mut ids = BTreeSet::new();
    for result in results(doc) {
        let text = result["properties"].to_string();
        for (at, _) in text.match_indices("call-arg(") {
            let digits: String = text[at + "call-arg(".len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            ids.insert(digits.parse().unwrap());
        }
    }
    ids
}

#[test]
fn renumbered_ids() {
    let what = "ties.c: functions and instructions renumbered";
    let a = sarif();
    let b = renumbered().to_path_buf();
    let (da, db) = (read(&a), read(&b));
    assert_changed(&da["runs"][0]["results"], &db["runs"][0]["results"], what);
    let ids_a = call_arg_ids(&da);
    assert!(!ids_a.is_empty(), "{what}: no call-arg vertex");
    assert_ne!(
        ids_a,
        call_arg_ids(&db),
        "{what}: call-arg ids not renumbered"
    );
    assert_identical(&a, &b, what);
}

/// The function ids the index of the project `project` gives each function, by the
/// function's name.
fn function_ids(project: &str) -> BTreeMap<String, BTreeSet<u64>> {
    let project = AnalysisProject::try_load_name(project).unwrap();
    let id_map = ctadl_ascent::facts::IdMap::try_load(project.index_path().unwrap()).unwrap();
    let mut ids: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();
    for (id, name) in id_map.get_id_to_name_map() {
        ids.entry(name).or_default().insert(id.into());
    }
    ids
}

/// The one function id of `name` in `ids`.
fn function_id(ids: &BTreeMap<String, BTreeSet<u64>>, name: &str, what: &str) -> u64 {
    let found = ids
        .get(name)
        .unwrap_or_else(|| panic!("{what}: no id for {name}: {ids:?}"));
    assert_eq!(found.len(), 1, "{what}: {name} has ids {found:?}");
    *found.first().unwrap()
}

/// Each result's rule, location and `sourceFunctions` and `sinkFunctions`, as written, sorted.
fn result_functions(doc: &Value) -> Vec<String> {
    let mut out: Vec<String> = results(doc)
        .iter()
        .map(|r| {
            json!([
                r["ruleId"],
                r["locations"][0]["physicalLocation"],
                r["properties"].get("sourceFunctions"),
                r["properties"].get("sinkFunctions"),
            ])
            .to_string()
        })
        .collect();
    out.sort();
    out
}

/// The program of [`TWO_CALLEES`], whose one indirect call resolves to two functions, indexed
/// with the two in opposite orders of id, compares identical, and each result names the same
/// functions.
#[test]
fn renumbered_callee_ids() {
    let (alone, padded) = two_callees();
    let what = "two callees renumbered";
    let ids_a = function_ids("diff_query_two_callees_alone_proj");
    let ids_b = function_ids("diff_query_two_callees_padded_proj");
    let order = |ids| function_id(ids, "get_a", what).cmp(&function_id(ids, "get_b", what));
    assert_eq!(
        order(&ids_a),
        order(&ids_b).reverse(),
        "{what}: the callees' ids are not in opposite orders: {ids_a:?}, {ids_b:?}"
    );
    assert_ne!(order(&ids_a), std::cmp::Ordering::Equal, "{what}");

    let (a, b) = (alone.clone(), padded.clone());
    let (da, db) = (read(&a), read(&b));
    assert_changed(&da["runs"][0]["results"], &db["runs"][0]["results"], what);
    let functions = result_functions(&da);
    assert_eq!(functions, result_functions(&db), "{what}");
    assert!(
        results(&da)
            .iter()
            .any(|r| r["properties"]["sinkFunctions"] == json!(["get_a", "get_b"])),
        "{what}: no result at the call with two callees"
    );
    assert!(
        results(&da)
            .iter()
            .filter_map(steps)
            .flatten()
            .any(|s| s["properties"].get("callee").is_some()),
        "{what}: no step has a callee"
    );
    assert_identical(&a, &b, what);
}

/// Replaces the text and the arguments of every message in `doc`, and returns how many
/// messages it changed.
fn change_messages(v: &mut Value) -> usize {
    let mut changed = 0;
    match v {
        Value::Object(obj) => {
            for (key, value) in obj.iter_mut() {
                if key == "message"
                    && (value.get("text").is_some() || value.get("arguments").is_some())
                {
                    changed += 1;
                    if let Some(text) = value.get_mut("text") {
                        *text = json!(format!("edited message {changed}"));
                    }
                    if let Some(args) = value.get_mut("arguments") {
                        *args = json!([format!("edited argument {changed}")]);
                    }
                } else {
                    changed += change_messages(value);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                changed += change_messages(item);
            }
        }
        _ => {}
    }
    changed
}

#[test]
fn changed_messages() {
    let Base {
        name,
        path: a,
        doc: base,
        ..
    } = &base();
    let what = format!("{name}: messages changed");
    let mut doc = base.clone();
    let changed = change_messages(&mut doc["runs"][0]);
    assert!(
        changed >= results(base).len() + notifications(base).len(),
        "{what}: {changed} messages"
    );
    assert_changed(base, &doc, &what);
    assert_changed(
        &base["runs"][0]["invocations"],
        &doc["runs"][0]["invocations"],
        &format!("{what}, under invocations"),
    );
    let arguments = |d: &Value| -> Vec<Value> {
        notifications(d)
            .iter()
            .map(|n| n["message"]["arguments"].clone())
            .collect()
    };
    assert_ne!(
        arguments(base),
        arguments(&doc),
        "{what}: no notification's arguments changed"
    );
    let (_tmp, b) = write(&doc);
    assert_identical(a, &b, &what);
}

/// Deleting any one result is reported as that result, once more in A.
#[test]
fn deleted_result() {
    let a = sarif();
    let base = read(&a);
    for i in 0..results(&base).len() {
        let what = format!("ties.c: result {i} deleted");
        let mut doc = base.clone();
        results_mut(&mut doc).remove(i);
        let (_tmp, b) = write(&doc);
        let (in_a, _) = assert_reported(&diff(&a, &b, false), 1, 0, &what);
        assert_eq!(in_a[0].0, in_a[0].1 + 1, "{what}");
    }
}

/// Duplicating any one result is reported as that result, once more in B. A result whose
/// canonical form is unique in its file is `[A 1, B 2]`.
#[test]
fn duplicated_result() {
    let a = sarif();
    let base = read(&a);
    let mut unique = 0;
    for i in 0..results(&base).len() {
        let what = format!("ties.c: result {i} duplicated");
        let mut doc = base.clone();
        let copy = results(&doc)[i].clone();
        results_mut(&mut doc).push(copy);
        let (_tmp, b) = write(&doc);
        let (_, in_b) = assert_reported(&diff(&a, &b, false), 0, 1, &what);
        assert_eq!(in_b[0].1, in_b[0].0 + 1, "{what}");
        unique += usize::from(in_b[0] == (1, 2));
    }
    assert!(unique > 0, "ties.c: no result is unique");
}

/// Swapping the first and last steps of any thread flow is reported as that result changed.
#[test]
fn swapped_steps() {
    let Base {
        name,
        path: a,
        doc: base,
        ..
    } = &base();
    let mut swapped = 0;
    for i in 0..results(base).len() {
        let what = format!("{name}: steps of result {i} swapped");
        let mut doc = base.clone();
        let Some(steps) = steps_mut(&mut results_mut(&mut doc)[i]) else {
            continue;
        };
        let last = steps.len() - 1;
        assert_ne!(step_key(&steps[0]), step_key(&steps[last]), "{what}");
        steps.swap(0, last);
        renumber_steps(steps);
        assert_changed(base, &doc, &what);
        let (_tmp, b) = write(&doc);
        assert_reported(&diff(a, &b, false), 1, 1, &what);
        swapped += 1;
    }
    assert!(swapped > 0, "{name}: {swapped} flows");
}

/// Moving any result's first location down a line is reported as that result changed.
#[test]
fn changed_line() {
    let a = sarif();
    let base = read(&a);
    let mut moved = 0;
    for i in 0..results(&base).len() {
        let what = format!("ties.c: line of result {i} changed");
        let mut doc = base.clone();
        let result = &mut results_mut(&mut doc)[i];
        let Some(line) = result.pointer_mut("/locations/0/physicalLocation/region/startLine")
        else {
            continue;
        };
        *line = json!(line.as_u64().unwrap() + 1);
        let (_tmp, b) = write(&doc);
        assert_reported(&diff(&a, &b, false), 1, 1, &what);
        moved += 1;
    }
    assert!(moved > 0, "ties.c: no result has a physical location");
}

/// `doc` without `sinkLabels` in any result.
fn without_sink_labels(doc: &Value) -> Value {
    let mut doc = doc.clone();
    for result in results_mut(&mut doc) {
        if let Some(props) = result.get_mut("properties").and_then(Value::as_object_mut) {
            props.remove("sinkLabels");
        }
    }
    doc
}

/// Replacing one of any path result's sink labels is reported as that result removed and
/// added, with and without the endpoints rule. With `sinkLabels` removed from every result of
/// both files, the two compare identical: the label was all that changed.
#[test]
fn changed_sink_labels_reported() {
    let Base {
        name,
        path: a,
        doc: base,
        ..
    } = &base();
    let base_stripped = without_sink_labels(base);
    assert_changed(base, &base_stripped, &format!("{name}: sinkLabels removed"));
    let (_tmp_a, a_stripped) = write(&base_stripped);
    let mut replaced = 0;
    for i in 0..results(base).len() {
        if !rule(&results(base)[i]).starts_with("C0001") {
            continue;
        }
        let what = format!("{name}: a sink label of result {i} replaced");
        let mut doc = base.clone();
        let labels = results_mut(&mut doc)[i]["properties"]["sinkLabels"]
            .as_array_mut()
            .unwrap_or_else(|| panic!("{what}: no sinkLabels"));
        labels[0] = json!("omega");
        assert_changed(base, &doc, &what);
        let (_tmp, b) = write(&doc);
        for endpoints_only in [false, true] {
            let what = format!("{what} (endpoints only: {endpoints_only})");
            assert_reported(&diff(a, &b, endpoints_only), 1, 1, &what);
        }

        let what = format!("{what}, then sinkLabels removed from both");
        let (_tmp_b, b_stripped) = write(&without_sink_labels(&doc));
        assert_identical(&a_stripped, &b_stripped, &what);
        replaced += 1;
    }
    assert!(replaced > 0, "{name}: {replaced} path results");
}

/// `doc` with `edit` applied to the properties of step `s` of result `i`.
fn with_step_edit(doc: &Value, i: usize, s: usize, edit: StepEdit) -> Value {
    let mut doc = doc.clone();
    let steps = steps_mut(&mut results_mut(&mut doc)[i]).unwrap();
    edit(steps[s]["properties"].as_object_mut().unwrap());
    doc
}

/// An edit of a step's properties.
type StepEdit = fn(&mut Map<String, Value>);

/// The edits of one step property each that change what is compared, by the property each
/// needs: the formal of `taintVertex` changed, the name of `callee` changed, `summarized`
/// removed.
const STEP_EDITS: [(&str, StepEdit); 3] = [
    ("taintVertex", |p| {
        let vertex = next_formal(p["taintVertex"].as_str().unwrap());
        p.insert("taintVertex".into(), json!(vertex));
    }),
    ("callee", |p| {
        let callee = format!("{}_changed", p["callee"].as_str().unwrap());
        p.insert("callee".into(), json!(callee));
    }),
    ("summarized", |p| {
        p.remove("summarized");
    }),
];

/// Asserts that every step property was edited somewhere: `edited` counts the edits of each.
fn assert_every_property_edited(edited: &BTreeMap<&str, usize>) {
    for (key, _) in STEP_EDITS {
        assert!(
            edited.get(key).is_some_and(|&n| n > 0),
            "no step has {key}: {edited:?}"
        );
    }
}

/// With the endpoints rule, a change to a thread flow's interior steps reports nothing, and a
/// deleted result still does. A changed interior `taintVertex` or `callee`, or a removed
/// interior `summarized`, reports nothing with the rule and is reported without it; a changed
/// last-step `taintVertex` is reported with it.
///
/// The flows have at most three steps, so one interior step. Each is checked two ways:
/// replaced by another flow's differing interior step, and, in a flow lengthened to four steps
/// by inserting that other step, swapped with it.
#[test]
fn endpoints_only() {
    let mut edited = BTreeMap::new();
    for Base {
        name,
        path: a,
        doc: base,
    } in &step_bases()
    {
        let interiors: Vec<Value> = results(base)
            .iter()
            .filter_map(steps)
            .filter(|s| s.len() >= 3)
            .flat_map(|s| s[1..s.len() - 1].iter().cloned())
            .collect();
        let mut checked = 0;
        for i in 0..results(base).len() {
            if rule(&results(base)[i]) != ENDPOINTS_RULE {
                continue;
            }
            let what = format!("{name}: result {i} deleted");
            let mut doc = base.clone();
            results_mut(&mut doc).remove(i);
            let (_tmp, b) = write(&doc);
            assert_reported(&diff(a, &b, true), 1, 0, &what);

            let flow = steps(&results(base)[i]).unwrap();
            if flow.len() < 3 {
                continue;
            }
            let interior = &flow[1];
            let other = interiors
                .iter()
                .find(|s| step_key(s) != step_key(interior))
                .unwrap_or_else(|| panic!("{name}: every interior step is the same"));

            let what = format!("{name}: interior step of result {i} replaced");
            let mut doc = base.clone();
            let steps = steps_mut(&mut results_mut(&mut doc)[i]).unwrap();
            steps[1] = other.clone();
            renumber_steps(steps);
            assert_changed(base, &doc, &what);
            let (_tmp, b) = write(&doc);
            assert_reported(&diff(a, &b, false), 1, 1, &what);
            assert_identical_endpoints(a, &b, &what);

            let what = format!("{name}: interior steps of result {i} swapped");
            let mut longer = base.clone();
            let steps = steps_mut(&mut results_mut(&mut longer)[i]).unwrap();
            steps.insert(2, other.clone());
            renumber_steps(steps);
            let mut doc = longer.clone();
            let steps = steps_mut(&mut results_mut(&mut doc)[i]).unwrap();
            steps.swap(1, 2);
            renumber_steps(steps);
            assert_changed(&longer, &doc, &what);
            let (_tmp_a, la) = write(&longer);
            let (_tmp_b, lb) = write(&doc);
            assert_reported(&diff(&la, &lb, false), 1, 1, &what);
            assert_identical_endpoints(&la, &lb, &what);

            for (key, edit) in STEP_EDITS {
                if interior["properties"].get(key).is_none() {
                    continue;
                }
                let what = format!("{name}: interior {key} of result {i} edited");
                let doc = with_step_edit(base, i, 1, edit);
                assert_changed(base, &doc, &what);
                let (_tmp, b) = write(&doc);
                assert_reported(&diff(a, &b, false), 1, 1, &what);
                assert_identical_endpoints(a, &b, &what);
                *edited.entry(key).or_default() += 1;
            }

            let what = format!("{name}: last taintVertex of result {i} changed");
            let doc = with_step_edit(base, i, flow.len() - 1, STEP_EDITS[0].1);
            assert_changed(base, &doc, &what);
            let (_tmp, b) = write(&doc);
            assert_reported(&diff(a, &b, true), 1, 1, &what);
            checked += 1;
        }
        assert!(checked > 0, "{name}: {checked} flows");
    }
    assert_every_property_edited(&edited);
}

fn assert_identical_endpoints(a: &Path, b: &Path, what: &str) {
    let report = diff(a, b, true);
    assert!(
        report.identical(),
        "{what} (endpoints only):\n{}",
        report.to_text()
    );
}

/// Asserts that `report` differs in one row more in A and one more in B of the section whose
/// totals start at `at` in [`totals`], and in nothing else, and returns the two rows' counts.
fn assert_one_row_each_side(report: &Report, at: usize, what: &str) -> [(usize, usize); 2] {
    let mut expected = [0; 8];
    expected[at] = 1;
    expected[at + 1] = 1;
    assert_eq!(totals(report), expected, "{what}:\n{}", report.to_text());
    let (in_a, in_b) = match at {
        2 => (
            &report.notifications_more_in_a,
            &report.notifications_more_in_b,
        ),
        4 => (&report.invocations_more_in_a, &report.invocations_more_in_b),
        6 => (&report.queries_more_in_a, &report.queries_more_in_b),
        _ => (&report.more_in_a, &report.more_in_b),
    };
    [counts(in_a)[0], counts(in_b)[0]]
}

/// `base` with notification `j`'s level changed, and, if it has a number property, `base` with
/// the first such increased instead, each with what the edit was.
fn notification_edits(base: &Value, name: &str, j: usize) -> Vec<(String, Value)> {
    let mut edits: Vec<(String, Value)> = Vec::new();

    let mut doc = base.clone();
    let n = &mut notifications_mut(&mut doc)[j];
    let level = if n["level"] == "warning" {
        "note"
    } else {
        "warning"
    };
    n["level"] = json!(level);
    edits.push((format!("{name}: notification {j} level {level}"), doc));

    let mut doc = base.clone();
    let props = notifications_mut(&mut doc)[j]
        .get_mut("properties")
        .and_then(Value::as_object_mut);
    if let Some((key, value)) = props.and_then(|p| p.iter_mut().find(|(_, v)| v.is_u64())) {
        let what = format!("{name}: notification {j} property {key} increased");
        *value = json!(value.as_u64().unwrap() + 1);
        edits.push((what, doc));
    }
    edits
}

/// Changing any execution notification's level, or a number in its properties, is reported as
/// that notification changed. Some notifications are equal once their message is dropped, so
/// the changed one may be held more than once by A.
#[test]
fn changed_notification() {
    let a = sarif();
    let base = read(&a);
    let mut with_number = 0;
    for j in 0..notifications(&base).len() {
        let edits = notification_edits(&base, "ties.c", j);
        with_number += edits.len() - 1;
        for (what, doc) in edits {
            assert_changed(&base, &doc, &what);
            let (_tmp, b) = write(&doc);
            for endpoints_only in [false, true] {
                let [in_a, in_b] =
                    assert_one_row_each_side(&diff(&a, &b, endpoints_only), 2, &what);
                assert_eq!(in_a.0, in_a.1 + 1, "{what}");
                assert_eq!(in_b.1, in_b.0 + 1, "{what}");
            }
        }
    }
    assert!(
        with_number > 0,
        "ties.c: no notification has a number property"
    );
}

/// Edits of the invocation that change its status: `executionSuccessful` or `exitCode`
/// changed, or `exitCode` removed.
const STATUS_EDITS: [(&str, fn(&mut Map<String, Value>)); 3] = [
    ("executionSuccessful false", |inv| {
        inv.insert("executionSuccessful".into(), json!(false));
    }),
    ("exitCode 1", |inv| {
        inv.insert("exitCode".into(), json!(1));
    }),
    ("exitCode removed", |inv| {
        inv.remove("exitCode");
    }),
];

/// Changing the invocation's `executionSuccessful` or `exitCode`, or removing `exitCode`, is
/// reported as that status changed.
#[test]
fn changed_status() {
    let a = sarif();
    let base = read(&a);
    for (edit, f) in STATUS_EDITS {
        let what = format!("ties.c: {edit}");
        let mut doc = base.clone();
        f(doc["runs"][0]["invocations"][0].as_object_mut().unwrap());
        assert_changed(&base, &doc, &what);
        let (_tmp, b) = write(&doc);
        for endpoints_only in [false, true] {
            let rows = assert_one_row_each_side(&diff(&a, &b, endpoints_only), 4, &what);
            assert_eq!(rows, [(1, 0), (0, 1)], "{what}");
        }
    }
}

/// Edits of the run's recorded query: its `text` changed, a `name` given, or the whole of it
/// removed.
const QUERY_EDITS: [(&str, fn(&mut Map<String, Value>)); 3] = [
    ("query text changed", |run| {
        run["properties"]["query"]["text"] = json!("query(source -> sink);");
    }),
    ("query name given", |run| {
        run["properties"]["query"]["name"] = json!("renamed");
    }),
    ("query removed", |run| {
        run["properties"]
            .as_object_mut()
            .expect("the run's properties")
            .remove("query")
            .expect("the run's query");
    }),
];

/// Each edit of [`QUERY_EDITS`] is reported as the query changed, in every mode; changing only
/// the recorded number of results is not reported at all.
#[test]
fn changed_query() {
    let a = sarif();
    let base = read(&a);
    for (edit, f) in QUERY_EDITS {
        let what = format!("ties.c: {edit}");
        let mut doc = base.clone();
        f(doc["runs"][0].as_object_mut().unwrap());
        assert_changed(&base, &doc, &what);
        let (_tmp, b) = write(&doc);
        let removed = doc["runs"][0]["properties"].get("query").is_none();
        let reports = [diff(&a, &b, false), diff(&a, &b, true), diff_pairs(&a, &b)];
        for report in &reports {
            if removed {
                let text = report.to_text();
                assert_eq!(totals(report), [0, 0, 0, 0, 0, 0, 1, 0], "{what}:\n{text}");
                assert_eq!(counts(&report.queries_more_in_a), [(1, 0)], "{what}");
                assert_eq!((report.queries_a, report.queries_b), (1, 0), "{what}");
            } else {
                let rows = assert_one_row_each_side(report, 6, &what);
                assert_eq!(rows, [(1, 0), (0, 1)], "{what}");
            }
        }
    }

    let what = "ties.c: query results changed";
    let mut doc = base.clone();
    let recorded = &mut doc["runs"][0]["properties"]["query"]["results"];
    *recorded = json!(recorded.as_u64().expect("a count of results") + 1);
    assert_changed(&base, &doc, what);
    let (_tmp, b) = write(&doc);
    assert_identical(&a, &b, what);
    let report = diff_pairs(&a, &b);
    assert!(report.identical(), "{what}:\n{}", report.to_text());
}

/// Changing the formal of a flow's first `taintVertex` or the name of its first `callee`, or
/// removing its first `summarized`, is reported as that result changed, and with the endpoints
/// rule too when that step is the flow's first or last; renumbering the instruction ids in the
/// step properties reports nothing.
#[test]
fn changed_step_property() {
    let mut edited = BTreeMap::new();
    for Base {
        name,
        path: a,
        doc: base,
    } in &step_bases()
    {
        let mut checked = 0;
        for i in 0..results(base).len() {
            let Some(flow) = steps(&results(base)[i]) else {
                continue;
            };
            for (key, edit) in STEP_EDITS {
                let Some(s) = flow
                    .iter()
                    .position(|step| step["properties"].get(key).is_some())
                else {
                    continue;
                };
                let what = format!("{name}: {key} of step {s} of result {i} edited");
                let doc = with_step_edit(base, i, s, edit);
                assert_changed(base, &doc, &what);
                let (_tmp, b) = write(&doc);
                assert_reported(&diff(a, &b, false), 1, 1, &what);
                if s == 0 || s == flow.len() - 1 {
                    assert_reported(&diff(a, &b, true), 1, 1, &what);
                } else {
                    assert_identical_endpoints(a, &b, &what);
                }
                *edited.entry(key).or_default() += 1;
            }
            checked += 1;
        }
        assert!(checked > 0, "{name}: {checked} flows");

        let what = format!("{name}: instruction ids in step properties renumbered");
        let mut doc = base.clone();
        for_each_step(&mut doc, &mut |step| {
            if let Some(props) = step.get_mut("properties").and_then(Value::as_object_mut) {
                for value in props.values_mut() {
                    if let Some(s) = value.as_str() {
                        *value = json!(shift_call_args(s, 7));
                    }
                }
            }
        });
        assert_changed(base, &doc, &what);
        let (_tmp, b) = write(&doc);
        assert_identical(a, &b, &what);
    }
    assert_every_property_edited(&edited);
}

/// The rule of the results that, of kind `fail` or with no kind, are path results.
const PATH_RULE: &str = "C0001.tainted-path";

fn is_path_result(result: &Value) -> bool {
    result["ruleId"] == PATH_RULE
        && matches!(
            result.get("kind").and_then(Value::as_str),
            None | Some("fail")
        )
}

/// A label pair, taint label first; `None` is no label.
type Pairs = BTreeSet<(Option<String>, Option<String>)>;

/// The label pairs `doc`'s path results witness: over every run, each path result's
/// `taintLabels` × `sinkLabels`, read from the JSON as written, an absent or empty list being
/// the one element `None`.
fn wit(doc: &Value) -> Pairs {
    let labels = |result: &Value, key: &str| -> Vec<Option<String>> {
        let given: Vec<Option<String>> = result["properties"]
            .get(key)
            .map(|v| {
                v.as_array()
                    .unwrap_or_else(|| panic!("{key} is not an array: {result}"))
                    .iter()
                    .map(|l| Some(l.as_str().unwrap().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        if given.is_empty() { vec![None] } else { given }
    };
    let mut pairs = Pairs::new();
    for run in doc["runs"].as_array().unwrap() {
        for result in run["results"].as_array().into_iter().flatten() {
            if !is_path_result(result) {
                continue;
            }
            for taint in labels(result, "taintLabels") {
                for sink in labels(result, "sinkLabels") {
                    pairs.insert((taint.clone(), sink));
                }
            }
        }
    }
    pairs
}

/// The indices of `doc`'s path results.
fn path_results(doc: &Value) -> Vec<usize> {
    (0..results(doc).len())
        .filter(|&i| is_path_result(&results(doc)[i]))
        .collect()
}

/// [`wit`] of `base`, asserted not to be empty.
fn base_wit(base: &Base) -> Pairs {
    let pairs = wit(&base.doc);
    assert!(!pairs.is_empty(), "{}: no label pairs", base.name);
    pairs
}

fn try_diff_pairs(a: &Path, b: &Path) -> Result<Report, ctadl_query_diff::Error> {
    let opts = Options {
        limit: usize::MAX,
        mode: Mode::LabelPairs,
    };
    diff_query(a, b, &opts)
}

/// `a` and `b` compared by the label pairs of their path results.
fn diff_pairs(a: &Path, b: &Path) -> Report {
    try_diff_pairs(a, b).unwrap_or_else(|e| panic!("{e}"))
}

/// `pairs` as the label-pair comparison prints them, in order.
fn pair_rows<'p>(
    pairs: impl IntoIterator<Item = &'p (Option<String>, Option<String>)>,
) -> Vec<String> {
    pairs
        .into_iter()
        .map(|(taint, sink)| {
            format!(
                r#"{{"taintLabel":{},"sinkLabel":{}}}"#,
                json!(taint),
                json!(sink)
            )
        })
        .collect()
}

/// Asserts that `report`, of a file witnessing `wit_a` against one witnessing `wit_b`, shows
/// exactly the pairs in one and not the other, and that nothing else differs.
fn assert_pairs_reported(report: &Report, wit_a: &Pairs, wit_b: &Pairs, what: &str) {
    let text = report.to_text();
    assert_eq!(totals(report), [0; 8], "{what}:\n{text}");
    let pairs = report
        .label_pairs
        .as_ref()
        .unwrap_or_else(|| panic!("{what}: no label pairs:\n{text}"));
    assert_eq!(
        (pairs.pairs_a, pairs.pairs_b),
        (wit_a.len(), wit_b.len()),
        "{what}:\n{text}"
    );
    for (side, samples, expected) in [
        ("A", &pairs.only_in_a, wit_a.difference(wit_b)),
        ("B", &pairs.only_in_b, wit_b.difference(wit_a)),
    ] {
        let rows: Vec<String> = samples.rows.iter().map(|s| s.row.clone()).collect();
        assert_eq!(rows, pair_rows(expected), "{what}: only in {side}:\n{text}");
        assert_eq!(samples.not_shown, 0, "{what}:\n{text}");
    }
}

/// Asserts that the label-pair comparison of `a` and `b`, two files each witnessing `wit`,
/// reports nothing.
fn assert_pairs_identical(a: &Path, b: &Path, wit: &Pairs, what: &str) {
    let report = diff_pairs(a, b);
    assert!(report.identical(), "{what}:\n{}", report.to_text());
    assert_pairs_reported(&report, wit, wit, what);
}

#[test]
fn label_pairs_self_identical() {
    let base = base();
    let pairs = base_wit(&base);
    assert_pairs_identical(&base.path, &base.path, &pairs, &base.name);
}

#[test]
fn label_pairs_shuffled_arrays() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let base = base();
    let pairs = base_wit(&base);
    let what = format!("{}: shuffled", base.name);
    let mut doc = base.doc.clone();
    let reordered = shuffle(&mut doc, &mut rng);
    assert_changed(&base.doc, &doc, &what);
    assert!(
        reordered.contains_key("results"),
        "{what}: no results reordered: {reordered:?}"
    );
    assert!(
        reordered.contains_key("sinkLabels"),
        "{what}: no sinkLabels reordered: {reordered:?}"
    );
    assert_eq!(wit(&doc), pairs, "{what}");
    let (_tmp, b) = write(&doc);
    assert_pairs_identical(&base.path, &b, &pairs, &what);
}

/// Duplicating any path result, whose pairs its copy witnesses, reports nothing; the full
/// comparison reports the copy.
#[test]
fn label_pairs_duplicated_path_result() {
    let base = base();
    let pairs = base_wit(&base);
    let paths = path_results(&base.doc);
    assert!(!paths.is_empty(), "{}", base.name);
    for i in paths {
        let what = format!("{}: path result {i} duplicated", base.name);
        let mut doc = base.doc.clone();
        let copy = results(&doc)[i].clone();
        results_mut(&mut doc).push(copy);
        assert_eq!(wit(&doc), pairs, "{what}");
        let (_tmp, b) = write(&doc);
        assert_pairs_identical(&base.path, &b, &pairs, &what);
        assert_reported(&diff(&base.path, &b, false), 0, 1, &what);
    }
}

/// Deleting a path result whose pairs the others witness reports nothing; the full comparison
/// reports it.
#[test]
fn label_pairs_deleted_path_result() {
    let base = base();
    let pairs = base_wit(&base);
    let mut covered = 0;
    for i in path_results(&base.doc) {
        let what = format!("{}: path result {i} deleted", base.name);
        let mut doc = base.doc.clone();
        results_mut(&mut doc).remove(i);
        if wit(&doc) != pairs {
            continue;
        }
        let (_tmp, b) = write(&doc);
        assert_pairs_identical(&base.path, &b, &pairs, &what);
        assert_reported(&diff(&base.path, &b, false), 1, 0, &what);
        covered += 1;
    }
    assert!(
        covered > 0,
        "{}: {covered} path results whose pairs others witness",
        base.name
    );
}

/// Swapping the first and last steps of a path result, or moving its location or a step's
/// down a line, reports nothing; the full comparison reports the result changed.
#[test]
fn label_pairs_changed_step_or_line() {
    let base = base();
    let pairs = base_wit(&base);
    let mut edits: Vec<(String, Value)> = Vec::new();
    for i in path_results(&base.doc) {
        let mut doc = base.doc.clone();
        let steps = steps_mut(&mut results_mut(&mut doc)[i])
            .unwrap_or_else(|| panic!("{}: path result {i} has no steps", base.name));
        let last = steps.len() - 1;
        assert_ne!(
            step_key(&steps[0]),
            step_key(&steps[last]),
            "{}: result {i}",
            base.name
        );
        steps.swap(0, last);
        renumber_steps(steps);
        edits.push((format!("{}: steps of result {i} swapped", base.name), doc));

        for (at, pointer) in [
            (
                "location",
                "/locations/0/physicalLocation/region/startLine".to_string(),
            ),
            (
                "last step",
                format!(
                    "/codeFlows/0/threadFlows/0/locations/{last}/location/physicalLocation/region/startLine"
                ),
            ),
        ] {
            let mut doc = base.doc.clone();
            let Some(line) = results_mut(&mut doc)[i].pointer_mut(&pointer) else {
                continue;
            };
            *line = json!(line.as_u64().unwrap() + 1);
            edits.push((
                format!("{}: line of {at} of result {i} changed", base.name),
                doc,
            ));
        }
    }
    // Each path result has a swap and at least one changed line.
    assert!(
        edits.len() >= 2 * path_results(&base.doc).len(),
        "{}: {} edits",
        base.name,
        edits.len()
    );
    assert!(!edits.is_empty(), "{}", base.name);
    for (what, doc) in edits {
        assert_changed(&base.doc, &doc, &what);
        assert_eq!(wit(&doc), pairs, "{what}");
        let (_tmp, b) = write(&doc);
        assert_pairs_identical(&base.path, &b, &pairs, &what);
        assert_reported(&diff(&base.path, &b, false), 1, 1, &what);
    }
}

/// `doc` with the first of `key`, `sinkLabels` or `taintLabels`, of result `i` replaced by
/// `omega`.
fn replace_first_label(doc: &mut Value, i: usize, key: &str, what: &str) {
    let labels = results_mut(doc)[i]["properties"][key]
        .as_array_mut()
        .unwrap_or_else(|| panic!("{what}: no {key}"));
    assert!(!labels.is_empty(), "{what}: no {key}");
    labels[0] = json!("omega");
}

/// Replacing one sink label of any path result with `omega`, and then one of its source labels
/// too, is reported as exactly the pairs that changed, and nothing else. Every pair of the
/// fixture is witnessed by several path results, so an edit of one only adds pairs; the same
/// edits in every path result at once also remove some.
#[test]
fn label_pairs_changed_labels() {
    let base = base();
    let pairs = base_wit(&base);
    let paths = path_results(&base.doc);
    assert!(!paths.is_empty(), "{}", base.name);
    let check = |doc: &Value, what: &str| -> Pairs {
        assert_changed(&base.doc, doc, what);
        let after = wit(doc);
        assert!(
            after.difference(&pairs).next().is_some(),
            "{what}: no pair added"
        );
        let (_tmp, b) = write(doc);
        assert_pairs_reported(&diff_pairs(&base.path, &b), &pairs, &after, what);
        after
    };
    for &i in &paths {
        let mut doc = base.doc.clone();
        for key in ["sinkLabels", "taintLabels"] {
            let what = format!("{}: {key} of path result {i} replaced", base.name);
            replace_first_label(&mut doc, i, key, &what);
            check(&doc, &what);
        }
    }
    let mut doc = base.doc.clone();
    for key in ["sinkLabels", "taintLabels"] {
        let what = format!("{}: {key} of every path result replaced", base.name);
        for &i in &paths {
            replace_first_label(&mut doc, i, key, &what);
        }
        let after = check(&doc, &what);
        assert!(
            pairs.difference(&after).next().is_some(),
            "{what}: no pair removed"
        );
    }
}

/// A changed notification, a changed status, a changed query and a deleted result that is not a
/// path result are reported as the full comparison reports them, which counts the path results
/// among the results, and no label pair differs.
#[test]
fn label_pairs_rest_as_full() {
    let base = base();
    let pairs = base_wit(&base);
    let mut edits: Vec<(String, Value)> = Vec::new();
    for j in 0..notifications(&base.doc).len() {
        edits.extend(notification_edits(&base.doc, &base.name, j));
    }
    for (edit, f) in STATUS_EDITS {
        let mut doc = base.doc.clone();
        f(doc["runs"][0]["invocations"][0].as_object_mut().unwrap());
        edits.push((format!("{}: {edit}", base.name), doc));
    }
    for (edit, f) in QUERY_EDITS {
        let mut doc = base.doc.clone();
        f(doc["runs"][0].as_object_mut().unwrap());
        edits.push((format!("{}: {edit}", base.name), doc));
    }
    let mut deleted = 0;
    for i in 0..results(&base.doc).len() {
        if is_path_result(&results(&base.doc)[i]) {
            continue;
        }
        let mut doc = base.doc.clone();
        results_mut(&mut doc).remove(i);
        edits.push((format!("{}: result {i} deleted", base.name), doc));
        deleted += 1;
    }
    assert!(deleted > 0, "{}: every result is a path result", base.name);
    let paths = path_results(&base.doc).len();
    for (what, doc) in edits {
        assert_changed(&base.doc, &doc, &what);
        assert_eq!(wit(&doc), pairs, "{what}");
        let (_tmp, b) = write(&doc);
        let report = diff_pairs(&base.path, &b);
        let full = diff(&base.path, &b, false);
        assert!(!full.identical(), "{what}");
        assert!(!report.identical(), "{what}");
        let none_differ = LabelPairs {
            pairs_a: pairs.len(),
            pairs_b: pairs.len(),
            only_in_a: Samples::default(),
            only_in_b: Samples::default(),
        };
        assert_eq!(report.label_pairs, Some(none_differ), "{what}");
        assert_eq!(
            (report.results_a + paths, report.results_b + paths),
            (full.results_a, full.results_b),
            "{what}"
        );
        let rest = Report {
            results_a: full.results_a,
            results_b: full.results_b,
            label_pairs: None,
            ..report
        };
        assert_eq!(rest, full, "{what}");
    }
}

/// A file whose path results have no `sinkLabels` is no error, as A or as B: each of its path
/// results pairs its source labels with no label.
#[test]
fn label_pairs_missing_sink_labels_is_none() {
    let base = base();
    let pairs = base_wit(&base);
    let doc = without_sink_labels(&base.doc);
    let (_tmp, b) = write(&doc);
    assert_changed(
        &base.doc,
        &doc,
        &format!("{}: sinkLabels removed", base.name),
    );
    let after = wit(&doc);
    assert!(
        !after.is_empty() && after.iter().all(|(_, sink)| sink.is_none()),
        "{}: {after:?}",
        base.name
    );
    for (side, x, y, wit_x, wit_y) in [
        ("A", &b, &base.path, &after, &pairs),
        ("B", &base.path, &b, &pairs, &after),
    ] {
        let what = format!("{}: sinkLabels removed, as {side}", base.name);
        assert_pairs_reported(&diff_pairs(x, y), wit_x, wit_y, &what);
    }
}
