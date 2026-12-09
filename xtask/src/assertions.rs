//! Parsing of analyzer outputs and known-answer checking.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;

/// Read the `expected_lines` array from a test config. An empty array denotes a
/// negative test (no flow expected). A missing key is an error.
pub fn read_expected_lines(config: &Path) -> Result<Vec<i64>> {
    let value = read_config(config)?;
    let array = value
        .get("expected_lines")
        .with_context(|| format!("no `expected_lines` key in {}", config.display()))?;
    line_array(array, "expected_lines", config)
}

/// Read the optional `unexpected_lines` array from a test config: source lines that
/// must carry no flow. A missing key means the case makes no such claim, so existing
/// configs need not mention it.
///
/// This is the counterpart to [`read_expected_lines`] for cases whose point is that
/// some neighbouring line stays clean -- a sink on the struct field that was never
/// written, say. Without it such a case can only assert the lines that *are* tainted,
/// and would keep passing if the untainted line later became tainted.
pub fn read_unexpected_lines(config: &Path) -> Result<Vec<i64>> {
    read_optional_lines(config, "unexpected_lines")
}

/// Read the optional `expected_native_lines` array from a JNI case config: lines of the
/// case's *C* source that the flow must reach on the far side of the JNI boundary.
///
/// Separate from `expected_lines`, which for these cases names lines of the Java source.
/// The two halves are different files mapped back by different means -- Java through the dex
/// linemap, native through `addr2line` over the shared library -- so they cannot share a key.
/// A missing key means the case claims nothing about the native side.
pub fn read_expected_native_lines(config: &Path) -> Result<Vec<i64>> {
    read_optional_lines(config, "expected_native_lines")
}

/// The Android ABI a JNI case's library is built for: the `native_abi` key, `arm64-v8a` when
/// absent. `x86` selects the 32-bit x86 toolchain.
pub fn read_native_abi(config: &Path) -> Result<String> {
    let value = read_config(config)?;
    match value.get("native_abi") {
        None => Ok("arm64-v8a".to_string()),
        Some(abi) => abi
            .as_str()
            .map(str::to_string)
            .with_context(|| format!("`native_abi` in {} is not a string", config.display())),
    }
}

/// The native slot layout a JNI case's library must get when its debug info is stripped: the
/// `untyped_native_layout` key. Present only on the cases that also run stripped.
pub fn read_untyped_native_layout(config: &Path) -> Result<Option<String>> {
    let value = read_config(config)?;
    match value.get("untyped_native_layout") {
        None => Ok(None),
        Some(layout) => layout
            .as_str()
            .map(|s| Some(s.to_string()))
            .with_context(|| {
                format!(
                    "`untyped_native_layout` in {} is not a string",
                    config.display()
                )
            }),
    }
}

/// Read an optional array of source line numbers from a test config, treating a missing key
/// as an empty claim.
fn read_optional_lines(config: &Path, key: &str) -> Result<Vec<i64>> {
    let value = read_config(config)?;
    match value.get(key) {
        Some(array) => line_array(array, key, config),
        None => Ok(Vec::new()),
    }
}

/// Known-answer check shared by every frontend: no line listed in `unexpected` may
/// appear among the lines a flow reached.
///
/// Returns the failure message naming the violated lines, or `None` when the
/// constraint holds. Callers supply whatever set of source lines they derived, so
/// this is independent of how a frontend maps its output back to source.
pub fn check_unexpected_lines(unexpected: &[i64], found: &BTreeSet<i64>) -> Option<String> {
    let violated: Vec<i64> = unexpected
        .iter()
        .copied()
        .filter(|line| found.contains(line))
        .collect();
    if violated.is_empty() {
        None
    } else {
        Some(format!(
            "unexpected lines {violated:?} carry a flow (reached lines {found:?})"
        ))
    }
}

