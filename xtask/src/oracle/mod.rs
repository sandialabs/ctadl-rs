//! Dynamic oracles: a regression case run for real, the tainted values that reach its sinks
//! recorded, and those flows compared with the ones ctadl reports.
//!
//! An oracle writes a JSON report:
//!
//! ```text
//! {"status": "ok" | "syntax-error: ..." | "error: ...",
//!  "flows": [{"source", "source_line", "sink", "sink_line", "arg", "path"}],
//!  "executed": [line, ...]}
//! ```
//!
//! `source_line` is null when the oracle cannot tell which line a source is on (a PHP
//! superglobal has no call site); flows are then compared on (sink line, argument) alone.
//! `executed` is the case's lines that ran, empty when the oracle cannot record them.
//!
//! Both sides are keyed by [`Flow`], (source line, sink line, argument), and [`compare`]
//! gives one verdict per case run:
//!
//! - SKIP: the interpreter rejects the case's syntax, so the case does not apply to it;
//! - FAIL: the run raised, so it may not have reached every sink;
//! - FAIL: a flow the run showed and ctadl does not report;
//! - XFAIL: such a miss, listed under `known_miss` in the case's sidecar for this version;
//! - FAIL: a `known_miss` entry that no longer misses (an XPASS), so the list stays current;
//! - FAIL: a flow ctadl reports whose sink line never ran (unwitnessed): give the case a
//!   driver that reaches it, or list it under `over`;
//! - FAIL: a flow ctadl reports whose sink ran without the taint (over-approximation), unless
//!   listed under `over` with the reason;
//! - FAIL: an `over` entry that matches no reported flow.
//!
//! The sidecar, `<stem>.oracle.json5` beside the case, is optional:
//!
//! ```text
//! {
//!   drivers: ["main(flag=True)"],  // Python: what the oracle runs after the module body
//!   over: [{flow: [2, 3, 0], kind: "index", why: "..."}],
//!   known_miss: [{flow: [6, 11, 0], versions: ["3.9"], kind: "...", ticket: "...", why: "..."}],
//! }
//! ```
//!
//! A `flow` is `[source line or null, sink line, argument]`; a null source line matches any.
//! `versions` limits an entry to those interpreter versions; without it the entry applies to
//! every one. Only Python runs are labelled with a version.

pub mod php;
pub mod python;

use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;

use crate::regression::Outcome;

/// One flow: from the source on `source_line` to argument `arg` of the sink called on
/// `sink_line`. `None` matches any value on the other side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(from = "(Option<i64>, i64, Option<i64>)")]
pub struct Flow {
    pub source_line: Option<i64>,
    pub sink_line: i64,
    pub arg: Option<i64>,
}

impl From<(Option<i64>, i64, Option<i64>)> for Flow {
    fn from((source_line, sink_line, arg): (Option<i64>, i64, Option<i64>)) -> Self {
        Flow {
            source_line,
            sink_line,
            arg,
        }
    }
}

impl Flow {
    fn matches(&self, other: &Flow) -> bool {
        fn agree(a: Option<i64>, b: Option<i64>) -> bool {
            a.is_none() || b.is_none() || a == b
        }
        self.sink_line == other.sink_line
            && agree(self.source_line, other.source_line)
            && agree(self.arg, other.arg)
    }
}

impl fmt::Display for Flow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let show = |v: Option<i64>| v.map_or("?".to_string(), |v| v.to_string());
        write!(
            f,
            "line {} -> sink line {} arg {}",
            show(self.source_line),
            self.sink_line,
            show(self.arg)
        )
    }
}

/// What an oracle saw on one run.
#[derive(Debug, Default)]
pub struct Report {
    pub status: String,
    pub flows: BTreeSet<Flow>,
    pub executed: BTreeSet<i64>,
}

