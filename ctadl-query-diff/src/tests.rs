use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tempfile::TempDir;

use crate::driver::diff_with;
use crate::{Atoms, CanonError, ErrorKind, Mode, Options, Report, diff_query, read_runs};

/// A step at `line` of `a.c`, in the function at `index` of the run's table, with `props` as
/// its property bag when given.
fn step(order: i64, line: i64, index: usize, props: Option<&Value>) -> Value {
    let mut s = json!({
        "executionOrder": order,
        "kinds": ["taint"],
        "location": {
            "physicalLocation": {
                "artifactLocation": {"uri": "a.c", "uriBaseId": "SRC0"},
                "region": {"startLine": line}
            },
            "logicalLocations": [{"index": index}]
        }
    });
    if let Some(p) = props {
        s["properties"] = p.clone();
    }
    s
}

/// A `C0001.tainted-path` result whose flow visits `lines`, all in `main`.
fn flow(lines: &[i64]) -> Value {
    flow_with(lines, &[])
}

/// [`flow`], with `props[i]`, when it is there and not `None`, as step `i`'s property bag.
fn flow_with(lines: &[i64], props: &[Option<Value>]) -> Value {
    let steps: Vec<Value> = lines
        .iter()
        .enumerate()
        .map(|(i, &l)| step(i as i64 + 1, l, 0, props.get(i).and_then(Option::as_ref)))
        .collect();
    json!({
        "ruleId": "C0001.tainted-path",
        "kind": "fail",
        "level": "error",
        "message": {"text": "a flow"},
        "locations": [{
            "physicalLocation": {
                "artifactLocation": {"uri": "a.c", "uriBaseId": "SRC0"},
                "region": {"startLine": lines[0]}
            },
            "logicalLocations": [{"index": 0}]
        }],
        "codeFlows": [{"threadFlows": [{"locations": steps}]}],
        "properties": {
            "taintLabels": ["L"],
            "sourceFunctions": ["src"],
            "sinkFunctions": ["snk"]
        }
    })
}

/// A `C0003.taint-source` result in `main`, at `line`.
fn source(line: i64) -> Value {
    json!({
        "ruleId": "C0003.taint-source",
        "kind": "informational",
        "level": "none",
        "message": {"text": "a source"},
        "locations": [{
            "physicalLocation": {
                "artifactLocation": {"uri": "a.c", "uriBaseId": "SRC0"},
                "region": {"startLine": line}
            },
            "logicalLocations": [{"index": 0}]
        }],
        "properties": {"taintLabels": ["L"], "taintVertex": "call-arg(12, 0)"}
    })
}

fn doc(results: Vec<Value>) -> Value {
    json!({
        "version": "2.1.0",
        "runs": [{
            "tool": {"driver": {"name": "ctadl"}},
            "logicalLocations": [{"kind": "function", "name": "main", "fullyQualifiedName": "main"}],
            "results": results
        }]
    })
}

/// `d` with `invocations` as its run's invocations.
fn invoked(mut d: Value, invocations: Vec<Value>) -> Value {
    d["runs"][0]["invocations"] = json!(invocations);
    d
}

/// `d` with `query` as its run's `query` property.
fn queried(mut d: Value, query: Value) -> Value {
    d["runs"][0]["properties"] = json!({ "query": query });
    d
}

/// Step properties: a `call-arg` vertex at instruction `insn`, and a callee.
fn step_props(insn: u32, callee: &str) -> Value {
    json!({"taintVertex": format!("call-arg({insn}, 0)"), "callee": callee})
}

/// An invocation with status `ok` and `exit_code`, and execution `notifications`.
fn invocation(ok: bool, exit_code: Option<i64>, notifications: Vec<Value>) -> Value {
    let mut i = json!({"executionSuccessful": ok, "toolExecutionNotifications": notifications});
    if let Some(c) = exit_code {
        i["exitCode"] = json!(c);
    }
    i
}

/// An execution notification `id` at `level` about `function`, which is named only in the
/// message's text and arguments.
fn notification(id: &str, level: &str, function: &str) -> Value {
    json!({
        "descriptor": {"id": id},
        "level": level,
        "message": {
            "id": "call-without-body",
            "arguments": [function],
            "text": format!("{function} has no body")
        },
        "properties": {"calls": 3}
    })
}

fn base() -> Vec<Value> {
    vec![flow(&[3, 5, 7]), source(3), source(9)]
}

struct Files(TempDir);

impl Files {
    fn new() -> Self {
        Files(tempfile::tempdir().unwrap())
    }

    fn write(&self, name: &str, v: &Value) -> PathBuf {
        let p = self.0.path().join(name);
        std::fs::write(&p, serde_json::to_vec_pretty(v).unwrap()).unwrap();
        p
    }
}

fn diff(a: &Path, b: &Path) -> Report {
    diff_query(a, b, &Options::default()).unwrap()
}

type Counts = (Vec<(usize, usize)>, Vec<(usize, usize)>);

fn pair_counts(a: &crate::Samples, b: &crate::Samples) -> Counts {
    let c = |s: &crate::Samples| s.rows.iter().map(|r| (r.count_a, r.count_b)).collect();
    (c(a), c(b))
}

fn counts(r: &Report) -> Counts {
    pair_counts(&r.more_in_a, &r.more_in_b)
}

fn notification_counts(r: &Report) -> Counts {
    pair_counts(&r.notifications_more_in_a, &r.notifications_more_in_b)
}

fn invocation_counts(r: &Report) -> Counts {
    pair_counts(&r.invocations_more_in_a, &r.invocations_more_in_b)
}

#[test]
fn identical_self() {
    let f = Files::new();
    let a = f.write("a.sarif", &doc(base()));
    let r = diff(&a, &a);
    assert!(r.identical());
    assert_eq!(r.results_a, 3);
    assert!(r.to_text().starts_with("IDENTICAL\n"));
}

#[test]
fn reordered_and_renumbered_is_identical() {
    let f = Files::new();
    // Every step of the flow has properties; B's vertices name another instruction.
    let with_props = |insn| {
        let mut results = base();
        results[0] = flow_with(&[3, 5, 7], &vec![Some(step_props(insn, "snk")); 3]);
        results
    };
    let a = invoked(
        doc(with_props(12)),
        vec![
            invocation(
                true,
                Some(0),
                vec![
                    notification("N1", "warning", "f"),
                    notification("N2", "note", "g"),
                ],
            ),
            invocation(true, Some(0), vec![]),
        ],
    );
    let a = f.write("a.sarif", &a);
    // Results reversed, messages changed, and a second table entry in front of `main`, with
    // every reference renumbered to match. The notifications are reversed, their message text
    // and arguments changed, and split over the two invocations, whose statuses are equal.
    let mut results = with_props(99);
    results.reverse();
    let mut b = invoked(
        doc(results),
        vec![
            invocation(true, Some(0), vec![notification("N2", "note", "h")]),
            invocation(true, Some(0), vec![notification("N1", "warning", "k")]),
        ],
    );
    b["runs"][0]["logicalLocations"] = json!([{"name": "other"}, {"name": "main"}]);
    let mut text = b.to_string().replace("\"index\":0", "\"index\":1");
    text = text.replace("a flow", "another flow");
    let b = f.write("b.sarif", &serde_json::from_str(&text).unwrap());
    let r = diff(&a, &b);
    assert!(r.identical(), "{}", r.to_text());
    assert_eq!((r.notifications_a, r.notifications_b), (2, 2));
    assert_eq!((r.invocations_a, r.invocations_b), (2, 2));
}

#[test]
fn deleted_result() {
    let f = Files::new();
    let a = f.write("a.sarif", &doc(base()));
    let mut fewer = base();
    fewer.pop();
    let b = f.write("b.sarif", &doc(fewer));
    let r = diff(&a, &b);
    assert!(!r.identical());
    assert_eq!(counts(&r), (vec![(1, 0)], vec![]));
    assert!(
        r.to_text()
            .contains("more in A: 1 results, 0 not shown\n  [A 1, B 0] ")
    );
}

