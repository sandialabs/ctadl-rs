//! What `ctadl query` writes on each step of a code flow: `taintVertex` on every step, and
//! `callee` or `summarized` on every step but a source or sink step.
//!
//! Each test queries a `.tnt` fixture under `tests/tnt`, or a program written inline, and reads
//! the steps of its flows. A `.tnt` `source(...)` statement is anchored at no call, so it gives
//! no source step; the source steps these tests see are at a source on a formal, or on a global.

use std::path::Path;

use ctadl_ascent::project::ArtifactLanguage;
use serde_json::Value;

use crate::common::{self, label_properties_problem, step_properties_problem, tnt_fixture};

/// The SARIF `ctadl query` writes for the fixture `tests/tnt/<fixture>`, imported
/// and indexed under names made from `name`, which no other test in this binary uses. The query
/// asks for a path to each sink a source reaches: the tests pick a result by its sink.
fn query_fixture(fixture: &str, name: &str) -> Value {
    query_tnt(&tnt_fixture(fixture), name)
}

/// [`query_fixture`] for the program in the file `tnt`.
fn query_tnt(tnt: &Path, name: &str) -> Value {
    let project = common::indexed_project(
        &format!("step_props_{name}"),
        ArtifactLanguage::Flowy,
        tnt,
        &[],
    );
    let out = tempfile::tempdir().unwrap();
    common::query_form(
        &project,
        &[],
        "source -> each sink",
        &out.path().join("out.sarif"),
    )
    .1
}

/// The `C0001` path results of `doc`.
fn path_results(doc: &Value) -> Vec<&Value> {
    doc["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| {
            r["ruleId"]
                .as_str()
                .is_some_and(|id| id.starts_with("C0001"))
        })
        .collect()
}

/// The steps of a path result's one code flow.
fn steps(result: &Value) -> &Vec<Value> {
    let flows = result["codeFlows"].as_array().unwrap();
    assert_eq!(flows.len(), 1, "a path result has one code flow: {result}");
    flows[0]["threadFlows"][0]["locations"].as_array().unwrap()
}

/// A path result's `sinkFunctions`.
fn sink_functions(result: &Value) -> Vec<&str> {
    result["properties"]["sinkFunctions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect()
}

/// The one path result whose `sinkFunctions` is `functions`.
fn result_with_sinks<'a>(doc: &'a Value, functions: &[&str]) -> &'a Value {
    let found: Vec<_> = path_results(doc)
        .into_iter()
        .filter(|r| sink_functions(r) == functions)
        .collect();
    assert_eq!(
        found.len(),
        1,
        "expected one path result with sinkFunctions {functions:?}: {doc}"
    );
    found[0]
}

fn message(step: &Value) -> &str {
    step["location"]["message"]["text"].as_str().unwrap()
}

fn line(step: &Value) -> u64 {
    step["location"]["physicalLocation"]["region"]["startLine"]
        .as_u64()
        .unwrap()
}

fn props(step: &Value) -> &serde_json::Map<String, Value> {
    step["properties"].as_object().unwrap()
}

/// The indirect call in `main` (`r = f(im, h)`) resolves to `get_a` and `get_b`; the flow into
/// each target's sink enters one of them there. Its step names that one, in `callee` and in
/// its message.
#[test]
fn call_step_names_the_function_entered() {
    let doc = query_fixture("funcptr_two_targets.tnt", "funcptr_two_targets");
    for (sink, entered) in [("sink_a", "get_a"), ("sink_b", "get_b")] {
        let result = result_with_sinks(&doc, &[sink]);
        let at_call: Vec<_> = steps(result).iter().filter(|s| line(s) == 45).collect();
        assert_eq!(at_call.len(), 1, "one step at the indirect call: {result}");
        let step = at_call[0];
        assert_eq!(props(step)["callee"], entered, "{step}");
        assert!(!props(step).contains_key("summarized"), "{step}");
        assert!(message(step).ends_with(&format!(" in {entered}")), "{step}");
    }
}

