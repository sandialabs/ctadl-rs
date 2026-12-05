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

/// A `C0001.tainted-path` result whose flow visits `lines`, all in `main`, from the source `a`
/// to the sink `x`.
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
            "sinkFunctions": ["snk"],
            "source": source_end("a"),
            "sink": sink_end("x")
        }
    })
}

/// A `C0007.absorbing-function` result whose flow visits `lines`, all in `main`, from the
/// source `source` to argument `argument` of a call to `callee` at the last line, with
/// `callSitesReached` when `call_sites` is given.
fn absorbed_flow(
    lines: &[i64],
    source: &str,
    (callee, argument): (&str, u32),
    call_sites: Option<u32>,
) -> Value {
    let mut r = flow(lines);
    let last = *lines.last().unwrap();
    let vertex = format!("call-arg({last}, {argument})");
    let steps = r["codeFlows"][0]["threadFlows"][0]["locations"]
        .as_array_mut()
        .unwrap();
    steps.last_mut().unwrap()["properties"] = json!({"taintVertex": vertex});
    r["ruleId"] = json!("C0007.absorbing-function");
    r["kind"] = json!("review");
    r["level"] = json!("none");
    r["message"]["text"] = json!(format!(
        "Taint reaches argument {argument} of {callee}, which has no body and no model"
    ));
    r["locations"][0]["physicalLocation"]["region"]["startLine"] = json!(last);
    let p = r["properties"].as_object_mut().unwrap();
    p.remove("sinkFunctions");
    p.remove("sink");
    p.insert("source".into(), source_end(source));
    p.insert(
        "absorbed".into(),
        json!({
            "taintVertex": vertex,
            "owner": format!("function {callee}"),
            "caller": "main",
            "physicalLocations": [{
                "artifactLocation": {"uri": "a.c", "uriBaseId": "SRC0"},
                "region": {"startLine": last}
            }],
            "callee": callee,
            "argument": argument
        }),
    );
    if let Some(n) = call_sites {
        p.insert("callSitesReached".into(), json!(n));
    }
    r
}

/// A path result's `source` named `name`: the vertex `local(<name>)` in `main`, not
/// saturating, with no physical location.
fn source_end(name: &str) -> Value {
    json!({"taintVertex": format!("local({name})"), "owner": "main", "saturating": false})
}