#[test]
fn duplicate_counts() {
    let f = Files::new();
    let mut more = base();
    more.push(source(9));
    let n = || notification("N1", "warning", "f");
    let a = invoked(doc(more), vec![invocation(true, Some(0), vec![n()])]);
    let b = invoked(doc(base()), vec![invocation(true, Some(0), vec![n(), n()])]);
    let a = f.write("a.sarif", &a);
    let b = f.write("b.sarif", &b);
    let r = diff(&a, &b);
    assert_eq!(counts(&r), (vec![(2, 1)], vec![]));
    assert_eq!(notification_counts(&r), (vec![], vec![(1, 2)]));
    assert_eq!(invocation_counts(&r), (vec![], vec![]));
    assert!(
        r.to_text()
            .contains("more in B: 1 notifications, 0 not shown\n  [A 1, B 2] ")
    );
}

#[test]
fn small_diff_text() {
    let f = Files::new();
    let invocations = |level: &str, exit_code: i64| {
        vec![invocation(
            true,
            Some(exit_code),
            vec![
                notification("CTADL0111", level, "f"),
                notification("CTADL0102", "note", "g"),
            ],
        )]
    };
    // The differing step has `taintVertex` and `callee`, the last step only `summarized`, and
    // the first none.
    let props = [
        None,
        Some(step_props(12, "snk")),
        Some(json!({"summarized": true})),
    ];
    let a = queried(
        invoked(
            doc(vec![flow_with(&[3, 5, 7], &props), source(3)]),
            invocations("warning", 0),
        ),
        json!({"text": "source -> sink", "name": "q", "results": 1}),
    );
    let b = queried(
        invoked(
            doc(vec![flow_with(&[3, 6, 7], &props), source(3)]),
            invocations("error", 1),
        ),
        json!({"text": "each source -> sink", "name": "q", "results": 1}),
    );
    let a = f.write("a.sarif", &a);
    let b = f.write("b.sarif", &b);
    let r = diff(&a, &b);
    let step = |line: i64, props: &str| {
        format!(
            r#"{{"kinds":["taint"],"location":{{"physicalLocation":{{"artifactLocation":{{"uriBaseId":"SRC0","uri":"a.c"}},"region":{{"startLine":{line}}}}},"logicalLocations":["main"]}}{props}}}"#
        )
    };
    let mid_props = r#","properties":{"taintVertex":"call-arg(_, 0)","callee":"snk"}"#;
    let last_props = r#","properties":{"summarized":true}"#;
    let result = |mid: i64| {
        format!(
            r#"{{"ruleId":"C0001.tainted-path","kind":"fail","level":"error","locations":[{{"physicalLocation":{{"artifactLocation":{{"uriBaseId":"SRC0","uri":"a.c"}},"region":{{"startLine":3}}}},"logicalLocations":["main"]}}],"codeFlows":[{{"threadFlows":[{{"locations":[{},{},{}]}}]}}],"properties":{{"taintLabels":["L"],"sourceFunctions":["src"],"sinkFunctions":["snk"]}}}}"#,
            step(3, ""),
            step(mid, mid_props),
            step(7, last_props)
        )
    };
    let note = |level: &str| {
        format!(
            r#"{{"descriptor":{{"id":"CTADL0111"}},"level":"{level}","message":{{"id":"call-without-body"}},"properties":{{"calls":3}}}}"#
        )
    };
    let want = format!(
        "DIFFERENT\nA: {}\nB: {}\nresults: A 2, B 2\n\
         more in A: 1 results, 0 not shown\n  [A 1, B 0] {}\n\
         more in B: 1 results, 0 not shown\n  [A 0, B 1] {}\n\
         notifications: A 2, B 2\n\
         more in A: 1 notifications, 0 not shown\n  [A 1, B 0] {}\n\
         more in B: 1 notifications, 0 not shown\n  [A 0, B 1] {}\n\
         invocations: A 1, B 1\n\
         more in A: 1 invocations, 0 not shown\n  \
         [A 1, B 0] {{\"executionSuccessful\":true,\"exitCode\":0}}\n\
         more in B: 1 invocations, 0 not shown\n  \
         [A 0, B 1] {{\"executionSuccessful\":true,\"exitCode\":1}}\n\
         queries: A 1, B 1\n\
         more in A: 1 queries, 0 not shown\n  \
         [A 1, B 0] {{\"name\":\"q\",\"text\":\"source -> sink\"}}\n\
         more in B: 1 queries, 0 not shown\n  \
         [A 0, B 1] {{\"name\":\"q\",\"text\":\"each source -> sink\"}}\n",
        a.display(),
        b.display(),
        result(5),
        result(6),
        note("warning"),
        note("error"),
    );
    assert_eq!(r.to_text(), want);
}

#[test]
fn swap_is_mirror() {
    let f = Files::new();
    let a = f.write("a.sarif", &doc(base()));
    let b = f.write(
        "b.sarif",
        &doc(vec![flow(&[3, 6, 7]), source(3), source(3), source(4)]),
    );
    let ab = diff(&a, &b);
    let ba = diff(&b, &a);
    let swap = |s: &crate::Samples| crate::Samples {
        rows: s
            .rows
            .iter()
            .map(|r| crate::Sample {
                row: r.row.clone(),
                count_a: r.count_b,
                count_b: r.count_a,
            })
            .collect(),
        not_shown: s.not_shown,
    };
    assert_eq!(ba.more_in_a, swap(&ab.more_in_b));
    assert_eq!(ba.more_in_b, swap(&ab.more_in_a));
    assert_eq!((ba.results_a, ba.results_b), (ab.results_b, ab.results_a));
    assert_eq!(
        (ba.a.as_str(), ba.b.as_str()),
        (ab.b.as_str(), ab.a.as_str())
    );
    assert!(!ab.more_in_a.rows.is_empty() && !ab.more_in_b.rows.is_empty());
}

#[test]
fn output_is_deterministic() {
    let f = Files::new();
    let a = f.write("a.sarif", &doc(base()));
    let b = f.write(
        "b.sarif",
        &doc(vec![source(4), flow(&[1, 2]), source(2), flow(&[9, 8])]),
    );
    let opts = Options::default();
    let first = diff(&a, &b);
    assert!(!first.identical());
    assert_eq!(first.to_text(), diff(&a, &b).to_text());
    assert_eq!(first.to_json(), diff(&a, &b).to_json());

    // Interning B's strings first, or unrelated strings, gives every string another atom.
    let mut atoms = Atoms::new();
    read_runs(&b, &mut atoms).unwrap();
    let b_first = diff_with(&a, &b, &opts, atoms).unwrap();
    assert_eq!(first.to_text(), b_first.to_text());
    let mut atoms = Atoms::new();
    for s in ["zzz", "src", "snk", "main", "a.c", "L"] {
        atoms.intern(s);
    }
    let other = diff_with(&a, &b, &opts, atoms).unwrap();
    assert_eq!(first.to_json(), other.to_json());
}