/// Check a case's optional `expected_steps` (code-flow step messages some step of the run must
/// carry, [`missing_steps`]) against its SARIF. Returns the failure message naming the missing
/// ones, or `None` when every one is carried or the config has no such key.
pub fn check_expected_steps(config: &Path, sarif: &Path) -> Result<Option<String>> {
    let value = read_config(config)?;
    let Some(array) = value.get("expected_steps") else {
        return Ok(None);
    };
    let expected = array
        .as_array()
        .and_then(|a| {
            a.iter()
                .map(|m| m.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()
        })
        .with_context(|| {
            format!(
                "`expected_steps` in {} is not an array of strings",
                config.display()
            )
        })?;
    let missing = missing_steps(&read_json(sarif)?, &expected);
    Ok((!missing.is_empty()).then(|| format!("no code-flow step says {missing:?}")))
}

/// Parse an array of source line numbers from a test config.
fn line_array(array: &Value, key: &str, config: &Path) -> Result<Vec<i64>> {
    let array = array
        .as_array()
        .with_context(|| format!("`{key}` is not an array in {}", config.display()))?;
    array
        .iter()
        .map(|v| {
            v.as_i64()
                .with_context(|| format!("non-integer in `{key}` of {}", config.display()))
        })
        .collect()
}

/// Every integer `key` in a SARIF document's results other than the endpoint results
/// (`C0003.taint-source` / `C0004.taint-sink`). Their locations are the *declared* source and
/// sink lines rather than lines a flow reached.
fn collect_non_endpoint_ints(sarif: &Path, key: &str) -> Result<BTreeSet<i64>> {
    let value = read_json(sarif)?;
    let mut out = BTreeSet::new();
    for run in value
        .get("runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for result in run
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let rule_id = result.get("ruleId").and_then(Value::as_str).unwrap_or("");
            if matches!(rule_id, "C0003.taint-source" | "C0004.taint-sink") {
                continue;
            }
            collect_int_values(result, key, &mut out);
        }
    }
    Ok(out)
}

/// The two ends, `source` and `absorbed`, of `result` when it is an absorbing result (`C0007`'s
/// `review`) that has both. Such a result has no code flow: its ends are what connects its source
/// to the absorbing call, and where its flow is located.
fn absorbing_ends(result: &Value) -> Option<[&Value; 2]> {
    let rule = result.get("ruleId").and_then(Value::as_str).unwrap_or("");
    if !rule.starts_with("C0007") || result.get("kind").and_then(Value::as_str) != Some("review") {
        return None;
    }
    Some([
        result.pointer("/properties/source")?,
        result.pointer("/properties/absorbed")?,
    ])
}

/// Whether some code flow connects a source to a sink: a single thread flow that carries both a
/// `source ...` step and a `sink ...` step (the step messages the formatter emits for the two
/// endpoints), or an absorbing result that has both its ends ([`absorbing_ends`]). This is the
/// code-flow *integrity* check, distinct from `expected_lines` coverage: a flow collapsed to its
/// lone source step has no sink step, so no thread connects the two.
pub fn codeflow_connects_source_and_sink(sarif: &Path) -> Result<bool> {
    let value = read_json(sarif)?;
    for run in value
        .get("runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for result in run
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if absorbing_ends(result).is_some() {
                return Ok(true);
            }
            for flow in result
                .get("codeFlows")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                for thread in flow
                    .get("threadFlows")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let mut saw_source = false;
                    let mut saw_sink = false;
                    for loc in thread
                        .get("locations")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        let msg = loc
                            .get("location")
                            .and_then(|l| l.get("message"))
                            .and_then(|m| m.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if msg.starts_with("source ") {
                            saw_source = true;
                        } else if msg.starts_with("sink ") {
                            saw_sink = true;
                        }
                    }
                    if saw_source && saw_sink {
                        return Ok(true);
                    }
                }
            }
        }
    }
    Ok(false)
}

/// What is wrong with the SARIF document at `sarif`, by [`first_bad_step`] and then
/// [`first_bad_labels`], or `None` when nothing is.
pub fn check_result_properties(sarif: &Path) -> Result<Option<String>> {
    let doc = read_json(sarif)?;
    Ok(first_bad_step(&doc).or_else(|| first_bad_labels(&doc)))
}