/// `src` returns a source-tainted value to `main` at each of two calls. The step at each call is
/// the return's: `callee` is `src`, the function returned from, and the message names `main`,
/// the one returned into.
#[test]
fn return_step_names_the_function_returned_from() {
    let doc = query_fixture("callsite_paths.tnt", "callsite_paths");
    let results = path_results(&doc);
    assert_eq!(results.len(), 2, "{doc}");
    let mut lines = Vec::new();
    for result in results {
        let returns: Vec<_> = steps(result)
            .iter()
            .filter(|s| s["kinds"] == serde_json::json!(["return"]))
            .collect();
        assert_eq!(returns.len(), 1, "one return step: {result}");
        let step = returns[0];
        assert_eq!(props(step)["callee"], "src", "{step}");
        assert!(!props(step).contains_key("summarized"), "{step}");
        assert!(message(step).ends_with(" in main"), "{step}");
        lines.push(line(step));
    }
    lines.sort_unstable();
    assert_eq!(lines, [35, 37]);
}

/// `A(x, y)` carries `x.bar` to `y.foo` by its summary, and the flow does not enter `A`. Its one
/// step, at that call, is summarized and names no callee.
#[test]
fn summarized_step_between_arguments() {
    let doc = query_fixture("ex4.tnt", "ex4");
    let results = path_results(&doc);
    assert_eq!(results.len(), 1, "{doc}");
    let steps = steps(results[0]);
    assert_eq!(steps.len(), 1, "one step, at the call to A: {doc}");
    let step = &steps[0];
    assert_eq!(line(step), 4, "{step}");
    assert_eq!(
        props(step).get("summarized"),
        Some(&Value::Bool(true)),
        "{step}"
    );
    assert!(!props(step).contains_key("callee"), "{step}");
    assert!(message(step).ends_with(" in A"), "{step}");
}

/// `put(x)` writes its argument to the global `g`, which the caller reads after the call. The
/// flow crosses the call into the global without entering `put`, so its step there is
/// summarized and names no callee.
#[test]
fn summarized_step_into_global() {
    let doc = query_fixture("step_props_global.tnt", "global");
    let result = result_with_sinks(&doc, &["snk"]);
    let at_call: Vec<_> = steps(result).iter().filter(|s| line(s) == 22).collect();
    assert_eq!(at_call.len(), 1, "one step at the call to put: {result}");
    let step = at_call[0];
    assert_eq!(
        props(step).get("summarized"),
        Some(&Value::Bool(true)),
        "{step}"
    );
    assert!(!props(step).contains_key("callee"), "{step}");
    assert!(message(step).ends_with(" in put"), "{step}");
}

/// The sink on the formal `h` of both `get_a` and `get_b` is anchored at the indirect call that
/// resolves to the two. Its step has `taintVertex` only, its message names the callee first by
/// name, and its result lists both callees. The flows into `sink_a` and `sink_b` still enter one
/// target each.
#[test]
fn endpoint_step_at_two_callees() {
    let doc = query_fixture("step_props_two_callees.tnt", "two_callees");
    let result = result_with_sinks(&doc, &["get_a", "get_b"]);
    let sink = steps(result).last().unwrap();
    assert!(message(sink).starts_with("sink "), "{sink}");
    assert!(message(sink).ends_with(" in get_a"), "{sink}");
    assert_eq!(
        props(sink).keys().collect::<Vec<_>>(),
        ["taintVertex"],
        "{sink}"
    );
    for (sink, entered) in [("sink_a", "get_a"), ("sink_b", "get_b")] {
        let result = result_with_sinks(&doc, &[sink]);
        assert!(
            steps(result)
                .iter()
                .any(|s| props(s).get("callee") == Some(&Value::from(entered))),
            "the flow into {sink} enters {entered}: {result}"
        );
    }
}