#[test]
fn limit_bounds_samples() {
    let f = Files::new();
    // Each side also has two notifications and two statuses the other has not.
    let side = |ok: bool, codes: [i64; 2], ids: [&str; 2]| {
        codes
            .iter()
            .zip(ids)
            .map(|(&c, id)| invocation(ok, Some(c), vec![notification(id, "warning", "f")]))
            .collect()
    };
    let a = invoked(
        doc((100..130).map(source).collect()),
        side(true, [0, 2], ["N1", "N2"]),
    );
    let b = invoked(doc(Vec::new()), side(false, [1, 3], ["N3", "N4"]));
    let a = f.write("a.sarif", &a);
    let b = f.write("b.sarif", &b);
    let with = |limit| {
        diff_query(
            &a,
            &b,
            &Options {
                limit,
                ..Options::default()
            },
        )
        .unwrap()
    };
    let r = with(20);
    // The first by printed form: lines 100..=119.
    assert!(r.more_in_a.rows[0].row.contains("\"startLine\":100"));
    assert!(r.more_in_a.rows[19].row.contains("\"startLine\":119"));
    for limit in [0, 1, 20, 30, 100] {
        let r = with(limit);
        assert!(!r.identical(), "limit {limit}");
        assert_eq!(r.results_differ(), 30, "limit {limit}");
        assert_eq!(r.notifications_differ(), 4, "limit {limit}");
        assert_eq!(r.invocations_differ(), 4, "limit {limit}");
        assert_eq!(r.more_in_a.rows.len(), limit.min(30));
        assert_eq!(r.more_in_b.rows.len(), 0);
        for s in [
            &r.notifications_more_in_a,
            &r.notifications_more_in_b,
            &r.invocations_more_in_a,
            &r.invocations_more_in_b,
        ] {
            assert_eq!(s.rows.len(), limit.min(2), "limit {limit}");
            assert_eq!(s.total(), 2, "limit {limit}");
        }
    }
    for limit in [0, 1, 20] {
        let r = diff_query(
            &a,
            &a,
            &Options {
                limit,
                ..Options::default()
            },
        )
        .unwrap();
        assert!(r.identical(), "limit {limit}");
    }
}