/// Known-answer check of every code-flow step of a SARIF document: what is wrong with the
/// first step that does not say what it should, naming its result and its place in the flow,
/// or `None` when every step does.
///
/// A step has a string `properties.taintVertex`, and its message is
/// `<word> <taintVertex> in <function>`. A source or sink step, told by its message's first
/// word as [`codeflow_connects_source_and_sink`] tells them, has neither `callee` nor
/// `summarized`; every other step has exactly one: `callee`, a string, or `summarized`,
/// `true`.
fn first_bad_step(doc: &Value) -> Option<String> {
    let all = |v: &Value, key: &str| -> Vec<Value> {
        v.get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    for (r, run) in all(doc, "runs").iter().enumerate() {
        for (n, result) in all(run, "results").iter().enumerate() {
            let rule = result.get("ruleId").and_then(Value::as_str).unwrap_or("");
            for (c, flow) in all(result, "codeFlows").iter().enumerate() {
                for (t, thread) in all(flow, "threadFlows").iter().enumerate() {
                    for (s, step) in all(thread, "locations").iter().enumerate() {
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

/// Known-answer check of the labels of every `C0001` path result (`kind: "fail"`), every `C0007`
/// absorbing result (`kind: "review"`) and every `C0003`/`C0004` source or sink result of a SARIF
/// document: what is wrong with the first result whose labels are not as they should be, naming
/// it, or `None` when every one's are. A path result has `taintLabels`, its source labels, and
/// `sinkLabels`, its sink labels; an absorbing result has `taintLabels` and no `sinkLabels`; and a
/// source or sink result has `taintLabels`, its endpoint's labels: each an array of strings,
/// sorted and distinct, empty when there is no label. A path result's `taintVertices`, when
/// present, is an array of strings, sorted and distinct. An absorbing result has a location,
/// `flowPathLength`, a positive integer, and no `codeFlows` or `taintVertices`. The ends of path
/// and absorbing results, the `saturating` of source results and the recorded query's form are
/// as [`ends_problem`] says.
fn first_bad_labels(doc: &Value) -> Option<String> {
    let all = |v: &Value, key: &str| -> Vec<Value> {
        v.get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    for (r, run) in all(doc, "runs").iter().enumerate() {
        for (n, result) in all(run, "results").iter().enumerate() {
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
            }
            if is_path
                && let Some(vertices) = result.pointer("/properties/taintVertices")
                && let Some(problem) = labels_problem(Some(vertices))
            {
                return Some(format!(
                    "run {r}, result {n} ({rule}): taintVertices {problem}"
                ));
            }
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

/// What is wrong with the ends of `run`'s path and absorbing results, its source and sink
/// results, or its recorded query's form, prefixed by where, or `None`. Every `C0003` source result has
/// `saturating`, a boolean, and no `C0004` sink result has it. Every path result has `source` and
/// `sink`, objects of `taintVertex` and `owner`, strings, `caller`, a string that an end at a call
/// has, and `physicalLocations`, a non-empty array, or absent; `source` also has `saturating`, a
/// boolean, and `sink` has not. Its `source` equals some source result, and its `sink` some sink
/// result, in `taintVertex`, in its set of physical locations, in `saturating`, and in owner:
/// `function ` or `global ` followed by the name the result's logical location resolves to. An
/// absorbing result has `source` as a path result does, and `absorbed` as [`absorbed_problem`]
/// says. A recorded query has `eachSource` and `eachSink`, booleans.
fn ends_problem(run: &Value) -> Option<String> {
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
            if let Some(problem) = absorbed_problem(result.pointer("/properties/absorbed")) {
                return Some(format!(", result {n} ({rule}): absorbed {problem}"));
            }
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

/// What is wrong with an absorbing result's `absorbed` end, or `None`. It is an object of
/// `taintVertex`, a call argument's vertex, `caller` and `callee`, strings, `owner`, `function `
/// followed by the callee, `argument`, a non-negative integer, and `physicalLocations`, a
/// non-empty array, or absent. No source or sink result stands for it, so it is checked alone.
fn absorbed_problem(end: Option<&Value>) -> Option<String> {
    let Some(end) = end.and_then(Value::as_object) else {
        return Some("is absent or not an object".to_string());
    };
    if let Some(extra) = end.keys().find(|k| {
        !matches!(
            k.as_str(),
            "taintVertex" | "owner" | "caller" | "physicalLocations" | "callee" | "argument"
        )
    }) {
        return Some(format!("has {extra}"));
    }
    let string = |key: &str| end.get(key).and_then(Value::as_str);
    let (Some(vertex), Some(owner), Some(_), Some(callee)) = (
        string("taintVertex"),
        string("owner"),
        string("caller"),
        string("callee"),
    ) else {
        return Some("lacks a string taintVertex, owner, caller or callee".to_string());
    };
    if !vertex.starts_with("call-arg(") {
        return Some(format!("{vertex} is not a call argument"));
    }
    if owner != format!("function {callee}") {
        return Some(format!("owner {owner:?} does not name callee {callee:?}"));
    }
    if !end.get("argument").is_some_and(Value::is_u64) {
        let argument = end.get("argument");
        return Some(format!(
            "argument {argument:?} is not a non-negative integer"
        ));
    }
    match end.get("physicalLocations") {
        None => None,
        Some(Value::Array(p)) if !p.is_empty() => None,
        Some(p) => Some(format!("physicalLocations {p} is not a non-empty array")),
    }
}

/// What is wrong with a property whose value is `labels`, which should be an array of strings,
/// sorted and distinct, possibly empty; or `None`.
fn labels_problem(labels: Option<&Value>) -> Option<String> {
    let Some(labels) = labels else {
        return Some("is absent".to_string());
    };
    let Some(items) = labels.as_array() else {
        return Some(format!("{labels} is not an array"));
    };
    let Some(strings) = items.iter().map(Value::as_str).collect::<Option<Vec<_>>>() else {
        return Some(format!("{labels} holds a non-string"));
    };
    if !strings.windows(2).all(|w| w[0] < w[1]) {
        return Some(format!("{labels} is not sorted and distinct"));
    }
    None
}

/// What is wrong with one step whose message is `message`, or `None`.
fn step_problem(step: &Value, message: &str) -> Option<String> {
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

/// The functions whose sinks a connected code flow ends in: for every thread flow that
/// has a source step, the function the last sink step names
/// (`sink call-arg(22, 0) in <function>`).
pub fn collect_codeflow_sink_functions(sarif: &Path) -> Result<BTreeSet<String>> {
    let value = read_json(sarif)?;
    let mut found = BTreeSet::new();
    let all = |v: Option<&Value>| -> Vec<Value> {
        v.and_then(Value::as_array).cloned().unwrap_or_default()
    };
    for run in all(value.get("runs")) {
        for result in all(run.get("results")) {
            for flow in all(result.get("codeFlows")) {
                for thread in all(flow.get("threadFlows")) {
                    let msgs: Vec<String> = all(thread.get("locations"))
                        .iter()
                        .filter_map(|loc| {
                            loc.get("location")
                                .and_then(|l| l.get("message"))
                                .and_then(|m| m.get("text"))
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        })
                        .collect();
                    if !msgs.iter().any(|m| m.starts_with("source ")) {
                        continue;
                    }
                    if let Some(sink) = msgs.iter().rev().find(|m| m.starts_with("sink "))
                        && let Some((_, function)) = sink.split_once(" in ")
                    {
                        found.insert(function.to_string());
                    }
                }
            }
        }
    }
    Ok(found)
}

/// Collect every `byteOffset` reached by a code-flow step, i.e. the offsets under
/// `runs[].results[].codeFlows[].threadFlows[].locations[]`.
///
/// Code flows are the tool's primary product -- the traced source -> ... -> sink
/// path -- so the DEX/JVM known-answer check reads its offsets from there rather than
/// from anywhere in the document. Scoping to code flows makes the check sensitive to
/// the flow actually being traced: a collapsed flow that kept only its source step
/// drops the intermediate and sink offsets here, whereas endpoint/result-level
/// locations (which are emitted regardless of whether the flow was traced) would
/// still carry them. An absorbing result has no code flow; its ends stand for it
/// ([`absorbing_ends`]).
pub fn collect_codeflow_byte_offsets(sarif: &Path) -> Result<BTreeSet<i64>> {
    let value = read_json(sarif)?;
    let mut out = BTreeSet::new();
    for run in value
        .get("runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for result in run
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            for end in absorbing_ends(result).into_iter().flatten() {
                collect_int_values(end, "byteOffset", &mut out);
            }
            for flow in result
                .get("codeFlows")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                // Under codeFlows the only `byteOffset` keys are a step's physical
                // location, so a recursive gather here stays scoped to steps.
                collect_int_values(flow, "byteOffset", &mut out);
            }
        }
    }
    Ok(out)
}

/// Collect every `startLine` reached by a code-flow step, i.e. the lines under
/// `runs[].results[].codeFlows[].threadFlows[].locations[]`.
///
/// Source-level frontends (Lua and the tree-sitter languages, C among them) emit
/// UTF-8 regions whose location is a `region.startLine`, not a `byteOffset`, so a
/// source case's `expected_lines` are checked directly against these rather than
/// through a linemap -- no compiler or `addr2line` in the loop. Scoped to code
/// flows for the same reason as [`collect_codeflow_byte_offsets`]: it stays
/// sensitive to the flow actually being traced. An absorbing result's ends stand for its flow, as
/// there.
pub fn collect_codeflow_start_lines(sarif: &Path) -> Result<BTreeSet<i64>> {
    let value = read_json(sarif)?;
    let mut out = BTreeSet::new();
    for run in value
        .get("runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for result in run
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            for end in absorbing_ends(result).into_iter().flatten() {
                collect_int_values(end, "startLine", &mut out);
            }
            for flow in result
                .get("codeFlows")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                collect_int_values(flow, "startLine", &mut out);
            }
        }
    }
    Ok(out)
}

/// The messages of `expected` (a case's `expected_steps`) that no code-flow step of `doc`
/// carries, in their order in `expected`. A message is carried when a step's
/// `location.message.text` equals it.
pub fn missing_steps(doc: &Value, expected: &[String]) -> Vec<String> {
    fn all(v: Option<&Value>) -> impl Iterator<Item = &Value> {
        v.and_then(Value::as_array).into_iter().flatten()
    }
    let mut carried = BTreeSet::new();
    for run in all(doc.get("runs")) {
        for result in all(run.get("results")) {
            for flow in all(result.get("codeFlows")) {
                for thread in all(flow.get("threadFlows")) {
                    carried.extend(all(thread.get("locations")).filter_map(|loc| {
                        loc.get("location")
                            .and_then(|l| l.get("message"))
                            .and_then(|m| m.get("text"))
                            .and_then(Value::as_str)
                    }));
                }
            }
        }
    }
    expected
        .iter()
        .filter(|m| !carried.contains(m.as_str()))
        .cloned()
        .collect()
}

/// The `startLine` of each path result's own location: for a taint flow, its sink, and for an
/// absorbing result, its absorbing call. Unlike [`collect_codeflow_start_lines`], this does not
/// depend on which steps the code flow lists.
pub fn collect_flow_result_lines(sarif: &Path) -> Result<BTreeSet<i64>> {
    let value = read_json(sarif)?;
    let mut out = BTreeSet::new();
    for run in value
        .get("runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for result in run
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if result.get("codeFlows").is_none() && absorbing_ends(result).is_none() {
                continue;
            }
            for loc in result
                .get("locations")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                collect_int_values(loc, "startLine", &mut out);
            }
        }
    }
    Ok(out)
}

/// Collect every `absoluteAddress` value in a SARIF document's results but the endpoint
/// results (the addresses the pcode tests map to lines).
pub fn collect_absolute_addresses(sarif: &Path) -> Result<BTreeSet<i64>> {
    collect_non_endpoint_ints(sarif, "absoluteAddress")
}

/// Collect every `relativeAddress` value in a SARIF document's results but the endpoint
/// results: the addresses with the disassembler's image base already
/// subtracted, i.e. the section-relative offsets `addr2line` expects. This is robust to
/// whatever base Ghidra chose for the artifact.
pub fn collect_relative_addresses(sarif: &Path) -> Result<BTreeSet<i64>> {
    collect_non_endpoint_ints(sarif, "relativeAddress")
}

fn collect_int_values(value: &Value, key: &str, out: &mut BTreeSet<i64>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if k == key
                    && let Some(n) = v.as_i64()
                {
                    out.insert(n);
                }
                collect_int_values(v, key, out);
            }
        }
        Value::Array(items) => {
            for v in items {
                collect_int_values(v, key, out);
            }
        }
        _ => {}
    }
}

/// One entry of a `dex-reader --linemap-json` file.
#[derive(Deserialize)]
pub struct LineEntry {
    pub dex_offset: i64,
    pub line: i64,
}

pub fn load_linemap(path: &Path) -> Result<Vec<LineEntry>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read linemap {}", path.display()))?;
    serde_json::from_str(&text)
        .with_context(|| format!("failed to parse linemap {}", path.display()))
}

/// Map a dex byte offset to a source line: the line of the entry with the
/// greatest `dex_offset` that is still `<= offset`.
pub fn map_offset_to_line(linemap: &[LineEntry], offset: i64) -> Option<i64> {
    linemap
        .iter()
        .filter(|e| e.dex_offset <= offset)
        .max_by_key(|e| e.dex_offset)
        .map(|e| e.line)
}

fn read_json(path: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("failed to parse JSON {}", path.display()))
}

/// Read a test config, which may be JSON or JSON5 (JSON5 is a superset, so this
/// parses both). Kept separate from [`read_json`] so the hot SARIF/linemap parsing
/// stays on `serde_json`; only the small, comment-carrying configs pay for JSON5.
fn read_config(path: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    json5::from_str(&text).with_context(|| format!("failed to parse config {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::{
        codeflow_connects_source_and_sink, collect_codeflow_start_lines, collect_flow_result_lines,
        ends_problem, first_bad_labels, first_bad_step, missing_steps, read_expected_lines,
    };
    use serde_json::{Value, json};
    use std::collections::BTreeSet;

    /// One path result, with its labels, its ends and one flow: a call step, a summarized step
    /// and a sink step; its source and sink results; and the query recorded: each as
    /// `ctadl query` writes it.
    fn flow() -> Value {
        let step = |message: &str, props: Value| json!({ "location": { "message": { "text": message } }, "properties": props });
        let sink_at = json!({ "artifactLocation": { "uri": "a.c" }, "region": { "startLine": 7 } });
        json!({ "runs": [{ "results": [{
            "ruleId": "C0001.tainted-path",
            "kind": "fail",
            "properties": {
                "taintLabels": ["File", "Net"],
                "sinkLabels": ["Exec"],
                "taintVertices": ["call-arg(7, 0)", "call-arg(7, 1)"],
                "source": {
                    "taintVertex": "call-arg(3, 1)", "owner": "function get_a", "caller": "main",
                    "saturating": false,
                },
                "sink": {
                    "taintVertex": "call-arg(7, 0)", "owner": "function sink_a", "caller": "main",
                    "physicalLocations": [sink_at],
                },
            },
            "codeFlows": [{ "threadFlows": [{ "locations": [
                step("call call-arg(3, 1) in get_a",
                     json!({ "taintVertex": "call-arg(3, 1)", "callee": "get_a" })),
                step("call call-arg(5, 0).bar in A",
                     json!({ "taintVertex": "call-arg(5, 0).bar", "summarized": true })),
                step("sink call-arg(7, 0) in sink_a",
                     json!({ "taintVertex": "call-arg(7, 0)" })),
            ]}]}],
        }, {
            "ruleId": "C0003.taint-source",
            "kind": "informational",
            "locations": [{ "logicalLocations": [{ "index": 0 }] }],
            "properties": {
                "taintLabels": ["File"], "taintVertex": "call-arg(3, 1)", "saturating": false,
            },
        }, {
            "ruleId": "C0004.taint-sink",
            "kind": "informational",
            "locations": [{ "physicalLocation": sink_at, "logicalLocations": [{ "index": 1 }] }],
            "properties": { "taintLabels": ["Exec"], "taintVertex": "call-arg(7, 0)" },
        }],
        "logicalLocations": [
            { "kind": "member", "name": "get_a", "fullyQualifiedName": "get_a" },
            { "kind": "member", "name": "sink_a", "fullyQualifiedName": "sink_a" },
        ],
        "properties": { "query": {
            "text": "query(source -> sink);", "eachSource": false, "eachSink": false, "results": 1,
        }},
        }]})
    }

    fn props(doc: &mut Value, step: usize) -> &mut serde_json::Map<String, Value> {
        doc.pointer_mut(&format!(
            "/runs/0/results/0/codeFlows/0/threadFlows/0/locations/{step}/properties"
        ))
        .unwrap()
        .as_object_mut()
        .unwrap()
    }

    #[test]
    fn missing_steps_names_what_no_step_says() {
        let has = "call call-arg(3, 1) in get_a".to_string();
        let lacks = "source global secret in get".to_string();
        assert_eq!(
            missing_steps(&flow(), std::slice::from_ref(&has)),
            Vec::<String>::new()
        );
        assert_eq!(missing_steps(&flow(), &[has, lacks.clone()]), vec![lacks]);
    }

    #[test]
    fn first_bad_step_accepts_what_query_writes() {
        assert_eq!(first_bad_step(&flow()), None);
    }

    #[test]
    fn first_bad_step_rejects_a_bad_step() {
        let edits: [(&str, fn(&mut Value)); 4] = [
            ("a call step given summarized too", |d| {
                props(d, 0).insert("summarized".into(), Value::Bool(true));
            }),
            ("a call step with its callee removed", |d| {
                props(d, 0).remove("callee");
            }),
            ("a sink step given a callee", |d| {
                props(d, 2).insert("callee".into(), json!("sink_a"));
            }),
            ("a step whose taintVertex is changed", |d| {
                props(d, 1).insert("taintVertex".into(), json!("call-arg(5, 0).baz"));
            }),
        ];
        for (what, edit) in edits {
            let mut doc = flow();
            edit(&mut doc);
            assert_ne!(doc, flow(), "{what}: the edit changed nothing");
            let problem = first_bad_step(&doc);
            assert!(problem.is_some(), "{what}: not reported");
        }
    }
    fn result_props(doc: &mut Value) -> &mut serde_json::Map<String, Value> {
        doc.pointer_mut("/runs/0/results/0/properties")
            .unwrap()
            .as_object_mut()
            .unwrap()
    }

    fn source_props(doc: &mut Value) -> &mut serde_json::Map<String, Value> {
        doc.pointer_mut("/runs/0/results/1/properties")
            .unwrap()
            .as_object_mut()
            .unwrap()
    }

    fn sink_props(doc: &mut Value) -> &mut serde_json::Map<String, Value> {
        doc.pointer_mut("/runs/0/results/2/properties")
            .unwrap()
            .as_object_mut()
            .unwrap()
    }

    fn end<'a>(doc: &'a mut Value, key: &str) -> &'a mut serde_json::Map<String, Value> {
        result_props(doc)[key].as_object_mut().unwrap()
    }

    #[test]
    fn first_bad_labels_accepts_what_query_writes() {
        assert_eq!(first_bad_labels(&flow()), None);
        let edits: [(&str, fn(&mut Value)); 3] = [
            ("sinkLabels empty", |d| {
                result_props(d).insert("sinkLabels".into(), json!([]));
            }),
            ("taintLabels empty", |d| {
                result_props(d).insert("taintLabels".into(), json!([]));
            }),
            ("a source result's taintLabels empty", |d| {
                source_props(d).insert("taintLabels".into(), json!([]));
            }),
        ];
        for (what, edit) in edits {
            let mut doc = flow();
            edit(&mut doc);
            assert_ne!(doc, flow(), "{what}: the edit changed nothing");
            assert_eq!(first_bad_labels(&doc), None, "{what}: reported");
        }
    }

    #[test]
    fn first_bad_labels_rejects_bad_labels() {
        let edits: [(&str, fn(&mut Value)); 8] = [
            ("sinkLabels removed", |d| {
                result_props(d).remove("sinkLabels");
            }),
            ("taintLabels removed", |d| {
                result_props(d).remove("taintLabels");
            }),
            ("taintLabels unsorted", |d| {
                result_props(d).insert("taintLabels".into(), json!(["Net", "File"]));
            }),
            ("sinkLabels repeating a label", |d| {
                result_props(d).insert("sinkLabels".into(), json!(["Exec", "Exec"]));
            }),
            ("sinkLabels holding a non-string", |d| {
                result_props(d).insert("sinkLabels".into(), json!([1]));
            }),
            ("taintVertices an object", |d| {
                result_props(d).insert(
                    "taintVertices".into(),
                    json!({ "File": ["call-arg(7, 0)"], "Net": ["call-arg(7, 0)"] }),
                );
            }),
            ("taintVertices unsorted", |d| {
                result_props(d).insert(
                    "taintVertices".into(),
                    json!(["call-arg(7, 1)", "call-arg(7, 0)"]),
                );
            }),
            ("a source result with no taintLabels", |d| {
                source_props(d).remove("taintLabels");
            }),
        ];
        for (what, edit) in edits {
            let mut doc = flow();
            edit(&mut doc);
            assert_ne!(doc, flow(), "{what}: the edit changed nothing");
            assert!(first_bad_labels(&doc).is_some(), "{what}: not reported");
        }
    }

    #[test]
    fn first_bad_labels_rejects_bad_ends() {
        let edits: [(&str, fn(&mut Value)); 12] = [
            ("a path result with no source", |d| {
                result_props(d).remove("source");
            }),
            ("a path result with no sink", |d| {
                result_props(d).remove("sink");
            }),
            ("a source with another owner", |d| {
                end(d, "source").insert("owner".into(), json!("function get_b"));
            }),
            ("a sink with another vertex", |d| {
                end(d, "sink").insert("taintVertex".into(), json!("call-arg(7, 1)"));
            }),
            ("a sink with no physical locations", |d| {
                end(d, "sink").remove("physicalLocations");
            }),
            ("a sink with empty physical locations", |d| {
                end(d, "sink").insert("physicalLocations".into(), json!([]));
            }),
            ("a source that saturates, unlike its result", |d| {
                end(d, "source").insert("saturating".into(), json!(true));
            }),
            ("a sink with saturating", |d| {
                end(d, "sink").insert("saturating".into(), json!(false));
            }),
            ("a source result with no saturating", |d| {
                source_props(d).remove("saturating");
            }),
            ("a sink result with saturating", |d| {
                sink_props(d).insert("saturating".into(), json!(false));
            }),
            ("a recorded query with no eachSource", |d| {
                d["runs"][0]["properties"]["query"]
                    .as_object_mut()
                    .unwrap()
                    .remove("eachSource");
            }),
            ("a recorded query whose eachSink is not a boolean", |d| {
                d["runs"][0]["properties"]["query"]["eachSink"] = json!("each");
            }),
        ];
        for (what, edit) in edits {
            let mut doc = flow();
            edit(&mut doc);
            assert_ne!(doc, flow(), "{what}: the edit changed nothing");
            assert!(first_bad_labels(&doc).is_some(), "{what}: not reported");
        }
    }

    #[test]
    fn first_bad_labels_ignores_other_results() {
        let mut doc = flow();
        doc["runs"][0]["results"][0]["ruleId"] = json!("C0002.tainted-instruction");
        result_props(&mut doc).remove("sinkLabels");
        assert_eq!(first_bad_labels(&doc), None);
        // The rule's result when it found no path.
        let none_found = json!({ "runs": [{ "results": [
            { "ruleId": "C0001.tainted-path", "kind": "open", "level": "none" },
        ]}]});
        assert_eq!(first_bad_labels(&none_found), None);
    }

    /// One absorbing result, as `ctadl query` writes it for `query(source -> each absorbing);`:
    /// its labels, its `source` end at line 3 and its `absorbed` end at the call at line 9 that
    /// takes the taint, where it is located, and the length of its flow path, with no code flow;
    /// its source result; and the query recorded.
    fn absorbing_flow() -> Value {
        let at = |line: i64| json!({ "artifactLocation": { "uri": "a.c" }, "region": { "startLine": line } });
        json!({ "runs": [{ "results": [{
            "ruleId": "C0007.absorbing-function",
            "kind": "review",
            "level": "none",
            "message": { "text": "Taint reaches argument 0 of log_one, which has no body and no model" },
            "locations": [{ "physicalLocation": at(9) }],
            "properties": {
                "taintLabels": ["File"],
                "callSitesReached": 1,
                "flowPathLength": 4,
                "source": {
                    "taintVertex": "call-arg(3, 1)", "owner": "function get_a", "caller": "main",
                    "physicalLocations": [at(3)], "saturating": false,
                },
                "absorbed": {
                    "taintVertex": "call-arg(9, 0)", "owner": "function log_one", "caller": "main",
                    "physicalLocations": [at(9)], "callee": "log_one", "argument": 0,
                },
            },
        }, {
            "ruleId": "C0003.taint-source",
            "kind": "informational",
            "locations": [{ "physicalLocation": at(3), "logicalLocations": [{ "index": 0 }] }],
            "properties": {
                "taintLabels": ["File"], "taintVertex": "call-arg(3, 1)", "saturating": false,
            },
        }],
        "logicalLocations": [
            { "kind": "member", "name": "get_a", "fullyQualifiedName": "get_a" },
        ],
        "properties": { "query": {
            "text": "query(source -> each absorbing);", "eachSource": false, "eachSink": true,
            "results": 1,
        }},
        }]})
    }

    #[test]
    fn an_absorbing_result_connects_its_ends() {
        let doc = absorbing_flow();
        let dir = std::env::temp_dir().join(format!("xtask-absorbing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sarif = dir.join("out.sarif");
        std::fs::write(&sarif, doc.to_string()).unwrap();
        let config = dir.join("case.json");
        std::fs::write(&config, r#"{ "expected_lines": [3, 9] }"#).unwrap();
        let connects = codeflow_connects_source_and_sink(&sarif).unwrap();
        let expected = read_expected_lines(&config).unwrap();
        let reached = collect_codeflow_start_lines(&sarif).unwrap();
        let result_lines = collect_flow_result_lines(&sarif).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(connects, "the absorbing result does not connect its ends");
        assert_eq!(expected, [3, 9]);
        assert_eq!(reached, BTreeSet::from([3, 9]));
        assert_eq!(result_lines, BTreeSet::from([9]));
    }

    #[test]
    fn a_c0007_result_is_checked() {
        let doc = absorbing_flow();
        assert_eq!(first_bad_labels(&doc), None);
        assert_eq!(ends_problem(&doc["runs"][0]), None);
        let edits: [(&str, fn(&mut Value)); 6] = [
            ("an absorbing result with sinkLabels", |d| {
                result_props(d).insert("sinkLabels".into(), json!(["Exec"]));
            }),
            ("an absorbing result with no absorbed", |d| {
                result_props(d).remove("absorbed");
            }),
            ("an absorbing result with no flowPathLength", |d| {
                result_props(d).remove("flowPathLength");
            }),
            ("an absorbing result with a flowPathLength of 0", |d| {
                result_props(d).insert("flowPathLength".into(), json!(0));
            }),
            ("an absorbing result with taintVertices", |d| {
                result_props(d).insert("taintVertices".into(), json!(["call-arg(9, 0)"]));
            }),
            ("an absorbing result with a code flow", |d| {
                d["runs"][0]["results"][0]["codeFlows"] = json!([{ "threadFlows": [] }]);
            }),
        ];
        for (what, edit) in edits {
            let mut doc = absorbing_flow();
            edit(&mut doc);
            assert_ne!(doc, absorbing_flow(), "{what}: the edit changed nothing");
            assert!(first_bad_labels(&doc).is_some(), "{what}: not reported");
        }
    }
}