/// The checks every query in this binary runs report a step that says the wrong thing and a
/// path result whose labels are wrong, and nothing on a file as `ctadl query` wrote it.
#[test]
fn check_rejects_a_bad_step() {
    let doc = query_fixture("step_props_two_callees.tnt", "two_callees_check");
    assert_eq!(step_properties_problem(&doc), None);

    // The first step with `callee`, and the first sink step, as JSON pointers.
    let mut call_step = None;
    let mut sink_step = None;
    for (n, result) in doc["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let Some(steps) = result.pointer("/codeFlows/0/threadFlows/0/locations") else {
            continue;
        };
        for (s, step) in steps.as_array().unwrap().iter().enumerate() {
            let at = format!("/runs/0/results/{n}/codeFlows/0/threadFlows/0/locations/{s}");
            if call_step.is_none() && props(step).contains_key("callee") {
                call_step = Some(at.clone());
            }
            if sink_step.is_none() && message(step).starts_with("sink ") {
                sink_step = Some(at);
            }
        }
    }
    let (call_step, sink_step) = (call_step.unwrap(), sink_step.unwrap());

    let edits: [(&str, Box<dyn Fn(&mut Value)>); 4] = [
        (
            "a call step given summarized too",
            Box::new(|d: &mut Value| {
                d.pointer_mut(&format!("{call_step}/properties"))
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("summarized".into(), Value::Bool(true));
            }),
        ),
        (
            "a call step with its callee removed",
            Box::new(|d: &mut Value| {
                d.pointer_mut(&format!("{call_step}/properties"))
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove("callee");
            }),
        ),
        (
            "a sink step given a callee",
            Box::new(|d: &mut Value| {
                d.pointer_mut(&format!("{sink_step}/properties"))
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("callee".into(), Value::from("get_a"));
            }),
        ),
        (
            "a step whose taintVertex is changed",
            Box::new(|d: &mut Value| {
                *d.pointer_mut(&format!("{call_step}/properties/taintVertex"))
                    .unwrap() = Value::from("call-arg(0, 0)");
            }),
        ),
    ];
    for (what, edit) in edits {
        let mut edited = doc.clone();
        edit(&mut edited);
        assert_ne!(edited, doc, "{what}: the edit changed nothing");
        assert!(
            step_properties_problem(&edited).is_some(),
            "{what}: not reported"
        );
    }

    // The labels of the first path result, the rule's `fail`, and of the first source result.
    assert_eq!(label_properties_problem(&doc), None);
    let first = |is: &dyn Fn(&Value) -> bool| {
        doc["runs"][0]["results"]
            .as_array()
            .unwrap()
            .iter()
            .position(is)
            .unwrap()
    };
    let n = first(&|r| {
        r["ruleId"]
            .as_str()
            .is_some_and(|id| id.starts_with("C0001"))
            && r["kind"] == "fail"
    });
    let source = first(&|r| {
        r["ruleId"]
            .as_str()
            .is_some_and(|id| id.starts_with("C0003"))
    });
    let result_props = format!("/runs/0/results/{n}/properties");
    let source_props = format!("/runs/0/results/{source}/properties");
    let vertices = doc
        .pointer(&format!("{result_props}/taintVertices"))
        .and_then(Value::as_array)
        .unwrap()
        .clone();
    assert!(!vertices.is_empty(), "the path result has no taintVertices");

    let accepted_edits: [(&str, Box<dyn Fn(&mut Value)>); 2] = [
        (
            "a result whose sinkLabels is empty",
            Box::new(|d: &mut Value| {
                *d.pointer_mut(&format!("{result_props}/sinkLabels"))
                    .unwrap() = serde_json::json!([]);
            }),
        ),
        (
            "a source result whose taintLabels is empty",
            Box::new(|d: &mut Value| {
                *d.pointer_mut(&format!("{source_props}/taintLabels"))
                    .unwrap() = serde_json::json!([]);
            }),
        ),
    ];
    for (what, edit) in accepted_edits {
        let mut edited = doc.clone();
        edit(&mut edited);
        assert_ne!(edited, doc, "{what}: the edit changed nothing");
        assert_eq!(label_properties_problem(&edited), None, "{what}: reported");
    }

    let label_edits: [(&str, Box<dyn Fn(&mut Value)>); 8] = [
        (
            "a result with its sinkLabels removed",
            Box::new(|d: &mut Value| {
                d.pointer_mut(&result_props)
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove("sinkLabels");
            }),
        ),
        (
            "a result whose sinkLabels is unsorted",
            Box::new(|d: &mut Value| {
                *d.pointer_mut(&format!("{result_props}/sinkLabels"))
                    .unwrap() = serde_json::json!(["Width", "Height"]);
            }),
        ),
        (
            "a result whose taintLabels repeats a label",
            Box::new(|d: &mut Value| {
                *d.pointer_mut(&format!("{result_props}/taintLabels"))
                    .unwrap() = serde_json::json!(["Height", "Height"]);
            }),
        ),
        (
            "a result whose taintVertices is an object",
            Box::new(|d: &mut Value| {
                *d.pointer_mut(&format!("{result_props}/taintVertices"))
                    .unwrap() = serde_json::json!({ "Height": vertices.clone() });
            }),
        ),
        (
            "a result whose taintVertices is unsorted",
            Box::new(|d: &mut Value| {
                // `~` sorts after every vertex text.
                let mut unsorted = vertices.clone();
                unsorted.push(Value::from("~"));
                unsorted.reverse();
                *d.pointer_mut(&format!("{result_props}/taintVertices"))
                    .unwrap() = Value::Array(unsorted);
            }),
        ),
        (
            "a source result with its taintLabels removed",
            Box::new(|d: &mut Value| {
                d.pointer_mut(&source_props)
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove("taintLabels");
            }),
        ),
        (
            "a result with its source removed",
            Box::new(|d: &mut Value| {
                d.pointer_mut(&result_props)
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove("source");
            }),
        ),
        (
            "a result whose sink owner is changed",
            Box::new(|d: &mut Value| {
                *d.pointer_mut(&format!("{result_props}/sink/owner"))
                    .unwrap() = Value::from("function elsewhere");
            }),
        ),
    ];
    for (what, edit) in label_edits {
        let mut edited = doc.clone();
        edit(&mut edited);
        assert_ne!(edited, doc, "{what}: the edit changed nothing");
        assert!(
            label_properties_problem(&edited).is_some(),
            "{what}: not reported"
        );
    }
}