#[test]
fn json_matches_text() {
    let f = Files::new();
    let a = queried(
        invoked(
            doc(base()),
            vec![invocation(
                true,
                Some(0),
                vec![notification("N1", "warning", "f")],
            )],
        ),
        json!({"text": "source -> sink"}),
    );
    let a = f.write("a.sarif", &a);
    let mut fewer = base();
    fewer.remove(0);
    let b = invoked(
        doc(fewer),
        vec![invocation(
            false,
            Some(1),
            vec![notification("N1", "error", "f")],
        )],
    );
    let b = f.write("b.sarif", &b);
    for (x, y) in [(&a, &a), (&a, &b)] {
        let r = diff(x, y);
        let j: Value = serde_json::from_str(&r.to_json()).unwrap();
        let first = r.to_text().lines().next().unwrap().to_string();
        assert_eq!(j["result"], json!(first));
        assert_eq!(j["results_differ"], json!(r.results_differ()));
        assert_eq!(j["notifications_differ"], json!(r.notifications_differ()));
        assert_eq!(j["invocations_differ"], json!(r.invocations_differ()));
        assert_eq!(j["queries_differ"], json!(r.queries_differ()));
        assert_eq!(
            (j["queries_a"].clone(), j["queries_b"].clone()),
            (json!(r.queries_a), json!(r.queries_b))
        );
        assert_eq!(
            j["queries_more_in_a"]["rows"].as_array().unwrap().len(),
            r.queries_more_in_a.rows.len()
        );
        assert_eq!(
            j["notifications_more_in_b"]["rows"]
                .as_array()
                .unwrap()
                .len(),
            r.notifications_more_in_b.rows.len()
        );
        assert_eq!(
            j["invocations_more_in_a"]["rows"].as_array().unwrap().len(),
            r.invocations_more_in_a.rows.len()
        );
        assert_eq!(
            j["more_in_a"]["rows"].as_array().unwrap().len(),
            r.more_in_a.rows.len()
        );
        assert_eq!(j["a"], json!(x.display().to_string()));
        assert_eq!(j["endpoints_only"], json!(false));
    }
    let r = diff(&a, &b);
    assert_eq!((r.notifications_differ(), r.invocations_differ()), (2, 2));
    assert_eq!(r.queries_differ(), 1);
    let j: Value = serde_json::from_str(&r.to_json()).unwrap();
    assert_eq!(
        j["queries_more_in_a"]["rows"][0]["row"],
        json!(r#"{"text":"source -> sink"}"#)
    );
}

#[test]
fn endpoints_only() {
    let f = Files::new();
    let a = f.write("a.sarif", &doc(vec![flow(&[3, 5, 6, 7])]));
    let b = f.write("b.sarif", &doc(vec![flow(&[3, 6, 5, 7])]));
    let ends = Options {
        mode: Mode::EndpointsOnly,
        ..Options::default()
    };
    assert!(!diff(&a, &b).identical());
    let r = diff_query(&a, &b, &ends).unwrap();
    assert!(r.identical());
    assert!(r.to_text().contains("\nflag: --endpoints-only\n"));

    // Two flows with the same endpoints still count twice.
    let two = f.write("two.sarif", &doc(vec![flow(&[3, 5, 7]), flow(&[3, 6, 7])]));
    let one = f.write("one.sarif", &doc(vec![flow(&[3, 4, 7])]));
    let r = diff_query(&two, &one, &ends).unwrap();
    assert_eq!(counts(&r), (vec![(2, 1)], vec![]));
    assert!(r.more_in_a.rows[0].row.contains("\"endpoints\":["));

    // Other rules are compared in full.
    let a = f.write("sa.sarif", &doc(vec![source(3)]));
    let b = f.write("sb.sarif", &doc(vec![source(4)]));
    assert!(!diff_query(&a, &b, &ends).unwrap().identical());

    // Each endpoint's properties are compared; an interior step's are not.
    let props = |vertex: [u32; 3], callee: [&str; 3]| {
        let ps: Vec<Option<Value>> = vertex
            .iter()
            .zip(callee)
            .map(|(&v, c)| Some(json!({"taintVertex": format!("call-arg(1, {v})"), "callee": c})))
            .collect();
        doc(vec![flow_with(&[3, 5, 7], &ps)])
    };
    let a = f.write("pa.sarif", &props([0, 0, 0], ["f", "g", "h"]));
    for (name, b, same) in [
        ("interior.sarif", props([0, 1, 0], ["f", "g", "h"]), true),
        ("first.sarif", props([1, 0, 0], ["f", "g", "h"]), false),
        ("last.sarif", props([0, 0, 0], ["f", "g", "k"]), false),
    ] {
        let b = f.write(name, &b);
        assert!(!diff(&a, &b).identical(), "{name}");
        let r = diff_query(&a, &b, &ends).unwrap();
        assert_eq!(r.identical(), same, "{name}");
        if !same {
            assert_eq!(counts(&r), (vec![(1, 0)], vec![(0, 1)]), "{name}");
        }
    }

    // Notifications and statuses are compared as without the flag.
    let with = |ok: bool, level: &str| {
        invoked(
            doc(vec![flow(&[3, 5, 7])]),
            vec![invocation(
                ok,
                Some(0),
                vec![notification("N1", level, "f")],
            )],
        )
    };
    let a = f.write("na.sarif", &with(true, "warning"));
    for (name, b, want) in [
        ("nb.sarif", with(true, "error"), (2, 0)),
        ("ib.sarif", with(false, "warning"), (0, 2)),
    ] {
        let b = f.write(name, &b);
        let r = diff_query(&a, &b, &ends).unwrap();
        assert!(!r.identical(), "{name}");
        assert_eq!(r.results_differ(), 0, "{name}");
        assert_eq!(
            (r.notifications_differ(), r.invocations_differ()),
            want,
            "{name}"
        );
    }
}

#[test]
fn step_properties_compared() {
    let f = Files::new();
    let with = |props: Option<Value>| doc(vec![flow_with(&[3, 5, 7], &[None, props])]);
    let a = f.write("a.sarif", &with(Some(step_props(12, "snk"))));
    for (name, b) in [
        (
            "vertex.sarif",
            with(Some(
                json!({"taintVertex": "call-arg(12, 1)", "callee": "snk"}),
            )),
        ),
        ("callee.sarif", with(Some(step_props(12, "snk2")))),
        ("no_vertex.sarif", with(Some(json!({"callee": "snk"})))),
        (
            "no_callee.sarif",
            with(Some(json!({"taintVertex": "call-arg(12, 0)"}))),
        ),
        ("no_props.sarif", with(None)),
    ] {
        let b = f.write(name, &b);
        let r = diff(&a, &b);
        assert!(!r.identical(), "{name}");
        assert_eq!(counts(&r), (vec![(1, 0)], vec![(0, 1)]), "{name}");
    }
    // Another instruction id, or a property the comparison does not read, is no difference.
    for (name, b) in [
        ("insn.sarif", with(Some(step_props(13, "snk")))),
        (
            "other.sarif",
            with(Some(
                json!({"taintVertex": "call-arg(12, 0)", "callee": "snk", "x": 1}),
            )),
        ),
    ] {
        let b = f.write(name, &b);
        assert!(diff(&a, &b).identical(), "{name}");
    }
}

/// `summarized` compares equal only to the same boolean: `true` differs from absent and from
/// `false`.
#[test]
fn summarized_compared() {
    let f = Files::new();
    let with = |props: Option<Value>| doc(vec![flow_with(&[3, 5, 7], &[None, props])]);
    let summarized = || json!({"taintVertex": "call-arg(12, 0)", "summarized": true});
    let a = f.write("a.sarif", &with(Some(summarized())));
    let same = f.write("same.sarif", &with(Some(summarized())));
    assert!(diff(&a, &same).identical());
    for (name, b) in [
        (
            "absent.sarif",
            with(Some(json!({"taintVertex": "call-arg(12, 0)"}))),
        ),
        (
            "false.sarif",
            with(Some(
                json!({"taintVertex": "call-arg(12, 0)", "summarized": false}),
            )),
        ),
    ] {
        let b = f.write(name, &b);
        let r = diff(&a, &b);
        assert!(!r.identical(), "{name}");
        assert_eq!(counts(&r), (vec![(1, 0)], vec![(0, 1)]), "{name}");
    }
}

/// Under `--endpoints-only`, a step's `callee` and `summarized` are compared on the first and
/// the last step only.
#[test]
fn endpoints_only_reads_first_and_last() {
    let f = Files::new();
    let ends = Options {
        mode: Mode::EndpointsOnly,
        ..Options::default()
    };
    let vertex = |k: u32| format!("call-arg({k}, 0)");
    let called = |k: u32, c: &str| json!({"taintVertex": vertex(k), "callee": c});
    let summarized = |k: u32| json!({"taintVertex": vertex(k), "summarized": true});
    let bare = |k: u32| json!({"taintVertex": vertex(k)});
    let with = |props: [Value; 4]| doc(vec![flow_with(&[3, 5, 6, 7], &props.map(Some))]);
    // The interior steps are a call step and a summarized one; so is the last, in turn.
    let base = |last: Value| [called(1, "f"), called(2, "g"), summarized(3), last];
    for (last, edited, same) in [
        (
            summarized(4),
            [
                called(1, "f"),
                called(2, "g2"),
                summarized(3),
                summarized(4),
            ],
            true,
        ),
        (
            summarized(4),
            [called(1, "f"), called(2, "g"), bare(3), summarized(4)],
            true,
        ),
        (
            called(4, "h"),
            [
                called(1, "f"),
                called(2, "g"),
                summarized(3),
                called(4, "h2"),
            ],
            false,
        ),
        (
            summarized(4),
            [called(1, "f"), called(2, "g"), summarized(3), bare(4)],
            false,
        ),
    ] {
        let what = format!("{edited:?}");
        let a = f.write("a.sarif", &with(base(last)));
        let b = f.write("b.sarif", &with(edited));
        let r = diff(&a, &b);
        assert!(!r.identical(), "{what}");
        assert_eq!(counts(&r), (vec![(1, 0)], vec![(0, 1)]), "{what}");
        let r = diff_query(&a, &b, &ends).unwrap();
        assert_eq!(r.identical(), same, "{what}");
        if !same {
            assert_eq!(counts(&r), (vec![(1, 0)], vec![(0, 1)]), "{what}");
        }
    }
}

#[test]
fn status_compared() {
    let f = Files::new();
    let with = |invocations: Vec<Value>| invoked(doc(base()), invocations);
    let status = |ok, code| with(vec![invocation(ok, code, vec![])]);
    let a = f.write("a.sarif", &status(true, Some(0)));
    for (name, b, want) in [
        ("failed.sarif", status(false, Some(0)), (1, 1)),
        ("code.sarif", status(true, Some(1)), (1, 1)),
        ("absent.sarif", status(true, None), (1, 1)),
        ("none.sarif", doc(base()), (1, 0)),
    ] {
        let b = f.write(name, &b);
        let r = diff(&a, &b);
        assert!(!r.identical(), "{name}");
        assert_eq!(r.results_differ(), 0, "{name}");
        assert_eq!(r.notifications_differ(), 0, "{name}");
        assert_eq!(
            (
                r.invocations_more_in_a.total(),
                r.invocations_more_in_b.total()
            ),
            want,
            "{name}"
        );
    }
    let absent = f.write("absent_a.sarif", &status(true, None));
    let absent_too = f.write("absent_b.sarif", &status(true, None));
    assert!(diff(&absent, &absent_too).identical());
}

/// The query each run records is compared in every mode, by its text and name; the number of
/// results it records is not, nor are other run properties.
#[test]
fn query_compared() {
    let f = Files::new();
    let results = || vec![flow_labelled(&[3, 5, 7], &["L"], &["S"]), source(3)];
    let with = |query: Value| queried(doc(results()), query);
    let q = || json!({"text": "source -> sink", "name": "q", "results": 1});
    let a = f.write("a.sarif", &with(q()));
    let mut two_runs = with(q());
    let run = two_runs["runs"][0].clone();
    two_runs["runs"].as_array_mut().unwrap().push(run);
    let mut second_differs = two_runs.clone();
    second_differs["runs"][1]["properties"]["query"]["text"] = json!("source -> each sink");
    let two_runs = f.write("two.sarif", &two_runs);
    // Each B against its A, and the query rows A and B each have more of.
    let differing = [
        (
            &a,
            "text.sarif",
            with(json!({"text": "each source -> sink", "name": "q", "results": 1})),
            (1, 1),
        ),
        (
            &a,
            "name.sarif",
            with(json!({"text": "source -> sink", "name": "r", "results": 1})),
            (1, 1),
        ),
        (
            &a,
            "unnamed.sarif",
            with(json!({"text": "source -> sink", "results": 1})),
            (1, 1),
        ),
        (&a, "none.sarif", doc(results()), (1, 0)),
        (&two_runs, "second.sarif", second_differs, (1, 1)),
    ]
    .map(|(x, name, b, want)| (x, name, f.write(name, &b), want));
    let mut same = with(json!({"text": "source -> sink", "name": "q", "results": 7}));
    same["runs"][0]["properties"]["other"] = json!(1);
    let same = f.write("same.sarif", &same);
    for mode in [Mode::Full, Mode::EndpointsOnly, Mode::LabelPairs] {
        let opts = Options {
            mode,
            ..Options::default()
        };
        let diff = |x: &Path, y: &Path| diff_query(x, y, &opts).unwrap();
        for (x, name, b, want) in &differing {
            let what = format!("{mode:?} {name}");
            let r = diff(x, b);
            assert!(!r.identical(), "{what}");
            assert_eq!(r.results_differ(), 0, "{what}");
            assert_eq!(r.label_pairs_differ(), 0, "{what}");
            assert_eq!(r.notifications_differ(), 0, "{what}");
            assert_eq!(r.invocations_differ(), 0, "{what}");
            assert_eq!(
                (r.queries_more_in_a.total(), r.queries_more_in_b.total()),
                *want,
                "{what}"
            );
            assert!(r.to_text().starts_with("DIFFERENT\n"), "{what}");
            let j: Value = serde_json::from_str(&r.to_json()).unwrap();
            assert_eq!(j["queries_differ"], json!(want.0 + want.1), "{what}");
        }
        let r = diff(&a, &same);
        assert!(r.identical(), "{mode:?}: {}", r.to_text());
        assert_eq!((r.queries_a, r.queries_b), (1, 1), "{mode:?}");
        let r = diff(&two_runs, &two_runs);
        assert!(r.identical(), "{mode:?}");
        assert_eq!((r.queries_a, r.queries_b), (2, 2), "{mode:?}");
    }
}

#[test]
fn errors_are_errors() {
    let f = Files::new();
    let good = f.write("good.sarif", &doc(base()));
    let missing = f.0.path().join("missing.sarif");
    let not_json = f.0.path().join("not.sarif");
    std::fs::write(&not_json, "{").unwrap();

    let mut out_of_range = doc(base());
    out_of_range["runs"][0]["results"][1]["locations"][0]["logicalLocations"][0]["index"] =
        json!(1);
    let out_of_range = f.write("range.sarif", &out_of_range);

    let mut not_increasing = doc(base());
    not_increasing["runs"][0]["results"][0]["codeFlows"][0]["threadFlows"][0]["locations"][2]["executionOrder"] =
        json!(2);
    let not_increasing = f.write("order.sarif", &not_increasing);

    let mut empty = doc(base());
    empty["runs"][0]["results"][0]["codeFlows"][0]["threadFlows"][0]["locations"] = json!([]);
    let empty = f.write("empty.sarif", &empty);

    let bad_step = |name: &str, props: Value| {
        let mut d = doc(base());
        d["runs"][0]["results"][0]["codeFlows"][0]["threadFlows"][0]["locations"][1]["properties"] =
            props;
        f.write(name, &d)
    };
    let bad_callee = bad_step("callee.sarif", json!({"callee": 3}));
    // A `summarized` that is not a boolean, each named in the error.
    let bad_summarized = [
        bad_step("summarized_string.sarif", json!({"summarized": "true"})),
        bad_step("summarized_number.sarif", json!({"summarized": 1})),
        bad_step("summarized_null.sarif", json!({"summarized": null})),
    ];

    for mode in [Mode::Full, Mode::EndpointsOnly] {
        let opts = Options {
            mode,
            ..Options::default()
        };
        for (bad, canon) in [
            (&missing, None),
            (&not_json, None),
            (&bad_callee, None),
            (&out_of_range, Some(CanonError::OutOfRange)),
            (&not_increasing, Some(CanonError::NotIncreasing)),
            (&empty, Some(CanonError::EmptyFlow)),
        ] {
            for (x, y) in [(&good, bad), (bad, &good)] {
                let e = diff_query(x, y, &opts).unwrap_err();
                assert_eq!(&e.file, bad);
                match (&e.kind, canon) {
                    (ErrorKind::Parse(_), None) => {}
                    (ErrorKind::Canon(k), Some(c)) => assert_eq!(*k, c),
                    (k, c) => panic!("{k:?} for {c:?}"),
                }
                assert!(e.to_string().starts_with(&bad.display().to_string()));
            }
        }
        for bad in &bad_summarized {
            for (x, y) in [(&good, bad), (bad, &good)] {
                let e = diff_query(x, y, &opts).unwrap_err();
                assert_eq!(&e.file, bad);
                assert!(matches!(e.kind, ErrorKind::Parse(_)), "{e}");
                assert!(
                    e.to_string()
                        .ends_with("step property `summarized` is not a boolean"),
                    "{e}"
                );
            }
        }
    }
}

/// `sinkLabels` is a bag: its order is no difference, a changed element is, and so is having
/// it against lacking it. It is compared under `--endpoints-only` too, and printed.
#[test]
fn sink_labels_compared() {
    let f = Files::new();
    let ends = Options {
        mode: Mode::EndpointsOnly,
        ..Options::default()
    };
    let with = |labels: Option<Value>| {
        let mut r = flow(&[3, 5, 7]);
        if let Some(l) = labels {
            r["properties"]["sinkLabels"] = l;
        }
        doc(vec![r, source(3)])
    };
    let a = f.write("a.sarif", &with(Some(json!(["S", "T"]))));
    let permuted = f.write("permuted.sarif", &with(Some(json!(["T", "S"]))));
    for opts in [Options::default(), ends.clone()] {
        assert!(diff_query(&a, &permuted, &opts).unwrap().identical());
    }

    let lacking = f.write("lacking.sarif", &with(None));
    let lacking_too = f.write("lacking_too.sarif", &with(None));
    assert!(diff(&lacking, &lacking_too).identical());

    let changed = f.write("changed.sarif", &with(Some(json!(["S", "U"]))));
    for (b, opts) in [
        (&lacking, Options::default()),
        (&changed, Options::default()),
        (&changed, ends.clone()),
    ] {
        let r = diff_query(&a, b, &opts).unwrap();
        let what = format!("{} {:?}", b.display(), opts.mode);
        assert_eq!(counts(&r), (vec![(1, 0)], vec![(0, 1)]), "{what}");
        let j: Value = serde_json::from_str(&r.to_json()).unwrap();
        let row = j["more_in_a"]["rows"][0]["row"].as_str().unwrap();
        assert!(row.contains(r#""sinkLabels":["S","T"]"#), "{what}: {row}");
        assert!(r.to_text().contains(r#""sinkLabels":["S","T"]"#), "{what}");
    }
}

/// [`flow`] with `taint` as its `taintLabels` and `sink` as its `sinkLabels`.
fn flow_labelled(lines: &[i64], taint: &[&str], sink: &[&str]) -> Value {
    let mut r = flow(lines);
    r["properties"]["taintLabels"] = json!(taint);
    r["properties"]["sinkLabels"] = json!(sink);
    r
}

/// A `C0001.tainted-path` result of `kind`, with no properties and no flow.
fn path_rule_result(kind: &str) -> Value {
    json!({
        "ruleId": "C0001.tainted-path",
        "kind": kind,
        "level": "none",
        "message": {"text": "no flow"}
    })
}

/// `d` with its path results removed: those of `C0001.tainted-path` and kind `fail`, given or
/// absent.
fn without_path_results(d: &Value) -> Value {
    let mut d = d.clone();
    for run in d["runs"].as_array_mut().unwrap() {
        run["results"].as_array_mut().unwrap().retain(|r| {
            r["ruleId"] != "C0001.tainted-path" || r.get("kind").is_some_and(|k| k != "fail")
        });
    }
    d
}

fn label_pairs_opts() -> Options {
    Options {
        mode: Mode::LabelPairs,
        ..Options::default()
    }
}

fn diff_pairs(a: &Path, b: &Path) -> Report {
    diff_query(a, b, &label_pairs_opts()).unwrap()
}

/// A label pair as the report prints it.
fn pair(taint: &str, sink: &str) -> String {
    opt_pair(Some(taint), Some(sink))
}

/// A label pair as the report prints it, a side with no label as `null`.
fn opt_pair(taint: Option<&str>, sink: Option<&str>) -> String {
    let side = |l: Option<&str>| l.map_or("null".to_string(), |l| format!(r#""{l}""#));
    format!(
        r#"{{"taintLabel":{},"sinkLabel":{}}}"#,
        side(taint),
        side(sink)
    )
}

fn label_pairs(r: &Report) -> &crate::LabelPairs {
    r.label_pairs.as_ref().expect("label pairs are compared")
}

/// The pairs shown only in A, and only in B.
fn only_in(r: &Report) -> (Vec<String>, Vec<String>) {
    let rows = |s: &crate::Samples| {
        assert!(s.rows.iter().all(|r| (r.count_a + r.count_b) == 1));
        s.rows.iter().map(|r| r.row.clone()).collect()
    };
    let l = label_pairs(r);
    (rows(&l.only_in_a), rows(&l.only_in_b))
}

#[test]
fn label_pairs_ignore_paths() {
    let f = Files::new();
    let a = f.write(
        "a.sarif",
        &doc(vec![flow_labelled(&[3, 5, 7], &["a"], &["x"]), source(3)]),
    );
    // Other steps, lines and step properties, another `sourceFunctions`, and two path results,
    // the second with no `kind`, which reads as `fail`.
    let mut moved = flow_labelled(&[4, 6], &["a"], &["x"]);
    moved["codeFlows"][0]["threadFlows"][0]["locations"][1]["properties"] = step_props(12, "snk");
    moved["properties"]["sourceFunctions"] = json!(["other"]);
    let mut no_kind = flow_labelled(&[9, 8, 7, 6], &["a"], &["x"]);
    no_kind.as_object_mut().unwrap().remove("kind");
    let b = f.write("b.sarif", &doc(vec![source(3), no_kind, moved]));
    let r = diff_pairs(&a, &b);
    assert!(r.identical(), "{}", r.to_text());
    let l = label_pairs(&r);
    assert_eq!((l.pairs_a, l.pairs_b), (1, 1));
    assert_eq!((r.results_a, r.results_b), (1, 1));
    assert!(!diff(&a, &b).identical());
}

#[test]
fn label_pairs_are_a_set() {
    let f = Files::new();
    // One result's product is the same set as two results' products.
    let a = f.write(
        "a.sarif",
        &doc(vec![flow_labelled(&[3, 5, 7], &["a"], &["x", "y"])]),
    );
    let b = f.write(
        "b.sarif",
        &doc(vec![
            flow_labelled(&[3, 5, 7], &["a"], &["x"]),
            flow_labelled(&[3, 5, 7], &["a"], &["y"]),
        ]),
    );
    let r = diff_pairs(&a, &b);
    assert!(r.identical(), "{}", r.to_text());
    assert_eq!((label_pairs(&r).pairs_a, label_pairs(&r).pairs_b), (2, 2));

    // Pairs are not formed across results.
    let a = f.write(
        "a2.sarif",
        &doc(vec![flow_labelled(&[3, 5, 7], &["a", "b"], &["x", "y"])]),
    );
    let b = f.write(
        "b2.sarif",
        &doc(vec![
            flow_labelled(&[3, 5, 7], &["a"], &["x"]),
            flow_labelled(&[3, 5, 7], &["b"], &["y"]),
        ]),
    );
    let r = diff_pairs(&a, &b);
    assert!(!r.identical());
    assert_eq!(only_in(&r), (vec![pair("a", "y"), pair("b", "x")], vec![]));
    assert_eq!((label_pairs(&r).pairs_a, label_pairs(&r).pairs_b), (4, 2));
    assert_eq!(r.label_pairs_differ(), 2);

    // A pair witnessed in two runs, or by a repeated label, counts once.
    let mut two_runs = doc(vec![flow_labelled(&[3, 5, 7], &["a"], &["x"])]);
    let run = two_runs["runs"][0].clone();
    two_runs["runs"].as_array_mut().unwrap().push(run);
    let a = f.write("runs.sarif", &two_runs);
    let b = f.write(
        "repeated.sarif",
        &doc(vec![flow_labelled(&[3, 5, 7], &["a", "a"], &["x", "x"])]),
    );
    let r = diff_pairs(&a, &b);
    assert!(r.identical(), "{}", r.to_text());
    assert_eq!((label_pairs(&r).pairs_a, label_pairs(&r).pairs_b), (1, 1));
}

#[test]
fn label_pairs_empty_is_no_error() {
    let f = Files::new();
    let a = f.write(
        "a.sarif",
        &doc(vec![
            flow_labelled(&[3, 5, 7], &[], &["x"]),
            flow_labelled(&[3, 5, 7], &["a"], &[]),
            source(3),
        ]),
    );
    // An empty list is no label, as an absent one is.
    let mut no_taint = flow_labelled(&[3, 5, 7], &[], &["x"]);
    no_taint["properties"]
        .as_object_mut()
        .unwrap()
        .remove("taintLabels");
    let mut no_sink = flow_labelled(&[3, 5, 7], &["a"], &[]);
    no_sink["properties"]
        .as_object_mut()
        .unwrap()
        .remove("sinkLabels");
    let absent = f.write("absent.sarif", &doc(vec![no_sink, source(3), no_taint]));
    let r = diff_pairs(&a, &absent);
    assert!(r.identical(), "{}", r.to_text());
    assert_eq!((label_pairs(&r).pairs_a, label_pairs(&r).pairs_b), (2, 2));
    // A run with a path differs from one with none.
    let b = f.write("b.sarif", &doc(vec![source(3)]));
    let r = diff_pairs(&a, &b);
    assert!(!r.identical());
    assert_eq!(
        only_in(&r),
        (
            vec![opt_pair(None, Some("x")), opt_pair(Some("a"), None)],
            vec![]
        )
    );
    assert_eq!((label_pairs(&r).pairs_a, label_pairs(&r).pairs_b), (2, 0));

    // No string `C0001.tainted-path` or `fail` anywhere in either file.
    let c = f.write("c.sarif", &doc(vec![source(3)]));
    for (x, y) in [(&b, &c), (&c, &c)] {
        let r = diff_pairs(x, y);
        assert!(r.identical(), "{}", r.to_text());
        assert_eq!((label_pairs(&r).pairs_a, label_pairs(&r).pairs_b), (0, 0));
    }
    let none = f.write("none.sarif", &doc(vec![]));
    let r = diff_pairs(&none, &none);
    assert!(r.identical());
    assert_eq!((label_pairs(&r).pairs_a, r.results_a), (0, 0));
}

#[test]
fn label_pairs_absent_is_none() {
    let f = Files::new();
    let good = f.write(
        "good.sarif",
        &doc(vec![flow_labelled(&[3, 5, 7], &["a"], &["x"]), source(3)]),
    );
    // `flow` has `taintLabels` and no `sinkLabels`.
    let no_sink = f.write("no_sink.sarif", &doc(vec![flow(&[3, 5, 7]), source(3)]));
    let mut lacking_taint = flow_labelled(&[3, 5, 7], &["a"], &["x"]);
    lacking_taint["properties"]
        .as_object_mut()
        .unwrap()
        .remove("taintLabels");
    let no_taint = f.write(
        "no_taint.sarif",
        &doc(vec![lacking_taint.clone(), source(3)]),
    );
    let mut lacking_both = flow(&[3, 5, 7]);
    lacking_both["properties"]
        .as_object_mut()
        .unwrap()
        .remove("taintLabels");
    let both = f.write("both.sarif", &doc(vec![lacking_both, source(3)]));
    let mixed = f.write("mixed.sarif", &doc(vec![flow(&[4, 5]), lacking_taint]));
    for (bad, want) in [
        (&no_sink, vec![opt_pair(Some("L"), None)]),
        (&no_taint, vec![opt_pair(None, Some("x"))]),
        (&both, vec![opt_pair(None, None)]),
        (
            &mixed,
            vec![opt_pair(None, Some("x")), opt_pair(Some("L"), None)],
        ),
    ] {
        let name = bad.display();
        let r = diff_pairs(bad, &good);
        assert_eq!(only_in(&r), (want.clone(), vec![pair("a", "x")]), "{name}");
        let r = diff_pairs(&good, bad);
        assert_eq!(only_in(&r), (vec![pair("a", "x")], want.clone()), "{name}");
        let r = diff_pairs(bad, bad);
        assert!(r.identical(), "{name}: {}", r.to_text());
        assert_eq!(label_pairs(&r).pairs_a, want.len(), "{name}");
        assert!(diff(bad, bad).identical(), "{name}");
    }

    // An `open` or `notApplicable` path-rule result has no properties, nor need a result of
    // another rule.
    let mut bare_source = source(3);
    bare_source.as_object_mut().unwrap().remove("properties");
    let fine = f.write(
        "fine.sarif",
        &doc(vec![
            path_rule_result("open"),
            path_rule_result("notApplicable"),
            bare_source,
        ]),
    );
    let r = diff_pairs(&fine, &good);
    assert_eq!((label_pairs(&r).pairs_a, label_pairs(&r).pairs_b), (0, 1));
}

#[test]
fn label_pairs_rest_in_full() {
    let f = Files::new();
    let with = |results: Vec<Value>, ok: bool, level: &str| {
        invoked(
            doc(results),
            vec![invocation(
                ok,
                Some(0),
                vec![notification("N1", level, "f")],
            )],
        )
    };
    // Each side's path results differ in steps only, so the rest is all that differs.
    let results = |lines: &[i64]| vec![flow_labelled(lines, &["a"], &["x"]), source(3), source(9)];
    let a = with(results(&[3, 5, 7]), true, "warning");
    let mut deleted = results(&[3, 6]);
    deleted.pop();
    let mut open = results(&[3, 6]);
    open.push(path_rule_result("open"));
    let mut not_applicable = results(&[3, 5, 7]);
    not_applicable.push(path_rule_result("notApplicable"));
    for (name, a, b) in [
        (
            "notification",
            a.clone(),
            with(results(&[3, 6]), true, "error"),
        ),
        (
            "status",
            a.clone(),
            with(results(&[3, 6]), false, "warning"),
        ),
        ("deleted", a.clone(), with(deleted, true, "warning")),
        (
            "open",
            with(not_applicable, true, "warning"),
            with(open, true, "warning"),
        ),
    ] {
        let pa = f.write(&format!("{name}_a.sarif"), &a);
        let pb = f.write(&format!("{name}_b.sarif"), &b);
        let fa = f.write(&format!("{name}_fa.sarif"), &without_path_results(&a));
        let fb = f.write(&format!("{name}_fb.sarif"), &without_path_results(&b));
        let r = diff_pairs(&pa, &pb);
        assert!(!r.identical(), "{name}");
        assert_eq!(r.label_pairs_differ(), 0, "{name}");
        let full = diff(&fa, &fb);
        assert!(!full.identical(), "{name}");
        let rest = Report {
            a: full.a.clone(),
            b: full.b.clone(),
            label_pairs: None,
            ..r
        };
        assert_eq!(rest, full, "{name}");
    }
}

#[test]
fn label_pairs_errors() {
    let f = Files::new();
    let base = || vec![flow_labelled(&[3, 5, 7], &["a"], &["x"]), source(3)];
    let good = f.write("good.sarif", &doc(base()));
    let missing = f.0.path().join("missing.sarif");
    let not_json = f.0.path().join("not.sarif");
    std::fs::write(&not_json, "{").unwrap();
    let edited = |name: &str, edit: &dyn Fn(&mut Value)| {
        let mut d = doc(base());
        edit(&mut d);
        f.write(name, &d)
    };
    let step =
        |r: usize, i: usize| format!("/runs/0/results/{r}/codeFlows/0/threadFlows/0/locations/{i}");
    let bad_callee = edited("callee.sarif", &|d| {
        d.pointer_mut(&step(0, 1)).unwrap()["properties"] = json!({"callee": 3});
    });
    let bad_summarized = edited("summarized.sarif", &|d| {
        d.pointer_mut(&step(0, 1)).unwrap()["properties"] = json!({"summarized": "true"});
    });
    for bad in [&missing, &not_json, &bad_callee, &bad_summarized] {
        for (x, y) in [(&good, bad), (bad, &good)] {
            let e = diff_query(x, y, &label_pairs_opts()).unwrap_err();
            assert_eq!(&e.file, bad);
            assert!(matches!(e.kind, ErrorKind::Parse(_)), "{e}");
        }
    }

    // Errors of the canonical form are no error in a path result (result 0), and are in a
    // result of another rule (result 1, given the path result's flow).
    let canon_errors: [(&str, CanonError, &dyn Fn(&mut Value, usize)); 3] = [
        ("range", CanonError::OutOfRange, &|d, r| {
            d["runs"][0]["results"][r]["locations"][0]["logicalLocations"][0]["index"] = json!(1);
        }),
        ("order", CanonError::NotIncreasing, &|d, r| {
            d.pointer_mut(&step(r, 2)).unwrap()["executionOrder"] = json!(2);
        }),
        ("empty", CanonError::EmptyFlow, &|d, r| {
            d["runs"][0]["results"][r]["codeFlows"][0]["threadFlows"][0]["locations"] = json!([]);
        }),
    ];
    for (name, want, edit) in canon_errors {
        let in_path = edited(&format!("{name}_path.sarif"), &|d| edit(d, 0));
        let r = diff_pairs(&good, &in_path);
        assert!(r.identical(), "{name}: {}", r.to_text());
        let in_source = edited(&format!("{name}_source.sarif"), &|d| {
            d["runs"][0]["results"][1]["codeFlows"] =
                d["runs"][0]["results"][0]["codeFlows"].clone();
            edit(d, 1);
        });
        for (x, y) in [(&good, &in_source), (&in_source, &good)] {
            let e = diff_query(x, y, &label_pairs_opts()).unwrap_err();
            assert_eq!(e.file, in_source, "{name}");
            assert!(
                matches!(e.kind, ErrorKind::Canon(k) if k == want),
                "{name}: {e:?}"
            );
        }
    }
}

#[test]
fn label_pairs_text() {
    let f = Files::new();
    let query = || json!({"text": "source -> sink", "results": 1});
    let a = f.write(
        "a.sarif",
        &queried(
            doc(vec![
                flow_labelled(&[3, 5, 7], &["b", "a"], &["x"]),
                source(3),
            ]),
            query(),
        ),
    );
    let b = f.write(
        "b.sarif",
        &queried(
            doc(vec![
                flow_labelled(&[3, 6], &["a"], &["y", "x"]),
                source(3),
                source(4),
            ]),
            query(),
        ),
    );
    let r = diff_pairs(&a, &b);
    let source4 = r#"{"ruleId":"C0003.taint-source","kind":"informational","level":"none","locations":[{"physicalLocation":{"artifactLocation":{"uriBaseId":"SRC0","uri":"a.c"},"region":{"startLine":4}},"logicalLocations":["main"]}],"properties":{"taintLabels":["L"],"taintVertex":"call-arg(_, 0)"}}"#;
    let want = format!(
        "DIFFERENT\nA: {}\nB: {}\nflag: --label-pairs-only\nresults: A 1, B 2\n\
         more in B: 1 results, 0 not shown\n  [A 0, B 1] {source4}\n\
         label pairs: A 2, B 2\n\
         only in A: 1 label pairs, 0 not shown\n  {{\"taintLabel\":\"b\",\"sinkLabel\":\"x\"}}\n\
         only in B: 1 label pairs, 0 not shown\n  {{\"taintLabel\":\"a\",\"sinkLabel\":\"y\"}}\n\
         notifications: A 0, B 0\n\
         invocations: A 0, B 0\n\
         queries: A 1, B 1\n",
        a.display(),
        b.display(),
    );
    assert_eq!(r.to_text(), want);

    let r = diff_pairs(&a, &a);
    let want = format!(
        "IDENTICAL\nA: {0}\nB: {0}\nflag: --label-pairs-only\nresults: A 1, B 1\n\
         label pairs: A 2, B 2\n\
         notifications: A 0, B 0\n\
         invocations: A 0, B 0\n\
         queries: A 1, B 1\n",
        a.display(),
    );
    assert_eq!(r.to_text(), want);

    // A side with no label prints as `null`.
    let c = f.write(
        "c.sarif",
        &queried(
            doc(vec![flow_labelled(&[3, 5, 7], &[], &["x"]), source(3)]),
            query(),
        ),
    );
    let r = diff_pairs(&a, &c);
    let want = format!(
        "DIFFERENT\nA: {}\nB: {}\nflag: --label-pairs-only\nresults: A 1, B 1\n\
         label pairs: A 2, B 1\n\
         only in A: 2 label pairs, 0 not shown\n  {{\"taintLabel\":\"a\",\"sinkLabel\":\"x\"}}\n  \
         {{\"taintLabel\":\"b\",\"sinkLabel\":\"x\"}}\n\
         only in B: 1 label pairs, 0 not shown\n  {{\"taintLabel\":null,\"sinkLabel\":\"x\"}}\n\
         notifications: A 0, B 0\n\
         invocations: A 0, B 0\n\
         queries: A 1, B 1\n",
        a.display(),
        c.display(),
    );
    assert_eq!(r.to_text(), want);
}

#[test]
fn label_pairs_json() {
    let f = Files::new();
    let a = f.write(
        "a.sarif",
        &doc(vec![
            flow_labelled(&[3, 5, 7], &["b", "a"], &["x"]),
            source(3),
        ]),
    );
    let b = f.write(
        "b.sarif",
        &doc(vec![flow_labelled(&[3, 6], &["a"], &["y", "x"]), source(3)]),
    );
    let c = f.write(
        "c.sarif",
        &doc(vec![flow_labelled(&[3, 6], &["a"], &[]), source(3)]),
    );
    for (x, y) in [(&a, &a), (&a, &b), (&a, &c)] {
        let r = diff_pairs(x, y);
        let l = label_pairs(&r);
        let j: Value = serde_json::from_str(&r.to_json()).unwrap();
        let first = r.to_text().lines().next().unwrap().to_string();
        assert_eq!(j["result"], json!(first));
        assert_eq!(j["label_pairs_differ"], json!(r.label_pairs_differ()));
        assert_eq!(j["results_differ"], json!(r.results_differ()));
        assert_eq!(j["endpoints_only"], json!(false));
        let jl = &j["label_pairs"];
        assert_eq!(jl["pairs_a"], json!(l.pairs_a));
        assert_eq!(jl["pairs_b"], json!(l.pairs_b));
        for (side, samples) in [("only_in_a", &l.only_in_a), ("only_in_b", &l.only_in_b)] {
            let rows: Vec<&str> = jl[side]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["row"].as_str().unwrap())
                .collect();
            let want: Vec<&str> = samples.rows.iter().map(|r| r.row.as_str()).collect();
            assert_eq!(rows, want, "{side}");
            assert_eq!(jl[side]["not_shown"], json!(samples.not_shown), "{side}");
        }
    }
    let j: Value = serde_json::from_str(&diff_pairs(&a, &b).to_json()).unwrap();
    assert_eq!(j["result"], json!("DIFFERENT"));
    assert_eq!(j["label_pairs_differ"], json!(2));
    assert_eq!(
        j["label_pairs"]["only_in_a"]["rows"][0]["row"],
        json!(pair("b", "x"))
    );
    let j: Value = serde_json::from_str(&diff_pairs(&a, &c).to_json()).unwrap();
    assert_eq!(
        j["label_pairs"]["only_in_b"]["rows"][0]["row"],
        json!(opt_pair(Some("a"), None))
    );
}

#[test]
fn label_pairs_limit() {
    let f = Files::new();
    // Interned in the reverse of their text order, so atom order is not text order.
    let a = f.write(
        "a.sarif",
        &doc(vec![flow_labelled(
            &[3, 5, 7],
            &["c", "b", "a"],
            &["y", "x"],
        )]),
    );
    let b = f.write(
        "b.sarif",
        &doc(vec![flow_labelled(&[3, 5, 7], &["a"], &["x"])]),
    );
    let all = [
        pair("a", "y"),
        pair("b", "x"),
        pair("b", "y"),
        pair("c", "x"),
        pair("c", "y"),
    ];
    for limit in [0, 1, 4, 5, 20] {
        let opts = Options {
            limit,
            ..label_pairs_opts()
        };
        let r = diff_query(&a, &b, &opts).unwrap();
        assert!(!r.identical(), "limit {limit}");
        assert_eq!(r.label_pairs_differ(), 5, "limit {limit}");
        let l = label_pairs(&r);
        assert_eq!((l.pairs_a, l.pairs_b), (6, 1));
        let shown = limit.min(5);
        assert_eq!(
            only_in(&r),
            (all[..shown].to_vec(), vec![]),
            "limit {limit}"
        );
        assert_eq!(l.only_in_a.not_shown, 5 - shown, "limit {limit}");
        let r = diff_query(&a, &a, &opts).unwrap();
        assert!(r.identical(), "limit {limit}");
    }
}

#[test]
fn label_pairs_swap_is_mirror() {
    let f = Files::new();
    let a = f.write(
        "a.sarif",
        &doc(vec![
            flow_labelled(&[3, 5, 7], &["a", "b"], &["x"]),
            source(3),
        ]),
    );
    let b = f.write(
        "b.sarif",
        &doc(vec![
            flow_labelled(&[3, 5, 7], &["a"], &["x", "y", "z"]),
            source(4),
        ]),
    );
    let ab = diff_pairs(&a, &b);
    let ba = diff_pairs(&b, &a);
    let swap = |s: &crate::Samples| crate::Samples {
        rows: s
            .rows
            .iter()
            .map(|r| crate::Sample {
                row: r.row.clone(),
                count_a: r.count_b,
                count_b: r.count_a,
            })
            .collect(),
        not_shown: s.not_shown,
    };
    let (lab, lba) = (label_pairs(&ab), label_pairs(&ba));
    assert_eq!(lba.only_in_a, swap(&lab.only_in_b));
    assert_eq!(lba.only_in_b, swap(&lab.only_in_a));
    assert_eq!((lba.pairs_a, lba.pairs_b), (lab.pairs_b, lab.pairs_a));
    assert_eq!(ba.more_in_a, swap(&ab.more_in_b));
    assert!(!lab.only_in_a.rows.is_empty() && !lab.only_in_b.rows.is_empty());
}

#[test]
fn old_modes_have_no_label_pairs() {
    let f = Files::new();
    let a = f.write(
        "a.sarif",
        &doc(vec![flow_labelled(&[3, 5, 7], &["a"], &["x"]), source(3)]),
    );
    let b = f.write(
        "b.sarif",
        &doc(vec![flow_labelled(&[3, 6, 7], &["b"], &["y"]), source(3)]),
    );
    for mode in [Mode::Full, Mode::EndpointsOnly] {
        let opts = Options {
            mode,
            ..Options::default()
        };
        for (x, y) in [(&a, &a), (&a, &b)] {
            let r = diff_query(x, y, &opts).unwrap();
            assert_eq!(r.label_pairs, None, "{mode:?}");
            assert_eq!(r.label_pairs_differ(), 0, "{mode:?}");
            let j: Value = serde_json::from_str(&r.to_json()).unwrap();
            assert!(j.get("label_pairs").is_none(), "{mode:?}");
            assert!(j.get("label_pairs_differ").is_none(), "{mode:?}");
            let text = r.to_text();
            assert!(!text.contains("label pairs"), "{mode:?}");
            assert!(!text.contains("--label-pairs-only"), "{mode:?}");
        }
    }
}