impl Report {
    pub fn read(path: &Path) -> Result<Report> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading the oracle report {}", path.display()))?;
        Report::parse(&text).with_context(|| format!("parsing {}", path.display()))
    }

    fn parse(text: &str) -> Result<Report> {
        let v: Value = serde_json::from_str(text)?;
        let flows = v["flows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| Flow {
                source_line: f["source_line"].as_i64(),
                sink_line: f["sink_line"].as_i64().unwrap_or(0),
                arg: f["arg"].as_i64(),
            })
            .collect();
        let executed = v["executed"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_i64)
            .collect();
        Ok(Report {
            status: v["status"].as_str().unwrap_or("").to_string(),
            flows,
            executed,
        })
    }
}

/// A case's `<stem>.oracle.json5`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sidecar {
    /// What the oracle runs after the module body; its own default when empty.
    #[serde(default)]
    pub drivers: Vec<String>,
    #[serde(default)]
    over: Vec<Over>,
    #[serde(default)]
    known_miss: Vec<KnownMiss>,
}

/// A reported flow no run shows, and why that is expected.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Over {
    flow: Flow,
    kind: String,
    why: String,
    versions: Option<Vec<String>>,
}

/// A flow a run shows that ctadl is known to miss.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct KnownMiss {
    flow: Flow,
    kind: String,
    ticket: String,
    why: Option<String>,
    versions: Option<Vec<String>>,
}

fn applies(versions: Option<&Vec<String>>, version: Option<&str>) -> bool {
    match (versions, version) {
        (None, _) => true,
        (Some(vs), Some(v)) => vs.iter().any(|x| x == v),
        (Some(_), None) => false,
    }
}

impl Sidecar {
    /// The sidecar at `path`, or an empty one when there is none.
    pub fn read(path: Option<&Path>) -> Result<Sidecar> {
        let Some(path) = path else {
            return Ok(Sidecar::default());
        };
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        json5::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }
}

/// The flows in a SARIF log: each result whose `sink` property names a location, keyed by the
/// start lines of its `source` and `sink` and the sink's argument (the `I` of its taint vertex
/// `call-arg(N, I)`; `None` for any other vertex). A source with no line, such as a PHP
/// superglobal, gives `source_line: None`, which matches any.
pub fn reported_flows(sarif: &Path) -> Result<BTreeSet<Flow>> {
    let text =
        std::fs::read_to_string(sarif).with_context(|| format!("reading {}", sarif.display()))?;
    let doc: Value =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", sarif.display()))?;
    let line = |end: &Value| end["physicalLocations"][0]["region"]["startLine"].as_i64();
    let mut out = BTreeSet::new();
    for run in doc["runs"].as_array().into_iter().flatten() {
        for result in run["results"].as_array().into_iter().flatten() {
            let props = &result["properties"];
            let Some(sink_line) = line(&props["sink"]) else {
                continue;
            };
            out.insert(Flow {
                source_line: line(&props["source"]),
                sink_line,
                arg: props["sink"]["taintVertex"]
                    .as_str()
                    .and_then(call_arg_index),
            });
        }
    }
    Ok(out)
}

/// `I` in a taint vertex `call-arg(N, I)` or `call-arg(N, I).<access path>`.
fn call_arg_index(vertex: &str) -> Option<i64> {
    let inner = vertex.strip_prefix("call-arg(")?.split(')').next()?;
    inner.split(',').nth(1)?.trim().parse().ok()
}