/// A source on the global `g` and a sink on the global `h`. `copy` moves `g` into `h`: a flow
/// between two globals, which is an edge of the global frame and of no function, so no function
/// takes the taint out of `g` or puts it into `h`, and no call carries it. The path writes no
/// step. It is still reported: a `fail` result with no code flow, located at its sink by name,
/// counted by `CTADL0103`, and no `open` result says no flow was found.
///
/// The program is written here rather than under `tests/tnt`, whose every file is also a program
/// of the reference parity corpus.
#[test]
fn a_path_with_no_location_is_reported() {
    const PROGRAM: &str = "\
var g;
var h;

def copy() {
start:
  x = g.deref;
  h.deref = x;
  return;
}
";
    let doc = query_program(
        PROGRAM,
        r#"source(G::self.deref, kind = "Secret") :- global(G, name = "g");
sink(H::self.deref, kind = "Secret") :- global(H, name = "h");"#,
        "no_location",
    );
    let results = path_results(&doc);
    assert_eq!(results.len(), 1, "{doc}");
    let result = results[0];
    assert_eq!(result["kind"], "fail", "{result}");
    assert!(result.get("codeFlows").is_none(), "{result}");
    assert!(
        result.pointer("/locations/0/logicalLocations/0").is_some(),
        "{result}"
    );
    assert_eq!(
        result["properties"]["sink"]["taintVertex"], "$h.deref",
        "{result}"
    );
    let counted: Vec<&Value> = doc["runs"][0]["invocations"][0]["toolExecutionNotifications"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["descriptor"]["id"] == "CTADL0103.path-without-code-flow")
        .collect();
    assert_eq!(counted.len(), 1, "{doc}");
    assert_eq!(counted[0]["properties"]["pathsWithoutCodeFlow"], 1, "{doc}");
    assert_eq!(label_properties_problem(&doc), None);
    assert_eq!(step_properties_problem(&doc), None);
}

/// [`query_tnt`] for the inline program `program`, with the model file holding `models` at both
/// the index and the query. A source or sink on a global is declared there, by `global(G)`: a
/// flowy `source` or `sink` statement is never on a global (`docs/flowy.md`, Gaps).
fn query_program(program: &str, models: &str, name: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let tnt = dir.path().join(format!("{name}.tnt"));
    std::fs::write(&tnt, program).unwrap();
    let models_file = dir.path().join(format!("{name}.models.ctadl"));
    std::fs::write(&models_file, models).unwrap();
    let models = [models_file];
    let project = common::indexed_project(
        &format!("step_props_{name}"),
        ArtifactLanguage::Flowy,
        &tnt,
        &models,
    );
    common::query_form(
        &project,
        &models,
        "source -> each sink",
        &dir.path().join("out.sarif"),
    )
    .1
}