/// A path result's `sink` named `name`: the vertex `local(<name>)` in `main`, with no physical
/// location.
fn sink_end(name: &str) -> Value {
    json!({"taintVertex": format!("local({name})"), "owner": "main"})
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

/// A run's `query` property for the query whose source side is `each` when `each_source` and
/// whose sink side is when `each_sink`.
fn query_of(each_source: bool, each_sink: bool) -> Value {
    let side = |each: bool, s: &str| {
        if each {
            format!("each {s}")
        } else {
            s.to_string()
        }
    };
    json!({
        "text": format!("{} -> {}", side(each_source, "source"), side(each_sink, "sink")),
        "results": 1,
        "eachSource": each_source,
        "eachSink": each_sink
    })
}

/// [`query_of`] for the query whose right side is `absorbing`, `each` when `each_absorbing`.
fn absorbing_query_of(each_source: bool, each_absorbing: bool) -> Value {
    let mut q = query_of(each_source, each_absorbing);
    q["text"] = json!(q["text"].as_str().unwrap().replace("sink", "absorbing"));
    q
}

/// `d` as the answer of `each source -> each sink`.
fn each_each(d: Value) -> Value {
    queried(d, query_of(true, true))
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

/// The options of the full comparison, `--strict`.
fn full_opts() -> Options {
    Options {
        mode: Mode::Full,
        ..Options::default()
    }
}

fn diff(a: &Path, b: &Path) -> Report {
    diff_query(a, b, &full_opts()).unwrap()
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
    // Every step of the flow has properties.
    let with_props = || {
        let mut results = base();
        results[0] = flow_with(&[3, 5, 7], &vec![Some(step_props(12, "snk")); 3]);
        results
    };
    let a = invoked(
        doc(with_props()),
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
    let mut results = with_props();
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
    let mid_props = r#","properties":{"taintVertex":"call-arg(12, 0)","callee":"snk"}"#;
    let last_props = r#","properties":{"summarized":true}"#;
    let result = |mid: i64| {
        format!(
            r#"{{"ruleId":"C0001.tainted-path","kind":"fail","level":"error","locations":[{{"physicalLocation":{{"artifactLocation":{{"uriBaseId":"SRC0","uri":"a.c"}},"region":{{"startLine":3}}}},"logicalLocations":["main"]}}],"codeFlows":[{{"threadFlows":[{{"locations":[{},{},{}]}}]}}],"properties":{{"taintLabels":["L"],"sourceFunctions":["src"],"sinkFunctions":["snk"],"source":{{"taintVertex":"local(a)","owner":"main","saturating":false}},"sink":{{"taintVertex":"local(x)","owner":"main"}}}}}}"#,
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
        "DIFFERENT\nA: {}\nB: {}\nflag: --strict\nresults: A 2, B 2\n\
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
    let opts = full_opts();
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
                ..full_opts()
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
                ..full_opts()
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
        assert_eq!(j["mode"], json!("full"));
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
        ("insn.sarif", with(Some(step_props(13, "snk")))),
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
    // A property the comparison does not read is no difference.
    let other = with(Some(
        json!({"taintVertex": "call-arg(12, 0)", "callee": "snk", "x": 1}),
    ));
    assert!(diff(&a, &f.write("other.sarif", &other)).identical());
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
    let results = || vec![flow(&[3, 5, 7]), source(3)];
    let with = |query: Value| queried(doc(results()), query);
    // A query as a run records it, its form by its text.
    let named = |text: &str, name: Option<&str>, results: u32| {
        let mut q = json!({
            "text": text,
            "results": results,
            "eachSource": text.starts_with("each "),
            "eachSink": text.contains("-> each "),
        });
        if let Some(n) = name {
            q["name"] = json!(n);
        }
        q
    };
    let q = || named("source -> sink", Some("q"), 1);
    let a = f.write("a.sarif", &with(q()));
    let mut two_runs = with(q());
    let run = two_runs["runs"][0].clone();
    two_runs["runs"].as_array_mut().unwrap().push(run);
    let mut second_differs = two_runs.clone();
    second_differs["runs"][1]["properties"]["query"] = named("source -> each sink", Some("q"), 1);
    let two_runs = f.write("two.sarif", &two_runs);
    // Each B against its A, and the query rows A and B each have more of.
    let differing = [
        (
            &a,
            "text.sarif",
            with(named("each source -> sink", Some("q"), 1)),
            (1, 1),
        ),
        (
            &a,
            "name.sarif",
            with(named("source -> sink", Some("r"), 1)),
            (1, 1),
        ),
        (
            &a,
            "unnamed.sarif",
            with(named("source -> sink", None, 1)),
            (1, 1),
        ),
        (&a, "none.sarif", doc(results()), (1, 0)),
        (&two_runs, "second.sarif", second_differs, (1, 1)),
    ]
    .map(|(x, name, b, want)| (x, name, f.write(name, &b), want));
    let mut same = with(named("source -> sink", Some("q"), 7));
    same["runs"][0]["properties"]["other"] = json!(1);
    let same = f.write("same.sarif", &same);
    for mode in [Mode::Full, Mode::Pairs] {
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
            assert_eq!(r.connections_differ(), 0, "{what}");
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

    // A parse error is an error in every mode; a result with no canonical form is one in every
    // mode only when it is not a path result, whose flow pairs mode never makes canonical.
    for mode in [Mode::Full, Mode::Pairs] {
        let opts = Options {
            mode,
            ..Options::default()
        };
        for (bad, canon, in_path) in [
            (&missing, None, false),
            (&not_json, None, false),
            (&bad_callee, None, false),
            (&out_of_range, Some(CanonError::OutOfRange), false),
            (&not_increasing, Some(CanonError::NotIncreasing), true),
            (&empty, Some(CanonError::EmptyFlow), true),
        ] {
            for (x, y) in [(&good, bad), (bad, &good)] {
                if in_path && mode == Mode::Pairs {
                    assert!(diff_query(x, y, &opts).is_ok(), "{}", bad.display());
                    continue;
                }
                let e = diff_query(x, y, &opts).unwrap_err();
                assert_eq!(&e.file, bad);
                match (&e.kind, canon) {
                    (ErrorKind::Parse(_), None) => {}
                    (ErrorKind::Canon(k), Some(c)) => assert_eq!(*k, c),
                    (k, c) => panic!("{mode:?}: {k:?} for {c:?}"),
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
/// it against lacking it. It is printed.
#[test]
fn sink_labels_compared() {
    let f = Files::new();
    let with = |labels: Option<Value>| {
        let mut r = flow(&[3, 5, 7]);
        if let Some(l) = labels {
            r["properties"]["sinkLabels"] = l;
        }
        doc(vec![r, source(3)])
    };
    let a = f.write("a.sarif", &with(Some(json!(["S", "T"]))));
    let permuted = f.write("permuted.sarif", &with(Some(json!(["T", "S"]))));
    assert!(diff(&a, &permuted).identical());

    let lacking = f.write("lacking.sarif", &with(None));
    let lacking_too = f.write("lacking_too.sarif", &with(None));
    assert!(diff(&lacking, &lacking_too).identical());

    let changed = f.write("changed.sarif", &with(Some(json!(["S", "U"]))));
    for b in [&lacking, &changed] {
        let r = diff(&a, b);
        let what = b.display().to_string();
        assert_eq!(counts(&r), (vec![(1, 0)], vec![(0, 1)]), "{what}");
        let j: Value = serde_json::from_str(&r.to_json()).unwrap();
        let row = j["more_in_a"]["rows"][0]["row"].as_str().unwrap();
        assert!(row.contains(r#""sinkLabels":["S","T"]"#), "{what}: {row}");
        assert!(r.to_text().contains(r#""sinkLabels":["S","T"]"#), "{what}");
    }
}

/// A path result's end, located at `lines` of `a.c`.
fn end(vertex: &str, owner: &str, lines: &[i64]) -> Value {
    let physical: Vec<Value> = lines
        .iter()
        .map(|l| {
            json!({
                "artifactLocation": {"uri": "a.c", "uriBaseId": "SRC0"},
                "region": {"startLine": l}
            })
        })
        .collect();
    json!({"taintVertex": vertex, "owner": owner, "physicalLocations": physical})
}

#[test]
fn ends_compared() {
    let f = Files::new();
    let with = |edit: &dyn Fn(&mut Value)| {
        let mut r = flow(&[3, 5, 7]);
        let mut src = end("call-arg(12, 0)", "function main", &[3, 4]);
        src["saturating"] = json!(false);
        r["properties"]["source"] = src;
        r["properties"]["sink"] = end("local(x)", "function main", &[7]);
        edit(&mut r);
        each_each(doc(vec![r, source(3)]))
    };
    let a = f.write("a.sarif", &with(&|_| {}));

    let same: [(&str, &dyn Fn(&mut Value)); 1] = [("reordered", &|r| {
        r["properties"]["source"]["physicalLocations"]
            .as_array_mut()
            .unwrap()
            .reverse()
    })];
    for (name, e) in same {
        let b = f.write(&format!("{name}.sarif"), &with(e));
        assert!(diff(&a, &b).identical(), "{name}");
        assert!(diff_pairs(&a, &b).identical(), "{name}");
    }

    let changed: [(&str, &dyn Fn(&mut Value)); 6] = [
        ("instruction", &|r| {
            r["properties"]["source"]["taintVertex"] = json!("call-arg(99, 0)")
        }),
        ("owner", &|r| {
            r["properties"]["source"]["owner"] = json!("global g")
        }),
        ("vertex", &|r| {
            r["properties"]["sink"]["taintVertex"] = json!("local(y)")
        }),
        ("saturating", &|r| {
            r["properties"]["source"]["saturating"] = json!(true)
        }),
        ("physical", &|r| {
            r["properties"]["sink"]["physicalLocations"][0]["region"]["startLine"] = json!(8)
        }),
        ("no_physical", &|r| {
            r["properties"]["sink"]
                .as_object_mut()
                .unwrap()
                .remove("physicalLocations");
        }),
    ];
    for (name, e) in changed {
        let b = f.write(&format!("{name}.sarif"), &with(e));
        let r = diff(&a, &b);
        assert_eq!(counts(&r), (vec![(1, 0)], vec![(0, 1)]), "{name}");
        let row = &r.more_in_a.rows[0].row;
        assert!(
            row.contains(
                r#""source":{"taintVertex":"call-arg(12, 0)","owner":"function main","saturating":false,"physicalLocations":["#
            ),
            "{name}: {row}"
        );
        let r = diff_pairs(&a, &b);
        assert_eq!(r.results_differ(), 0, "{name}");
        assert_eq!(
            (
                connections(&r).only_in_a.total(),
                connections(&r).only_in_b.total()
            ),
            (1, 1),
            "{name}"
        );
    }

    // A source result's `saturating` is compared in every mode.
    let sat = |s: bool| {
        let mut r = source(3);
        r["properties"]["saturating"] = json!(s);
        doc(vec![flow(&[3, 5, 7]), r])
    };
    let unsat = f.write("unsat.sarif", &sat(false));
    let sat = f.write("sat.sarif", &sat(true));
    for r in [diff(&unsat, &sat), diff_pairs(&unsat, &sat)] {
        assert_eq!(counts(&r), (vec![(1, 0)], vec![(0, 1)]));
        assert!(r.more_in_b.rows[0].row.contains(r#""saturating":true"#));
    }
}

/// [`flow`] from the source named `source` to the sink named `sink`.
fn flow_between(lines: &[i64], source: &str, sink: &str) -> Value {
    let mut r = flow(lines);
    r["properties"]["source"] = source_end(source);
    r["properties"]["sink"] = sink_end(sink);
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

/// A `C0004.taint-sink` result in `main`, at `line`.
fn sink(line: i64) -> Value {
    let mut r = source(line);
    r["ruleId"] = json!("C0004.taint-sink");
    r["message"]["text"] = json!("a sink");
    r
}

/// The notification that counts path results with no code flow.
fn path_without_code_flow() -> Value {
    json!({
        "descriptor": {"id": "CTADL0103.path-without-code-flow"},
        "level": "note",
        "message": {"id": "paths-without-code-flow", "text": "1 path has no code flow"},
        "properties": {"paths": 1}
    })
}

/// What pairs mode compares of `d` beside its connections: `d` without its path results, those
/// of `C0001.tainted-path` and kind `fail`, given or absent, without the `taintLabels` of its
/// source and sink results, and without its notifications that count path results with no
/// code flow.
fn pairs_rest(d: &Value) -> Value {
    let mut d = d.clone();
    for run in d["runs"].as_array_mut().unwrap() {
        let results = run["results"].as_array_mut().unwrap();
        results.retain(|r| {
            r["ruleId"] != "C0001.tainted-path" || r.get("kind").is_some_and(|k| k != "fail")
        });
        for r in results {
            if (r["ruleId"] == "C0003.taint-source" || r["ruleId"] == "C0004.taint-sink")
                && let Some(p) = r.get_mut("properties").and_then(Value::as_object_mut)
            {
                p.remove("taintLabels");
            }
        }
        for inv in run
            .get_mut("invocations")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let Some(ns) = inv
                .get_mut("toolExecutionNotifications")
                .and_then(Value::as_array_mut)
            {
                ns.retain(|n| n["descriptor"]["id"] != "CTADL0103.path-without-code-flow");
            }
        }
    }
    d
}

fn pairs_opts() -> Options {
    Options {
        mode: Mode::Pairs,
        ..Options::default()
    }
}

fn diff_pairs(a: &Path, b: &Path) -> Report {
    diff_query(a, b, &pairs_opts()).unwrap()
}

/// A connection as the report prints it, with the source named `source` and the sink named
/// `sink`, each when given.
fn conn(source: Option<&str>, sink: Option<&str>) -> String {
    let mut m = serde_json::Map::new();
    if let Some(s) = source {
        m.insert("source".into(), source_end(s));
    }
    if let Some(s) = sink {
        m.insert("sink".into(), sink_end(s));
    }
    Value::Object(m).to_string()
}

/// A connection of absorbing results as the report prints it, with the source named `source`
/// and the absorption `(callee, argument)`, each when given.
fn absorption_conn(source: Option<&str>, absorbed: Option<(&str, u32)>) -> String {
    let mut m = serde_json::Map::new();
    if let Some(s) = source {
        m.insert("source".into(), source_end(s));
    }
    if let Some((callee, argument)) = absorbed {
        m.insert(
            "absorbed".into(),
            json!({"callee": callee, "argument": argument}),
        );
    }
    Value::Object(m).to_string()
}

/// [`conn`] with both ends.
fn pair(source: &str, sink: &str) -> String {
    conn(Some(source), Some(sink))
}

fn connections(r: &Report) -> &crate::Connections {
    r.connections.as_ref().expect("connections are compared")
}

/// The number of distinct connections of each file.
fn connection_counts(r: &Report) -> (usize, usize) {
    let c = connections(r);
    (c.connections_a, c.connections_b)
}

/// The connections shown only in A, and only in B.
fn only_in(r: &Report) -> (Vec<String>, Vec<String>) {
    let rows = |s: &crate::Samples| {
        assert!(s.rows.iter().all(|r| (r.count_a + r.count_b) == 1));
        s.rows.iter().map(|r| r.row.clone()).collect()
    };
    let c = connections(r);
    (rows(&c.only_in_a), rows(&c.only_in_b))
}

/// The steps, lines, labels, functions, primary location and kind of a path result are no
/// difference; only its ends are.
#[test]
fn connections_ignore_paths() {
    let f = Files::new();
    let a = f.write(
        "a.sarif",
        &each_each(doc(vec![flow_between(&[3, 5, 7], "a", "x"), source(3)])),
    );
    // Other steps, lines and step properties, another `sourceFunctions`, `taintLabels`,
    // `sinkLabels` and `taintVertices`, and two path results, the second with no `kind`, which
    // reads as `fail`.
    let mut moved = flow_between(&[4, 6], "a", "x");
    moved["codeFlows"][0]["threadFlows"][0]["locations"][1]["properties"] = step_props(12, "snk");
    moved["properties"]["sourceFunctions"] = json!(["other"]);
    moved["properties"]["taintLabels"] = json!(["M"]);
    moved["properties"]["sinkLabels"] = json!(["S"]);
    moved["properties"]["taintVertices"] = json!(["local(z)"]);
    let mut no_kind = flow_between(&[9, 8, 7, 6], "a", "x");
    no_kind.as_object_mut().unwrap().remove("kind");
    no_kind.as_object_mut().unwrap().remove("codeFlows");
    let b = f.write("b.sarif", &each_each(doc(vec![source(3), no_kind, moved])));
    let r = diff_pairs(&a, &b);
    assert!(r.identical(), "{}", r.to_text());
    assert_eq!(connection_counts(&r), (1, 1));
    assert_eq!((r.results_a, r.results_b), (1, 1));
    assert!(!diff(&a, &b).identical());
}

#[test]
fn connections_are_a_set() {
    let f = Files::new();
    let file = |name: &str, results: Vec<Value>| f.write(name, &each_each(doc(results)));
    // Each path result gives one connection; a repeated one counts once.
    let a = file(
        "a.sarif",
        vec![
            flow_between(&[3, 5, 7], "a", "x"),
            flow_between(&[3, 5, 7], "a", "y"),
        ],
    );
    let b = file(
        "b.sarif",
        vec![
            flow_between(&[3, 6, 7], "a", "y"),
            flow_between(&[3, 5, 7], "a", "x"),
            flow_between(&[3, 5, 7], "a", "x"),
        ],
    );
    let r = diff_pairs(&a, &b);
    assert!(r.identical(), "{}", r.to_text());
    assert_eq!(connection_counts(&r), (2, 2));

    // Ends are not paired across path results.
    let a = file(
        "a2.sarif",
        vec![
            flow_between(&[3, 5, 7], "a", "x"),
            flow_between(&[3, 5, 7], "b", "y"),
        ],
    );
    let b = file(
        "b2.sarif",
        vec![
            flow_between(&[3, 5, 7], "a", "y"),
            flow_between(&[3, 5, 7], "b", "x"),
        ],
    );
    let r = diff_pairs(&a, &b);
    assert!(!r.identical());
    assert_eq!(
        only_in(&r),
        (
            vec![pair("a", "x"), pair("b", "y")],
            vec![pair("a", "y"), pair("b", "x")]
        )
    );
    assert_eq!(connection_counts(&r), (2, 2));
    assert_eq!(r.connections_differ(), 4);

    // A connection given in two runs counts once. The second run records no query, so the
    // files have the same query rows.
    let mut two_runs = each_each(doc(vec![flow_between(&[3, 5, 7], "a", "x")]));
    let mut run = two_runs["runs"][0].clone();
    run.as_object_mut().unwrap().remove("properties");
    two_runs["runs"].as_array_mut().unwrap().push(run);
    let a = f.write("runs.sarif", &two_runs);
    let b = file("one.sarif", vec![flow_between(&[3, 5, 7], "a", "x")]);
    let r = diff_pairs(&a, &b);
    assert!(r.identical(), "{}", r.to_text());
    assert_eq!(connection_counts(&r), (1, 1));
}

/// A path result from the call numbered `insn` of `read`, made in `caller`, to the sink `x`.
/// The source has no physical location.
fn flow_from_call(insn: u32, caller: &str) -> Value {
    let mut r = flow_between(&[3, 5, 7], "a", "x");
    r["properties"]["source"] = json!({
        "taintVertex": format!("call-arg({insn}, -1)"),
        "owner": "function read",
        "caller": caller,
        "saturating": false
    });
    r
}

/// An end's instruction id and its `caller` are part of it, by default and under `--strict`,
/// and an absent caller is not a name. So two calls of one function are two ends, in one
/// caller or in two, with or without a physical location.
#[test]
fn call_and_caller_are_part_of_an_end() {
    let f = Files::new();
    let file = |name: &str, results: Vec<Value>| f.write(name, &each_each(doc(results)));
    let main = file("main.sarif", vec![flow_from_call(1, "main")]);
    let mut bare = flow_from_call(1, "main");
    bare["properties"]["source"]
        .as_object_mut()
        .unwrap()
        .remove("caller");
    for (name, other) in [
        ("other-caller.sarif", flow_from_call(1, "other")),
        ("other-call.sarif", flow_from_call(2, "main")),
        ("no-caller.sarif", bare),
    ] {
        let b = file(name, vec![other]);
        let r = diff_pairs(&main, &b);
        assert_eq!(r.connections_differ(), 2, "{name}: {}", r.to_text());
        assert_eq!(diff(&main, &b).results_differ(), 2, "{name}");
    }

    // A file with both calls has two connections, and losing one is reported.
    let both = file(
        "both.sarif",
        vec![flow_from_call(1, "main"), flow_from_call(2, "main")],
    );
    let r = diff_pairs(&both, &main);
    assert_eq!(connection_counts(&r), (2, 1));
    let (only_a, only_b) = only_in(&r);
    assert_eq!((only_a.len(), only_b.len()), (1, 0));
    assert!(only_a[0].contains(r#""taintVertex":"call-arg(2, -1)""#));
    assert!(only_a[0].contains(r#""caller":"main""#));

    let mut wrong = flow_from_call(1, "main");
    wrong["properties"]["source"]["caller"] = json!(3);
    let wrong = file("wrong.sarif", vec![wrong]);
    assert!(diff_query(&main, &wrong, &pairs_opts()).is_err());
}

/// An end's physical locations are a set: their order and repeats are no difference.
#[test]
fn connection_physical_locations_are_a_set() {
    let f = Files::new();
    let with = |lines: &[i64]| {
        let mut r = flow(&[3, 5, 7]);
        r["properties"]["source"] = end("local(a)", "main", lines);
        each_each(doc(vec![r]))
    };
    let a = f.write("a.sarif", &with(&[3, 4]));
    let b = f.write("b.sarif", &with(&[4, 3, 4]));
    assert!(diff_pairs(&a, &b).identical());
    assert!(!diff(&a, &b).identical());
    let c = f.write("c.sarif", &with(&[3]));
    assert_eq!(diff_pairs(&a, &c).connections_differ(), 2);
}

/// A path result without `source` or `sink` is an error when connections are compared, under
/// every form, and is compared whole otherwise. A file without path results needs neither.
#[test]
fn missing_end_is_an_error() {
    let f = Files::new();
    let forms = [(true, true), (true, false), (false, true), (false, false)];
    for (each_source, each_sink) in forms {
        let file = |name: &str, results: Vec<Value>| {
            let d = queried(doc(results), query_of(each_source, each_sink));
            f.write(&format!("{each_source}_{each_sink}_{name}"), &d)
        };
        let good = file("good.sarif", vec![flow(&[3, 5, 7]), source(3)]);
        for key in ["source", "sink"] {
            let mut lacking = flow(&[3, 5, 7]);
            lacking["properties"].as_object_mut().unwrap().remove(key);
            let bad = file(&format!("no_{key}.sarif"), vec![lacking, source(3)]);
            let what = format!("{each_source} {each_sink} {key}");
            for (x, y) in [(&good, &bad), (&bad, &good), (&bad, &bad)] {
                let e = diff_query(x, y, &pairs_opts()).unwrap_err();
                assert_eq!(e.file, bad, "{what}");
                assert!(matches!(e.kind, ErrorKind::MissingEnd), "{what}: {e:?}");
                let msg = e.to_string();
                assert!(msg.starts_with(&bad.display().to_string()), "{msg}");
                assert!(msg.contains("--strict"), "{msg}");
            }
            assert_eq!(counts(&diff(&good, &bad)), (vec![(1, 0)], vec![(0, 1)]));
            assert!(diff(&bad, &bad).identical(), "{what}");
        }

        // An `open` or `notApplicable` path-rule result has no properties, nor need a result
        // of another rule; a file without path results needs no ends.
        let mut bare_source = source(3);
        bare_source.as_object_mut().unwrap().remove("properties");
        let fine = file(
            "fine.sarif",
            vec![
                path_rule_result("open"),
                path_rule_result("notApplicable"),
                bare_source,
            ],
        );
        let r = diff_pairs(&fine, &good);
        assert_eq!(connection_counts(&r), (0, 1));
        let none = file("none.sarif", vec![]);
        let r = diff_pairs(&none, &none);
        assert!(r.identical());
        assert_eq!((connection_counts(&r), r.results_a), ((0, 0), 0));
    }
    // No string `C0001.tainted-path` or `fail` anywhere in either file, nor a query.
    let c = f.write("c.sarif", &doc(vec![source(3)]));
    let r = diff_pairs(&c, &c);
    assert!(r.identical(), "{}", r.to_text());
    assert_eq!(connection_counts(&r), (0, 0));
}

/// Under every absorbing form, an absorbing result, of `C0007.absorbing-function` and kind
/// `review`, without `source` or `absorbed` is an error when connections are compared, and is
/// compared whole otherwise. The rule's `open` and `notApplicable` results have no properties,
/// and an older `ctadl query`'s `C0007` results, of kind `informational` with
/// `taintedFormals`, are compared whole. Separate only while red: these are cases of
/// `missing_end_is_an_error`.
#[test]
#[ignore = "red: phase 13"]
fn a_missing_absorbed_end_is_an_error() {
    let f = Files::new();
    let forms = [(true, true), (true, false), (false, true), (false, false)];
    for (each_source, each_absorbing) in forms {
        let file = |name: &str, results: Vec<Value>| {
            let d = queried(
                doc(results),
                absorbing_query_of(each_source, each_absorbing),
            );
            f.write(&format!("{each_source}_{each_absorbing}_{name}"), &d)
        };
        let calls = each_absorbing.then_some(1);
        let absorbed = || absorbed_flow(&[3, 5, 7], "a", ("log", 0), calls);
        let good = file("good.sarif", vec![absorbed(), source(3)]);
        for key in ["source", "absorbed"] {
            let mut lacking = absorbed();
            lacking["properties"].as_object_mut().unwrap().remove(key);
            let bad = file(&format!("no_{key}.sarif"), vec![lacking, source(3)]);
            let what = format!("{each_source} {each_absorbing} {key}");
            for (x, y) in [(&good, &bad), (&bad, &good), (&bad, &bad)] {
                let e = diff_query(x, y, &pairs_opts()).unwrap_err();
                assert_eq!(e.file, bad, "{what}");
                assert!(matches!(e.kind, ErrorKind::MissingEnd), "{what}: {e:?}");
                let msg = e.to_string();
                assert!(msg.starts_with(&bad.display().to_string()), "{msg}");
                assert!(msg.contains("--strict"), "{msg}");
            }
            assert_eq!(counts(&diff(&good, &bad)), (vec![(1, 0)], vec![(0, 1)]));
            assert!(diff(&bad, &bad).identical(), "{what}");
        }

        let status = |kind: &str| {
            let mut r = path_rule_result(kind);
            r["ruleId"] = json!("C0007.absorbing-function");
            r
        };
        let old = |formals: Value| {
            json!({
                "ruleId": "C0007",
                "kind": "informational",
                "level": "none",
                "message": {"text": "Absorbing function: main receives tainted data"},
                "locations": [{"logicalLocations": [{"index": 0}]}],
                "properties": {"taintedFormals": formals}
            })
        };
        let fine = |formals: Value| {
            vec![
                status("open"),
                status("notApplicable"),
                old(formals),
                source(3),
            ]
        };
        let a = file("fine_a.sarif", fine(json!({"0": ["L"]})));
        let b = file("fine_b.sarif", fine(json!({"0": ["M"]})));
        let what = format!("{each_source} {each_absorbing} fine");
        let r = diff_pairs(&a, &good);
        assert_eq!(connection_counts(&r), (0, 1), "{what}");
        let r = diff_pairs(&a, &b);
        assert_eq!(counts(&r), (vec![(1, 0)], vec![(0, 1)]), "{what}");
        assert_eq!(connection_counts(&r), (0, 0), "{what}");
    }
}

/// Apart from the path results, the `taintLabels` of source and sink results, and the
/// notification counting path results with no code flow, a file is compared as in the full
/// comparison.
#[test]
fn connections_rest_in_full() {
    let f = Files::new();
    let with = |results: Vec<Value>, ok: bool, level: &str| {
        each_each(invoked(
            doc(results),
            vec![invocation(
                ok,
                Some(0),
                vec![notification("N1", level, "f"), path_without_code_flow()],
            )],
        ))
    };
    // Each side's path results differ in steps only, so the rest is all that differs.
    let results =
        |lines: &[i64]| vec![flow_between(lines, "a", "x"), source(3), source(9), sink(7)];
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
        let fa = f.write(&format!("{name}_fa.sarif"), &pairs_rest(&a));
        let fb = f.write(&format!("{name}_fb.sarif"), &pairs_rest(&b));
        let r = diff_pairs(&pa, &pb);
        assert!(!r.identical(), "{name}");
        assert_eq!(r.connections_differ(), 0, "{name}");
        assert_eq!((r.notifications_a, r.notifications_b), (1, 1), "{name}");
        let full = diff(&fa, &fb);
        assert!(!full.identical(), "{name}");
        let rest = Report {
            a: full.a.clone(),
            b: full.b.clone(),
            mode: Mode::Full,
            connections: None,
            ..r
        };
        assert_eq!(rest, full, "{name}");
    }
}

/// Two absorbing runs that differ only in a result's `callSitesReached` give the same
/// connections and are equal when compared by those, and differ in that result compared
/// whole. Separate only while red: this is a case of `connections_rest_in_full`.
#[test]
#[ignore = "red: phase 13"]
fn call_sites_reached_differs_only_under_strict() {
    let f = Files::new();
    let with = |calls: u32| {
        let d = queried(
            doc(vec![
                absorbed_flow(&[3, 5, 7], "a", ("log", 0), Some(calls)),
                source(3),
            ]),
            absorbing_query_of(true, true),
        );
        f.write(&format!("calls_{calls}.sarif"), &d)
    };
    let (one, two) = (with(1), with(2));
    let r = diff_pairs(&one, &two);
    assert!(r.identical(), "{}", r.to_text());
    assert_eq!(connection_counts(&r), (1, 1));
    assert_eq!((r.results_a, r.results_b), (1, 1));
    assert_eq!(counts(&diff(&one, &two)), (vec![(1, 0)], vec![(0, 1)]));
}

#[test]
fn pairs_errors() {
    let f = Files::new();
    let base = || vec![flow_between(&[3, 5, 7], "a", "x"), source(3)];
    let good = f.write("good.sarif", &each_each(doc(base())));
    let missing = f.0.path().join("missing.sarif");
    let not_json = f.0.path().join("not.sarif");
    std::fs::write(&not_json, "{").unwrap();
    let edited = |name: &str, edit: &dyn Fn(&mut Value)| {
        let mut d = each_each(doc(base()));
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
    let bad_flag = edited("flag.sarif", &|d| {
        d["runs"][0]["properties"]["query"]["eachSink"] = json!("yes");
    });
    for bad in [&missing, &not_json, &bad_callee, &bad_summarized, &bad_flag] {
        for (x, y) in [(&good, bad), (bad, &good)] {
            let e = diff_query(x, y, &pairs_opts()).unwrap_err();
            assert_eq!(&e.file, bad);
            assert!(matches!(e.kind, ErrorKind::Parse(_)), "{e}");
        }
    }

    // A recorded query without its form is an error, even with no path result; with no
    // recorded query a file is `any -> any`.
    for flag in ["eachSource", "eachSink"] {
        for results in [base(), vec![source(3)]] {
            let mut d = each_each(doc(results));
            d["runs"][0]["properties"]["query"]
                .as_object_mut()
                .unwrap()
                .remove(flag);
            let bad = f.write(&format!("no_{flag}.sarif"), &d);
            for (x, y) in [(&good, &bad), (&bad, &good)] {
                let e = diff_query(x, y, &pairs_opts()).unwrap_err();
                assert_eq!(e.file, bad, "{flag}");
                assert!(matches!(e.kind, ErrorKind::MissingForm), "{flag}: {e:?}");
                let msg = e.to_string();
                assert!(msg.starts_with(&bad.display().to_string()), "{msg}");
                assert!(msg.contains("--strict"), "{msg}");
            }
            assert!(diff(&bad, &bad).identical(), "{flag}");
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
            let e = diff_query(x, y, &pairs_opts()).unwrap_err();
            assert_eq!(e.file, in_source, "{name}");
            assert!(
                matches!(e.kind, ErrorKind::Canon(k) if k == want),
                "{name}: {e:?}"
            );
        }
    }
}

#[test]
fn connections_text() {
    let f = Files::new();
    let a = f.write(
        "a.sarif",
        &each_each(doc(vec![
            flow_between(&[3, 5, 7], "b", "x"),
            flow_between(&[3, 5, 7], "a", "x"),
            source(3),
        ])),
    );
    let b = f.write(
        "b.sarif",
        &each_each(doc(vec![
            flow_between(&[3, 6], "a", "y"),
            flow_between(&[3, 6], "a", "x"),
            source(3),
            source(4),
        ])),
    );
    let r = diff_pairs(&a, &b);
    // A source result is printed without its `taintLabels`.
    let source4 = r#"{"ruleId":"C0003.taint-source","kind":"informational","level":"none","locations":[{"physicalLocation":{"artifactLocation":{"uriBaseId":"SRC0","uri":"a.c"},"region":{"startLine":4}},"logicalLocations":["main"]}],"properties":{"taintVertex":"call-arg(12, 0)"}}"#;
    let want = format!(
        "DIFFERENT\nA: {}\nB: {}\nresults: A 1, B 2\n\
         more in B: 1 results, 0 not shown\n  [A 0, B 1] {source4}\n\
         connections: A 2, B 2\n\
         only in A: 1 connections, 0 not shown\n  {}\n\
         only in B: 1 connections, 0 not shown\n  {}\n\
         notifications: A 0, B 0\n\
         invocations: A 0, B 0\n\
         queries: A 1, B 1\n",
        a.display(),
        b.display(),
        pair("b", "x"),
        pair("a", "y"),
    );
    assert_eq!(r.to_text(), want);

    let r = diff_pairs(&a, &a);
    let want = format!(
        "IDENTICAL\nA: {0}\nB: {0}\nresults: A 1, B 1\n\
         connections: A 2, B 2\n\
         notifications: A 0, B 0\n\
         invocations: A 0, B 0\n\
         queries: A 1, B 1\n",
        a.display(),
    );
    assert_eq!(r.to_text(), want);

    // Under `any -> any` a connection is `{}`.
    let c = f.write("c.sarif", &doc(vec![flow(&[3, 5, 7])]));
    let d = f.write("d.sarif", &doc(vec![]));
    let r = diff_pairs(&c, &d);
    let want = format!(
        "DIFFERENT\nA: {}\nB: {}\nresults: A 0, B 0\n\
         connections: A 1, B 0\n\
         only in A: 1 connections, 0 not shown\n  {{}}\n\
         notifications: A 0, B 0\n\
         invocations: A 0, B 0\n\
         queries: A 0, B 0\n",
        c.display(),
        d.display(),
    );
    assert_eq!(r.to_text(), want);
}

#[test]
fn connections_json() {
    let f = Files::new();
    let file = |name: &str, results: Vec<Value>| f.write(name, &each_each(doc(results)));
    let a = file(
        "a.sarif",
        vec![
            flow_between(&[3, 5, 7], "b", "x"),
            flow_between(&[3, 5, 7], "a", "x"),
            source(3),
        ],
    );
    let b = file(
        "b.sarif",
        vec![
            flow_between(&[3, 6], "a", "y"),
            flow_between(&[3, 6], "a", "x"),
            source(3),
        ],
    );
    let c = file("c.sarif", vec![source(3)]);
    for (x, y) in [(&a, &a), (&a, &b), (&a, &c)] {
        let r = diff_pairs(x, y);
        let l = connections(&r);
        let j: Value = serde_json::from_str(&r.to_json()).unwrap();
        let first = r.to_text().lines().next().unwrap().to_string();
        assert_eq!(j["result"], json!(first));
        assert_eq!(j["mode"], json!("pairs"));
        assert_eq!(j["connections_differ"], json!(r.connections_differ()));
        assert_eq!(j["results_differ"], json!(r.results_differ()));
        let jl = &j["connections"];
        assert_eq!(jl["connections_a"], json!(l.connections_a));
        assert_eq!(jl["connections_b"], json!(l.connections_b));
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
    assert_eq!(j["connections_differ"], json!(2));
    assert_eq!(
        j["connections"]["only_in_a"]["rows"][0]["row"],
        json!(pair("b", "x"))
    );
    let j: Value = serde_json::from_str(&diff_pairs(&a, &c).to_json()).unwrap();
    assert_eq!(j["connections"]["connections_b"], json!(0));
    assert_eq!(j["connections_differ"], json!(2));
}

#[test]
fn connections_limit() {
    let f = Files::new();
    // Interned in the reverse of their text order, so atom order is not text order.
    let mut results = Vec::new();
    for source in ["c", "b", "a"] {
        for sink in ["y", "x"] {
            results.push(flow_between(&[3, 5, 7], source, sink));
        }
    }
    let a = f.write("a.sarif", &each_each(doc(results)));
    let b = f.write(
        "b.sarif",
        &each_each(doc(vec![flow_between(&[3, 5, 7], "a", "x")])),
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
            ..pairs_opts()
        };
        let r = diff_query(&a, &b, &opts).unwrap();
        assert!(!r.identical(), "limit {limit}");
        assert_eq!(r.connections_differ(), 5, "limit {limit}");
        assert_eq!(connection_counts(&r), (6, 1));
        let shown = limit.min(5);
        assert_eq!(
            only_in(&r),
            (all[..shown].to_vec(), vec![]),
            "limit {limit}"
        );
        assert_eq!(
            connections(&r).only_in_a.not_shown,
            5 - shown,
            "limit {limit}"
        );
        let r = diff_query(&a, &a, &opts).unwrap();
        assert!(r.identical(), "limit {limit}");
    }
}

#[test]
fn connections_swap_is_mirror() {
    let f = Files::new();
    let a = f.write(
        "a.sarif",
        &each_each(doc(vec![
            flow_between(&[3, 5, 7], "a", "x"),
            flow_between(&[3, 5, 7], "b", "x"),
            source(3),
        ])),
    );
    let b = f.write(
        "b.sarif",
        &each_each(doc(vec![
            flow_between(&[3, 5, 7], "a", "x"),
            flow_between(&[3, 5, 7], "a", "y"),
            flow_between(&[3, 5, 7], "a", "z"),
            source(4),
        ])),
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
    let (cab, cba) = (connections(&ab), connections(&ba));
    assert_eq!(cba.only_in_a, swap(&cab.only_in_b));
    assert_eq!(cba.only_in_b, swap(&cab.only_in_a));
    assert_eq!(
        (cba.connections_a, cba.connections_b),
        (cab.connections_b, cab.connections_a)
    );
    assert_eq!(ba.more_in_a, swap(&ab.more_in_b));
    assert!(!cab.only_in_a.rows.is_empty() && !cab.only_in_b.rows.is_empty());
}

#[test]
fn pairs_is_the_default() {
    assert_eq!(Mode::default(), Mode::Pairs);
    assert_eq!(Options::default().mode, Mode::Pairs);
}

#[test]
fn full_mode_has_no_connections() {
    let f = Files::new();
    let a = f.write(
        "a.sarif",
        &each_each(doc(vec![flow_between(&[3, 5, 7], "a", "x"), source(3)])),
    );
    let b = f.write(
        "b.sarif",
        &each_each(doc(vec![flow_between(&[3, 6, 7], "b", "y"), source(3)])),
    );
    for (x, y) in [(&a, &a), (&a, &b)] {
        let r = diff(x, y);
        assert_eq!(r.mode, Mode::Full);
        assert_eq!(r.connections, None);
        assert_eq!(r.connections_differ(), 0);
        let j: Value = serde_json::from_str(&r.to_json()).unwrap();
        assert_eq!(j["mode"], json!("full"));
        assert!(j.get("connections").is_none());
        assert!(j.get("connections_differ").is_none());
        let text = r.to_text();
        assert!(!text.contains("connections"));
        assert_eq!(text.lines().nth(3), Some("flag: --strict"), "{text}");
        let text = diff_pairs(x, y).to_text();
        assert!(!text.contains("flag:"), "{text}");
    }
}

/// A connection is cut down by the form of the query the files record, and files of
/// different forms are compared by both ends. Source and sink results are compared without
/// their `taintLabels`, but with their `saturating`, and the notification counting path results
/// with no code flow is not compared.
#[test]
fn connections_by_form() {
    let f = Files::new();
    let n = std::cell::Cell::new(0);
    let file = |form: Option<(bool, bool)>, d: Value| {
        n.set(n.get() + 1);
        let d = match form {
            Some((s, k)) => queried(d, query_of(s, k)),
            None => d,
        };
        f.write(&format!("{}.sarif", n.get()), &d)
    };
    let paths = |form, ends: &[(&str, &str)]| {
        let results = ends
            .iter()
            .map(|(s, k)| flow_between(&[3, 5, 7], s, k))
            .collect();
        file(form, doc(results))
    };
    // (what, A, B, connections only in A, only in B, queries differing)
    type Row = (
        &'static str,
        PathBuf,
        PathBuf,
        Vec<String>,
        Vec<String>,
        usize,
    );
    let each_any = Some((true, false));
    let any_each = Some((false, true));
    let any_any = Some((false, false));
    let src = |s: &str| conn(Some(s), None);
    let snk = |k: &str| conn(None, Some(k));
    let rows: Vec<Row> = vec![
        (
            "each -> any, changed sink",
            paths(each_any, &[("a", "x")]),
            paths(each_any, &[("a", "y")]),
            vec![],
            vec![],
            0,
        ),
        (
            "each -> any, changed source",
            paths(each_any, &[("a", "x")]),
            paths(each_any, &[("b", "x")]),
            vec![src("a")],
            vec![src("b")],
            0,
        ),
        (
            "any -> each, changed source",
            paths(any_each, &[("a", "x")]),
            paths(any_each, &[("b", "x")]),
            vec![],
            vec![],
            0,
        ),
        (
            "any -> each, changed sink",
            paths(any_each, &[("a", "x")]),
            paths(any_each, &[("a", "y")]),
            vec![snk("x")],
            vec![snk("y")],
            0,
        ),
        (
            "any -> any, other ends",
            paths(any_any, &[("a", "x"), ("b", "y")]),
            paths(any_any, &[("c", "z")]),
            vec![],
            vec![],
            0,
        ),
        (
            "no query, other ends",
            paths(None, &[("a", "x")]),
            paths(any_any, &[("c", "z")]),
            vec![],
            vec![],
            1,
        ),
        (
            "any -> any, a path against none",
            paths(any_any, &[("a", "x")]),
            paths(any_any, &[]),
            vec![conn(None, None)],
            vec![],
            0,
        ),
        (
            "each -> any against any -> each",
            paths(each_any, &[("a", "x")]),
            paths(any_each, &[("a", "y")]),
            vec![pair("a", "x")],
            vec![pair("a", "y")],
            2,
        ),
    ];
    // A file whose runs record two forms is compared by both ends too.
    let two_forms = |sink: &str| {
        let mut d = queried(
            doc(vec![flow_between(&[3, 5, 7], "a", sink)]),
            query_of(true, false),
        );
        let mut run = d["runs"][0].clone();
        run["properties"]["query"] = query_of(false, true);
        d["runs"].as_array_mut().unwrap().push(run);
        file(None, d)
    };
    let mut rows = rows;
    rows.push((
        "two forms in each file",
        two_forms("x"),
        two_forms("y"),
        vec![pair("a", "x")],
        vec![pair("a", "y")],
        0,
    ));
    for (what, a, b, in_a, in_b, queries) in &rows {
        let r = diff_pairs(a, b);
        assert_eq!(only_in(&r), (in_a.clone(), in_b.clone()), "{what}");
        assert_eq!(r.queries_differ(), *queries, "{what}");
        assert_eq!(r.results_differ(), 0, "{what}");
        assert_eq!(
            r.identical(),
            in_a.is_empty() && in_b.is_empty() && *queries == 0,
            "{what}"
        );
        assert!(!diff(a, b).identical(), "{what}");
    }

    // Source and sink results that differ only in `taintLabels`, and a notification that counts
    // path results with no code flow in one file only, are no difference here, and are in
    // the full comparison.
    let with = |labels: &str, notifications: Vec<Value>| {
        let mut s = source(3);
        s["properties"]["taintLabels"] = json!([labels]);
        let mut k = sink(7);
        k["properties"]["taintLabels"] = json!([labels]);
        file(
            each_any,
            invoked(
                doc(vec![flow_between(&[3, 5, 7], "a", "x"), s, k]),
                vec![invocation(true, Some(0), notifications)],
            ),
        )
    };
    let a = with("L", vec![path_without_code_flow()]);
    let b = with("M", vec![]);
    let r = diff_pairs(&a, &b);
    assert!(r.identical(), "{}", r.to_text());
    assert_eq!((r.notifications_a, r.notifications_b), (0, 0));
    let full = diff(&a, &b);
    assert_eq!(counts(&full), (vec![(1, 0), (1, 0)], vec![(0, 1), (0, 1)]));
    assert_eq!(full.notifications_differ(), 1);

    // Source results that differ only in `saturating` differ in both.
    let sat = |s: bool| {
        let mut r = source(3);
        r["properties"]["saturating"] = json!(s);
        file(each_any, doc(vec![flow(&[3, 5, 7]), r]))
    };
    let (unsat, sat) = (sat(false), sat(true));
    for r in [diff(&unsat, &sat), diff_pairs(&unsat, &sat)] {
        assert_eq!(counts(&r), (vec![(1, 0)], vec![(0, 1)]));
    }
}

/// Rows for `connections_by_form`, under the four absorbing forms: a connection of absorbing
/// results, those of `C0007.absorbing-function` and kind `review`, is the `source` end and the
/// absorption `(callee, argument)`, cut down by the form. Neither the absorbed vertex nor its
/// location is part of it. Separate only while red.
#[test]
#[ignore = "red: phase 13"]
fn absorbing_connections_by_form() {
    let f = Files::new();
    let n = std::cell::Cell::new(0);
    let file = |(s, k): (bool, bool), d: Value| {
        n.set(n.get() + 1);
        f.write(
            &format!("{}.sarif", n.get()),
            &queried(d, absorbing_query_of(s, k)),
        )
    };
    // Each result at `lines`, from a source to an absorption, with `callSitesReached` under
    // `each absorbing`.
    let at = |form: (bool, bool), lines: &[i64], ends: &[(&str, &str, u32)]| {
        let results = ends
            .iter()
            .map(|&(s, c, k)| absorbed_flow(lines, s, (c, k), form.1.then_some(1)))
            .collect();
        file(form, doc(results))
    };
    let absorbing = |form, ends: &[(&str, &str, u32)]| at(form, &[3, 5, 7], ends);
    // (what, A, B, connections only in A, only in B, queries differing)
    type Row = (
        &'static str,
        PathBuf,
        PathBuf,
        Vec<String>,
        Vec<String>,
        usize,
    );
    let each_each = (true, true);
    let each_any = (true, false);
    let any_each = (false, true);
    let any_any = (false, false);
    let src = |s: &str| absorption_conn(Some(s), None);
    let abs = |c: &str, k: u32| absorption_conn(None, Some((c, k)));
    let both = |s: &str, c: &str, k: u32| absorption_conn(Some(s), Some((c, k)));
    let rows: Vec<Row> = vec![
        (
            "each -> any absorbing, changed absorption",
            absorbing(each_any, &[("a", "log", 0)]),
            absorbing(each_any, &[("a", "put", 1)]),
            vec![],
            vec![],
            0,
        ),
        (
            "each -> any absorbing, changed source",
            absorbing(each_any, &[("a", "log", 0)]),
            absorbing(each_any, &[("b", "log", 0)]),
            vec![src("a")],
            vec![src("b")],
            0,
        ),
        (
            "any -> each absorbing, changed source",
            absorbing(any_each, &[("a", "log", 0)]),
            absorbing(any_each, &[("b", "log", 0)]),
            vec![],
            vec![],
            0,
        ),
        (
            "any -> each absorbing, changed callee",
            absorbing(any_each, &[("a", "log", 0)]),
            absorbing(any_each, &[("a", "put", 0)]),
            vec![abs("log", 0)],
            vec![abs("put", 0)],
            0,
        ),
        (
            "each -> each absorbing, changed argument",
            absorbing(each_each, &[("a", "log", 0)]),
            absorbing(each_each, &[("a", "log", 1)]),
            vec![both("a", "log", 0)],
            vec![both("a", "log", 1)],
            0,
        ),
        (
            "each -> each absorbing, the absorption at another call",
            absorbing(each_each, &[("a", "log", 0)]),
            at(each_each, &[3, 5, 9], &[("a", "log", 0)]),
            vec![],
            vec![],
            0,
        ),
        (
            "any -> any absorbing, other ends",
            absorbing(any_any, &[("a", "log", 0), ("b", "put", 1)]),
            absorbing(any_any, &[("c", "snk", 2)]),
            vec![],
            vec![],
            0,
        ),
        (
            "any -> any absorbing, a result against none",
            absorbing(any_any, &[("a", "log", 0)]),
            absorbing(any_any, &[]),
            vec![absorption_conn(None, None)],
            vec![],
            0,
        ),
    ];
    for (what, a, b, in_a, in_b, queries) in &rows {
        let r = diff_pairs(a, b);
        assert_eq!(only_in(&r), (in_a.clone(), in_b.clone()), "{what}");
        assert_eq!(r.queries_differ(), *queries, "{what}");
        assert_eq!(r.results_differ(), 0, "{what}");
        assert_eq!(
            r.identical(),
            in_a.is_empty() && in_b.is_empty() && *queries == 0,
            "{what}"
        );
        assert!(!diff(a, b).identical(), "{what}");
    }
}