/// The verdict on one run of a case; see the module doc. `version` labels the interpreter,
/// for the sidecar's `versions`.
pub fn compare(
    report: &Report,
    reported: &BTreeSet<Flow>,
    sidecar: &Sidecar,
    version: Option<&str>,
) -> Outcome {
    if report.status.starts_with("syntax-error") {
        return Outcome::Skip(format!(
            "the interpreter rejects the case: {}",
            report.status
        ));
    }
    if report.status != "ok" {
        return Outcome::Fail(format!(
            "the oracle's run did not finish cleanly, so it may not show every flow: {}",
            report.status
        ));
    }
    let known: Vec<&KnownMiss> = sidecar
        .known_miss
        .iter()
        .filter(|k| applies(k.versions.as_ref(), version))
        .collect();
    let over: Vec<&Over> = sidecar
        .over
        .iter()
        .filter(|o| applies(o.versions.as_ref(), version))
        .collect();

    let mut fails = Vec::new();
    let mut xfails = Vec::new();
    let mut known_used = vec![false; known.len()];
    for flow in &report.flows {
        if reported.iter().any(|r| flow.matches(r)) {
            continue;
        }
        match known.iter().position(|k| k.flow.matches(flow)) {
            Some(i) => {
                known_used[i] = true;
                let k = known[i];
                xfails.push(format!(
                    "known miss {flow} ({}, {}){}",
                    k.kind,
                    k.ticket,
                    k.why.as_ref().map_or(String::new(), |w| format!(": {w}"))
                ));
            }
            None => fails.push(format!(
                "missed: the run shows {flow}, ctadl does not report it"
            )),
        }
    }
    for (k, used) in known.iter().zip(&known_used) {
        if !used {
            fails.push(format!(
                "XPASS: known_miss {} ({}, {}) no longer misses; delete the entry",
                k.flow, k.kind, k.ticket
            ));
        }
    }

    let mut over_used = vec![false; over.len()];
    for flow in reported {
        if report.flows.iter().any(|d| d.matches(flow)) {
            continue;
        }
        if let Some(i) = over.iter().position(|o| o.flow.matches(flow)) {
            over_used[i] = true;
            continue;
        }
        if report.executed.is_empty() {
            fails.push(format!(
                "ctadl reports {flow}, which the run does not show (no line coverage to tell \
                 whether its sink ran); list it under `over` if expected"
            ));
        } else if !report.executed.contains(&flow.sink_line) {
            fails.push(format!(
                "unwitnessed: ctadl reports {flow}, but the sink line never ran; add a driver \
                 that reaches it, or list it under `over`"
            ));
        } else {
            fails.push(format!(
                "over-approximation: ctadl reports {flow}, but the sink ran without the taint; \
                 list it under `over` with the reason if expected"
            ));
        }
    }
    for (o, used) in over.iter().zip(&over_used) {
        if !used {
            fails.push(format!(
                "`over` entry {} ({}: {}) matches no reported flow; delete it",
                o.flow, o.kind, o.why
            ));
        }
    }

    if !fails.is_empty() {
        fails.extend(xfails);
        Outcome::Fail(fails.join("\n"))
    } else if !xfails.is_empty() {
        Outcome::Xfail(xfails.join("\n"))
    } else {
        Outcome::Pass
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn flow(s: Option<i64>, k: i64, a: i64) -> Flow {
        Flow {
            source_line: s,
            sink_line: k,
            arg: Some(a),
        }
    }

    fn report(flows: &[Flow], executed: &[i64]) -> Report {
        Report {
            status: "ok".into(),
            flows: flows.iter().copied().collect(),
            executed: executed.iter().copied().collect(),
        }
    }

    fn sidecar(text: &str) -> Sidecar {
        json5::from_str(text).unwrap()
    }

    fn verdict(o: &Outcome) -> (&'static str, &str) {
        match o {
            Outcome::Pass => ("pass", ""),
            Outcome::Fail(why) | Outcome::HardFail(why) => ("fail", why),
            Outcome::Skip(why) => ("skip", why),
            Outcome::Xfail(why) => ("xfail", why),
        }
    }

    #[test]
    fn parses_the_shared_report_shape() {
        let r = Report::parse(
            r#"{"status":"ok","flows":[{"source":"_GET.id","source_line":null,"sink":"echo",
                "sink_line":5,"arg":0,"path":null}],"executed":[3,4,5]}"#,
        )
        .unwrap();
        assert_eq!(r.flows, BTreeSet::from([flow(None, 5, 0)]));
        assert_eq!(r.executed, BTreeSet::from([3, 4, 5]));
    }

    #[test]
    fn reported_flows_keeps_a_flow_with_no_source_line() {
        let end = |line: Option<i64>, vertex: &str| match line {
            Some(l) => json!({
                "taintVertex": vertex,
                "physicalLocations": [{ "region": { "startLine": l } }],
            }),
            None => json!({ "taintVertex": vertex }),
        };
        let result = |source, sink| json!({ "properties": { "source": source, "sink": sink } });
        let doc = json!({ "runs": [{ "results": [
            result(end(None, "global _GET"), end(Some(5), "call-arg(4, 0)")),
            result(end(Some(2), "call-arg(1, -1)"), end(Some(7), "call-arg(6, 1)")),
            result(end(Some(2), "call-arg(1, -1)"), end(None, "global out")),
        ]}]});
        let path =
            std::env::temp_dir().join(format!("xtask-reported-flows-{}.sarif", std::process::id()));
        std::fs::write(&path, doc.to_string()).unwrap();
        let flows = reported_flows(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            flows.unwrap(),
            BTreeSet::from([flow(None, 5, 0), flow(Some(2), 7, 1)])
        );
    }

    #[test]
    fn reads_the_sink_argument_off_the_taint_vertex() {
        assert_eq!(call_arg_index("call-arg(10, 0)"), Some(0));
        assert_eq!(call_arg_index("call-arg(10, 2).item"), Some(2));
        assert_eq!(call_arg_index("call-arg(8, -1)"), Some(-1));
        assert_eq!(call_arg_index("return"), None);
    }

    #[test]
    fn verdicts() {
        let f = flow(Some(10), 12, 0);
        let none = Sidecar::default();
        let run = report(&[f], &[10, 12]);
        let skip = Report {
            status: "syntax-error: bad".into(),
            ..Report::default()
        };
        let raised = Report {
            status: "error: boom".into(),
            ..Report::default()
        };
        let known = sidecar(
            r#"{known_miss: [{flow: [10, 12, 0], kind: "k", ticket: "t", versions: ["3.9"]}]}"#,
        );
        let over = sidecar(r#"{over: [{flow: [10, 14, 0], kind: "index", why: "w"}]}"#);
        let cases: &[(&str, &Report, &[Flow], &Sidecar, Option<&str>, &str)] = &[
            ("match", &run, &[f], &none, None, "pass"),
            ("syntax", &skip, &[], &none, None, "skip"),
            ("raised", &raised, &[], &none, None, "fail"),
            ("missed", &run, &[], &none, None, "fail"),
            ("known miss", &run, &[], &known, Some("3.9"), "xfail"),
            (
                "known miss, other version",
                &run,
                &[],
                &known,
                Some("3.13"),
                "fail",
            ),
            ("xpass", &run, &[f], &known, Some("3.9"), "fail"),
            (
                "unwitnessed",
                &run,
                &[f, flow(Some(10), 13, 0)],
                &none,
                None,
                "fail",
            ),
            (
                "over-approx",
                &run,
                &[f, flow(Some(10), 12, 1)],
                &none,
                None,
                "fail",
            ),
            (
                "listed over",
                &run,
                &[f, flow(Some(10), 14, 0)],
                &over,
                None,
                "pass",
            ),
            ("stale over", &run, &[f], &over, None, "fail"),
            (
                "null source line",
                &report(&[flow(None, 12, 0)], &[]),
                &[f],
                &none,
                None,
                "pass",
            ),
            (
                "null source line, missed",
                &report(&[flow(None, 12, 0), flow(None, 14, 0)], &[12, 14]),
                &[f],
                &none,
                None,
                "fail",
            ),
            (
                "null source line, unwitnessed",
                &report(&[flow(None, 12, 0)], &[10, 12]),
                &[f, flow(Some(10), 14, 0)],
                &none,
                None,
                "fail",
            ),
            (
                "no line coverage",
                &report(&[flow(None, 12, 0)], &[]),
                &[f, flow(Some(10), 14, 0)],
                &none,
                None,
                "fail",
            ),
            (
                "no line coverage, listed over",
                &report(&[flow(None, 12, 0)], &[]),
                &[f, flow(Some(10), 14, 0)],
                &over,
                None,
                "pass",
            ),
        ];
        for (name, report, reported, sidecar, version, want) in cases {
            let reported: BTreeSet<Flow> = reported.iter().copied().collect();
            let got = compare(report, &reported, sidecar, *version);
            let (verdict, why) = verdict(&got);
            assert_eq!(verdict, *want, "{name}: {why}");
        }
    }
}