/// The one path result of `doc`.
fn one_path(doc: &Value) -> &Value {
    let results = path_results(doc);
    assert_eq!(results.len(), 1, "{doc}");
    results[0]
}

/// The `CTADL0103.path-without-code-flow` notifications of `doc`.
fn paths_without_code_flow(doc: &Value) -> Vec<&Value> {
    doc["runs"][0]["invocations"][0]["toolExecutionNotifications"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["descriptor"]["id"] == "CTADL0103.path-without-code-flow")
        .collect()
}

/// Checks that `step` is an endpoint step with message `text` placed in a function but at no
/// line: kinds `["taint"]`, `taintVertex` only, the function's logical location and no
/// physical location.
fn assert_lineless_endpoint_step(doc: &Value, step: &Value, text: &str, function: &str) {
    assert_eq!(message(step), text, "{step}");
    assert_eq!(step["kinds"], serde_json::json!(["taint"]), "{step}");
    assert_eq!(
        props(step).keys().collect::<Vec<_>>(),
        ["taintVertex"],
        "{step}"
    );
    assert_eq!(props(step)["taintVertex"], "$g.deref", "{step}");
    assert!(step["location"].get("physicalLocation").is_none(), "{step}");
    let index = step["location"]["logicalLocations"][0]["index"]
        .as_u64()
        .unwrap_or_else(|| panic!("no logical location: {step}")) as usize;
    let logical = &doc["runs"][0]["logicalLocations"][index];
    assert_eq!(logical["name"], function, "{logical}");
}

/// A source on the global `g`. `take` reads it and passes the value to `snk`, whose formal holds
/// the sink. The code flow opens with a `source` step where `take` takes the taint out of `g`:
/// a direct read, which the index keeps no line for, so the step is at `take` by name and at no
/// line. Then the sink step, at the call to `snk`, which is also the result's location; the path
/// has a code flow and is not counted as one without.
#[test]
fn a_global_source_opens_where_it_is_read() {
    const PROGRAM: &str = "\
var g;

def snk(c) {
start:
  sink(c, Secret);
  return;
}

def take() {
start:
  y = g.deref;
  snk(y);
  return;
}
";
    let doc = query_program(
        PROGRAM,
        r#"source(G::self.deref, kind = "Secret") :- global(G, name = "g");"#,
        "global_source_read",
    );
    let result = one_path(&doc);
    let steps = steps(result);
    assert_lineless_endpoint_step(&doc, &steps[0], "source $g.deref in take", "take");
    assert_eq!(steps.len(), 2, "{result}");
    let sink = &steps[1];
    assert!(message(sink).starts_with("sink "), "{sink}");
    assert_eq!(line(sink), 12, "{sink}");
    assert_eq!(
        result["locations"][0]["physicalLocation"]["region"]["startLine"], 12,
        "{result}"
    );
    assert!(paths_without_code_flow(&doc).is_empty(), "{doc}");
}

/// A source on the return of `src`, called in `put`; `put` copies it to a local and writes that
/// to the global `g`, which holds the sink. The flow path runs inside `put`, so the code flow
/// closes with a `sink` step where `put` puts the taint into `g`, at `put` by name and at no
/// line.
#[test]
fn a_global_sink_closes_where_it_is_written() {
    const PROGRAM: &str = "\
var g;

def src():1 {
start:
  return 0;
}

def put() {
start:
  a = src();
  b = a;
  g.deref = b;
  return;
}

def main() {
start:
  put();
  return;
}
";
    let doc = query_program(
        PROGRAM,
        r#"sink(G::self.deref, kind = "Secret") :- global(G, name = "g");
skip_analysis(F), source(F::return, kind = "Secret") :- fun(F, name = "src");"#,
        "global_sink_write",
    );
    let result = one_path(&doc);
    let steps = steps(result);
    assert_lineless_endpoint_step(&doc, steps.last().unwrap(), "sink $g.deref in put", "put");
    assert!(message(&steps[0]).starts_with("source "), "{result}");
    assert_eq!(line(&steps[0]), 10, "{result}");
}

/// A source on the global `g`, which `take` passes to `get`. `get` is not analyzed: its model
/// returns what its argument points to, so the taint leaves `g` at the call, and the flow does
/// not enter `get`. The `source` step is at that call, and the call has no `call` step of its
/// own.
#[test]
fn a_global_endpoint_step_at_a_call_is_at_the_call() {
    const PROGRAM: &str = "\
var g;

def get(p):1 {
start:
  return p;
}

def snk(c) {
start:
  sink(c, Secret);
  return;
}

def take() {
start:
  y = get(g);
  snk(y);
  return;
}
";
    let doc = query_program(
        PROGRAM,
        r#"source(G::self.deref, kind = "Secret") :- global(G, name = "g");
skip_analysis(F), propagation(F::return <- F::arg(0).deref) :- fun(F, name = "get");"#,
        "global_source_at_call",
    );
    let result = one_path(&doc);
    let steps = steps(result);
    let first = &steps[0];
    assert!(
        message(first).starts_with("source $g.deref in "),
        "{result}"
    );
    assert_eq!(line(first), 16, "{first}");
    assert_eq!(first["kinds"], serde_json::json!(["taint"]), "{first}");
    assert_eq!(
        props(first).keys().collect::<Vec<_>>(),
        ["taintVertex"],
        "{first}"
    );
    assert_eq!(props(first)["taintVertex"], "$g.deref", "{first}");
    let at_call = steps.iter().filter(|s| line(s) == 16).count();
    assert_eq!(at_call, 1, "only the source step is at the call: {result}");
    assert!(
        message(steps.last().unwrap()).starts_with("sink "),
        "{result}"
    );
}

/// A source on the global `g`, read in `take` into a sink on a local there. The only step of the
/// path is the `source` step, which has no line. The path still has a code flow, its location is
/// its sink's function by name, and it is not counted as a path without a code flow.
#[test]
fn a_path_of_lineless_steps_has_a_code_flow() {
    const PROGRAM: &str = "\
var g;

def take() {
start:
  y = g.deref;
  sink(y, Secret);
  return;
}
";
    let doc = query_program(
        PROGRAM,
        r#"source(G::self.deref, kind = "Secret") :- global(G, name = "g");"#,
        "global_source_lineless",
    );
    let result = one_path(&doc);
    assert!(result.get("codeFlows").is_some(), "{result}");
    let steps = steps(result);
    assert_eq!(steps.len(), 1, "{result}");
    assert_lineless_endpoint_step(&doc, &steps[0], "source $g.deref in take", "take");
    assert!(
        result.pointer("/locations/0/physicalLocation").is_none(),
        "{result}"
    );
    assert!(
        result.pointer("/locations/0/logicalLocations/0").is_some(),
        "{result}"
    );
    assert_eq!(sink_functions(result), ["take"], "{result}");
    assert!(paths_without_code_flow(&doc).is_empty(), "{doc}");
}

/// A source on `put`'s formal, at its call in `main`. `put` writes the formal to the global `g`,
/// which holds the sink, and the flow path crosses `put` by its summary at that call: the taint
/// is put into `g` at the call that is also the source's. So the code flow's `source` step and
/// its `sink` step are both at that call's line, and neither is dropped as a repeat of the other.
#[test]
fn a_global_sink_written_at_the_source_call_keeps_both_steps() {
    const PROGRAM: &str = "\
var g;

def put(v) {
start:
  source(v, Secret);
  g.deref = v;
  return;
}

def main() {
start:
  x = 1;
  put(x);
  return;
}
";
    let doc = query_program(
        PROGRAM,
        r#"sink(G::self.deref, kind = "Secret") :- global(G, name = "g");"#,
        "global_sink_at_source_call",
    );
    let result = one_path(&doc);
    let steps = steps(result);
    assert_eq!(steps.len(), 2, "{result}");
    assert!(message(&steps[0]).starts_with("source "), "{result}");
    assert_eq!(message(&steps[1]), "sink $g.deref in put", "{result}");
    assert_eq!(line(&steps[0]), 13, "{result}");
    assert_eq!(line(&steps[1]), 13, "{result}");
}
