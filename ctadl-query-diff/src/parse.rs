//! SARIF files to raw runs, execution notifications and invocation statuses.
//!
//! A file is read with `serde-sarif`, the crate `ctadl query` writes with, and only the fields
//! the comparison uses are taken out of it; every other field is never looked at, whatever it
//! holds. Strings of results are interned into the caller's [`Atoms`]. Logical location
//! references stay numbers: resolving them, and checking their range, is the canonical form's
//! job. Notifications, statuses and run queries become one canonical JSON string each, with no
//! atoms.

use std::fmt;
use std::path::Path;

use sarif_canon::types::{
    Address, End, Keyed, Physical, Props, RawCodeFlow, RawLocation, RawLogical, RawLogicalRef,
    RawResult, RawRun, RawStep, RawThreadFlow, Region,
};
use serde::Deserialize;
use serde_json::Value;
use serde_sarif::sarif;

use crate::Atoms;

/// Why a file has no raw runs.
#[derive(Debug)]
pub enum Error {
    /// The file could not be read.
    Read(std::io::Error),
    /// The file is not JSON, or not SARIF as `serde-sarif` reads it (an unknown `kind` or
    /// `level` is one way).
    Sarif(serde_json::Error),
    /// A result, step or run property holds a shape ctadl does not write.
    Property {
        key: &'static str,
        expected: &'static str,
        owner: Owner,
    },
    /// A logical location reference whose `index` is negative.
    NegativeIndex(i64),
    /// A logical location with neither a `fullyQualifiedName` nor a `name`.
    UnnamedLogical,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Read(e) => write!(f, "cannot read the file: {e}"),
            Error::Sarif(e) => write!(f, "not SARIF 2.1.0: {e}"),
            Error::Property {
                key,
                expected,
                owner,
            } => write!(f, "{owner} property `{key}` is not {expected}"),
            Error::NegativeIndex(i) => write!(f, "logical location index {i} is negative"),
            Error::UnnamedLogical => {
                write!(
                    f,
                    "a logical location has neither `fullyQualifiedName` nor `name`"
                )
            }
        }
    }
}

/// What holds a property: a result, a thread flow step, or a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Result,
    Step,
    Run,
}

impl fmt::Display for Owner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Owner::Result => "result",
            Owner::Step => "step",
            Owner::Run => "run",
        })
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Read(e) => Some(e),
            Error::Sarif(e) => Some(e),
            _ => None,
        }
    }
}

/// What a SARIF file holds that the comparison uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    /// The raw runs, in file order.
    pub runs: Vec<RawRun<u32>>,
    /// The form of each run's query, in file order.
    pub forms: Vec<RunForm>,
    /// The execution notifications of every invocation of every run, each as its
    /// [`notification_row`] beside its descriptor's `id`, sorted.
    pub notifications: Vec<(String, Option<String>)>,
    /// The status of every invocation of every run, each as its [`status_row`], sorted.
    pub statuses: Vec<String>,
    /// The query of every run that records one, each as its [`query_row`], sorted.
    pub queries: Vec<String>,
}

/// The form of a query: whether each side is `each`, and whether its right side names
/// `absorbing` rather than `sink`. `each_sink` says whether the right side is `each`, whichever
/// relation it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Form {
    pub each_source: bool,
    pub each_sink: bool,
    pub absorbing: bool,
}

impl Form {
    /// `any -> any`, the form of the default query.
    pub const ANY: Form = Form {
        each_source: false,
        each_sink: false,
        absorbing: false,
    };
    /// `each -> each`.
    pub const EACH: Form = Form {
        each_source: true,
        each_sink: true,
        absorbing: false,
    };
}

/// What a run says of the form of the query it answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunForm {
    /// The run records no query.
    Unrecorded,
    /// The run records a query without `eachSource` or without `eachSink`.
    Missing,
    /// The run records a query with both.
    Recorded(Form),
}

/// The raw runs of the SARIF file at `path`, their strings interned into `atoms`, and its
/// notifications, statuses and queries.
///
/// Only the [`Parsed`] outlives the call: the file's bytes and its parsed document are dropped
/// before it returns.
pub fn read_runs(path: &Path, atoms: &mut Atoms) -> Result<Parsed, Error> {
    let bytes = std::fs::read(path).map_err(Error::Read)?;
    parse_runs(&bytes, atoms)
}

fn parse_runs(bytes: &[u8], atoms: &mut Atoms) -> Result<Parsed, Error> {
    let log: sarif::Sarif = serde_json::from_slice(bytes).map_err(Error::Sarif)?;
    let runs = log
        .runs
        .iter()
        .map(|run| raw_run(run, atoms))
        .collect::<Result<_, Error>>()?;
    let invocations = || log.runs.iter().flat_map(|r| r.invocations.iter().flatten());
    let mut notifications: Vec<(String, Option<String>)> = invocations()
        .flat_map(|i| i.tool_execution_notifications.iter().flatten())
        .map(|n| {
            let id = n.descriptor.as_ref().and_then(|d| d.id.clone());
            (notification_row(n), id)
        })
        .collect();
    notifications.sort_unstable();
    let mut statuses: Vec<String> = invocations().map(status_row).collect();
    statuses.sort_unstable();
    let mut queries = Vec::new();
    let mut forms = Vec::with_capacity(log.runs.len());
    for run in &log.runs {
        let (row, form) = query_row(run)?;
        queries.extend(row);
        forms.push(form);
    }
    queries.sort_unstable();
    Ok(Parsed {
        runs,
        forms,
        notifications,
        statuses,
        queries,
    })
}

/// A notification as compact JSON, without its message's `text` and `arguments` (the text and
/// the values it is rendered from), and with the keys of every object sorted. Arrays keep their
/// order. A key SARIF does not define is not read, so it is not in the row.
fn notification_row(n: &sarif::Notification) -> String {
    let mut v = serde_json::to_value(n).expect("a notification is JSON");
    if let Some(Value::Object(m)) = v.get_mut("message") {
        m.remove("text");
        m.remove("arguments");
    }
    sorted_keys(v).to_string()
}

/// `v` with the keys of every object in it sorted.
fn sorted_keys(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut kvs: Vec<(String, Value)> = m.into_iter().collect();
            kvs.sort_unstable_by(|(x, _), (y, _)| x.cmp(y));
            Value::Object(kvs.into_iter().map(|(k, v)| (k, sorted_keys(v))).collect())
        }
        Value::Array(xs) => Value::Array(xs.into_iter().map(sorted_keys).collect()),
        v => v,
    }
}

/// An invocation's status as compact JSON: `executionSuccessful`, and `exitCode` when present.
fn status_row(i: &sarif::Invocation) -> String {
    let mut m = serde_json::Map::new();
    m.insert(
        "executionSuccessful".into(),
        Value::Bool(i.execution_successful),
    );
    if let Some(code) = i.exit_code {
        m.insert("exitCode".into(), Value::from(code));
    }
    Value::Object(m).to_string()
}

/// The run's `query` property as compact JSON: its `text`, and its `name` when present. The
/// number of `results` it records and its form are left out, since the results themselves are
/// compared and the text names the form. `None` when the run records no query. Beside it, the
/// form its `eachSource` and `eachSink` give, with the relation its text names on the right.
fn query_row(run: &sarif::Run) -> Result<(Option<String>, RunForm), Error> {
    let Some(q) = run
        .properties
        .as_ref()
        .and_then(|b| b.additional_properties.get("query"))
    else {
        return Ok((None, RunForm::Unrecorded));
    };
    let err = |key, expected| Error::Property {
        key,
        expected,
        owner: Owner::Run,
    };
    let Value::Object(q) = q else {
        return Err(err("query", "an object"));
    };
    let string = |key, field| match q.get(field) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(err(key, "a string")),
    };
    let text = string("query.text", "text")?.ok_or(err("query.text", "a string"))?;
    let absorbing = right_relation(&text) == "absorbing";
    let mut m = serde_json::Map::new();
    if let Some(name) = string("query.name", "name")? {
        m.insert("name".into(), Value::String(name));
    }
    m.insert("text".into(), Value::String(text));
    let flag = |key, field| match q.get(field) {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(err(key, "a boolean")),
    };
    let form = match (
        flag("query.eachSource", "eachSource")?,
        flag("query.eachSink", "eachSink")?,
    ) {
        (Some(each_source), Some(each_sink)) => RunForm::Recorded(Form {
            each_source,
            each_sink,
            absorbing,
        }),
        _ => RunForm::Missing,
    };
    Ok((Some(sorted_keys(Value::Object(m)).to_string()), form))
}

/// The relation a query's text names on its right side: the name after the first `->` outside
/// a string, past an `each` or `any`; empty when there is no `->`.
pub fn right_relation(text: &str) -> &str {
    let mut in_string = false;
    let mut escaped = false;
    let mut arrow = None;
    for (i, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if in_string => escaped = true,
            '"' => in_string = !in_string,
            '>' if !in_string && text[..i].ends_with('-') => {
                arrow = Some(i + 1);
                break;
            }
            _ => {}
        }
    }
    let Some(start) = arrow else {
        return "";
    };
    /// The leading name of `s`, and what follows it.
    fn name(s: &str) -> (&str, &str) {
        let s = s.trim_start();
        let end = s
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(s.len());
        s.split_at(end)
    }
    match name(&text[start..]) {
        ("each" | "any", rest) => name(rest).0,
        (word, _) => word,
    }
}

fn raw_run(run: &sarif::Run, atoms: &mut Atoms) -> Result<RawRun<u32>, Error> {
    let logical = run
        .logical_locations
        .iter()
        .flatten()
        .map(|l| {
            Ok(RawLogical {
                fqn: logical_name(l, atoms)?,
            })
        })
        .collect::<Result<_, Error>>()?;
    let results = run
        .results
        .iter()
        .flatten()
        .map(|r| raw_result(r, atoms))
        .collect::<Result<_, Error>>()?;
    Ok(RawRun { logical, results })
}

fn raw_result(r: &sarif::Result, atoms: &mut Atoms) -> Result<RawResult<u32>, Error> {
    // SARIF's defaults, so an absent kind or level compares equal to the one it stands for.
    let kind = r.kind.as_ref().map(ToString::to_string);
    let level = r.level.as_ref().map(ToString::to_string);
    Ok(RawResult {
        rule: r.rule_id.as_deref().map(|s| atoms.intern(s)),
        kind: atoms.intern(kind.as_deref().unwrap_or("fail")),
        level: atoms.intern(level.as_deref().unwrap_or("warning")),
        locations: r
            .locations
            .iter()
            .flatten()
            .map(|l| location(l, atoms))
            .collect::<Result<_, Error>>()?,
        code_flows: r
            .code_flows
            .iter()
            .flatten()
            .map(|cf| code_flow(cf, atoms))
            .collect::<Result<_, Error>>()?,
        props: props(r.properties.as_ref(), atoms)?,
    })
}

fn code_flow(cf: &sarif::CodeFlow, atoms: &mut Atoms) -> Result<RawCodeFlow<u32>, Error> {
    let thread_flows = cf
        .thread_flows
        .iter()
        .map(|tf| {
            let steps = tf
                .locations
                .iter()
                .map(|s| step(s, atoms))
                .collect::<Result<_, Error>>()?;
            Ok(RawThreadFlow { steps })
        })
        .collect::<Result<_, Error>>()?;
    Ok(RawCodeFlow { thread_flows })
}

fn step(s: &sarif::ThreadFlowLocation, atoms: &mut Atoms) -> Result<RawStep<u32>, Error> {
    Ok(RawStep {
        order: s.execution_order,
        kinds: s.kinds.iter().flatten().map(|k| atoms.intern(k)).collect(),
        location: s
            .location
            .as_ref()
            .map(|l| location(l, atoms))
            .transpose()?,
        vertex: step_prop(s, "taintVertex", atoms)?,
        callee: step_prop(s, "callee", atoms)?,
        summarized: step_flag(s, "summarized")?,
    })
}

/// The step property `key`, a boolean; `None` when the step has no such property.
fn step_flag(s: &sarif::ThreadFlowLocation, key: &'static str) -> Result<Option<bool>, Error> {
    let Some(v) = s
        .properties
        .as_ref()
        .and_then(|b| b.additional_properties.get(key))
    else {
        return Ok(None);
    };
    v.as_bool().map(Some).ok_or(Error::Property {
        key,
        expected: "a boolean",
        owner: Owner::Step,
    })
}

/// The step property `key`, a string, interned; `None` when the step has no such property.
fn step_prop(
    s: &sarif::ThreadFlowLocation,
    key: &'static str,
    atoms: &mut Atoms,
) -> Result<Option<u32>, Error> {
    let Some(v) = s
        .properties
        .as_ref()
        .and_then(|b| b.additional_properties.get(key))
    else {
        return Ok(None);
    };
    v.as_str()
        .map(|s| Some(atoms.intern(s)))
        .ok_or(Error::Property {
            key,
            expected: "a string",
            owner: Owner::Step,
        })
}

fn location(l: &sarif::Location, atoms: &mut Atoms) -> Result<RawLocation<u32>, Error> {
    Ok(RawLocation {
        physical: l.physical_location.as_ref().map(|p| physical(p, atoms)),
        logical: l
            .logical_locations
            .iter()
            .flatten()
            .map(|r| logical_ref(r, atoms))
            .collect::<Result<_, Error>>()?,
    })
}

fn physical(p: &sarif::PhysicalLocation, atoms: &mut Atoms) -> Physical<u32> {
    let artifact = p.artifact_location.as_ref();
    let mut intern = |s: Option<&String>| s.map(|s| atoms.intern(s));
    Physical {
        // The base's name only: its value is machine data, and lives in the run.
        base: intern(artifact.and_then(|a| a.uri_base_id.as_ref())),
        uri: intern(artifact.and_then(|a| a.uri.as_ref())),
        region: p.region.as_ref().map_or(
            Region {
                start_line: None,
                start_column: None,
                end_line: None,
                end_column: None,
                byte_offset: None,
                byte_length: None,
            },
            |r| Region {
                start_line: r.start_line,
                start_column: r.start_column,
                end_line: r.end_line,
                end_column: r.end_column,
                byte_offset: r.byte_offset,
                byte_length: r.byte_length,
            },
        ),
        address: p.address.as_ref().map(|a| Address {
            absolute: a.absolute_address,
            relative: a.relative_address,
            kind: intern(a.kind.as_ref()),
        }),
    }
}

/// A logical location reference: its `index` if it has one, else the name it carries.
fn logical_ref(l: &sarif::LogicalLocation, atoms: &mut Atoms) -> Result<RawLogicalRef<u32>, Error> {
    match l.index {
        Some(i) => usize::try_from(i)
            .map(RawLogicalRef::Index)
            .map_err(|_| Error::NegativeIndex(i)),
        None => logical_name(l, atoms).map(RawLogicalRef::Inline),
    }
}

fn logical_name(l: &sarif::LogicalLocation, atoms: &mut Atoms) -> Result<u32, Error> {
    l.fully_qualified_name
        .as_deref()
        .or(l.name.as_deref())
        .map(|s| atoms.intern(s))
        .ok_or(Error::UnnamedLogical)
}

/// The result properties that are compared, each in the shape ctadl writes it.
fn props(bag: Option<&sarif::PropertyBag>, atoms: &mut Atoms) -> Result<Props<u32>, Error> {
    let get = |key| bag.and_then(|b| b.additional_properties.get(key));
    Ok(Props {
        labels: get("taintLabels")
            .map(|v| strings(v, "taintLabels", atoms))
            .transpose()?,
        sink_labels: get("sinkLabels")
            .map(|v| strings(v, "sinkLabels", atoms))
            .transpose()?,
        vertex: get("taintVertex")
            .map(|v| string(v, "taintVertex", atoms))
            .transpose()?,
        vertices: get("taintVertices")
            .map(|v| vertices(v, atoms))
            .transpose()?,
        source_fns: get("sourceFunctions")
            .map(|v| strings(v, "sourceFunctions", atoms))
            .transpose()?,
        sink_fns: get("sinkFunctions")
            .map(|v| strings(v, "sinkFunctions", atoms))
            .transpose()?,
        tainted_formals: get("taintedFormals")
            .map(|v| keyed(v, "taintedFormals", atoms))
            .transpose()?,
        import: get("import")
            .map(|v| string(v, "import", atoms))
            .transpose()?,
        saturating: get("saturating")
            .map(|v| flag(v, "saturating"))
            .transpose()?,
        source: get("source").map(|v| end(v, &SOURCE, atoms)).transpose()?,
        sink: get("sink").map(|v| end(v, &SINK, atoms)).transpose()?,
        absorbed: get("absorbed")
            .map(|v| end(v, &ABSORBED, atoms))
            .transpose()?,
        absorbed_callee: get("absorbed")
            .map(|v| {
                let key = "absorbed.callee";
                string(absorbed_field(v, key, "a string")?, key, atoms)
            })
            .transpose()?,
        absorbed_argument: get("absorbed")
            .map(|v| {
                let key = "absorbed.argument";
                count(absorbed_field(v, key, NON_NEGATIVE)?, key, atoms)
            })
            .transpose()?,
        call_sites_reached: get("callSitesReached")
            .map(|v| count(v, "callSitesReached", atoms))
            .transpose()?,
        flow_path_length: get("flowPathLength")
            .map(|v| count(v, "flowPathLength", atoms))
            .transpose()?,
    })
}

/// The field of `absorbed`, an object, that `key` names after `absorbed.`, which must be there;
/// its absence is the error that it is not `expected`.
fn absorbed_field<'v>(
    absorbed: &'v Value,
    key: &'static str,
    expected: &'static str,
) -> Result<&'v Value, Error> {
    let field = key
        .strip_prefix("absorbed.")
        .expect("a field of `absorbed`");
    absorbed.get(field).ok_or(Error::Property {
        key,
        expected,
        owner: Owner::Result,
    })
}

/// The keys of an end and its fields, as an error names them.
struct EndKeys {
    end: &'static str,
    vertex: &'static str,
    owner: &'static str,
    caller: &'static str,
    physical: &'static str,
    saturating: &'static str,
}

const SOURCE: EndKeys = EndKeys {
    end: "source",
    vertex: "source.taintVertex",
    owner: "source.owner",
    caller: "source.caller",
    physical: "source.physicalLocations",
    saturating: "source.saturating",
};

const SINK: EndKeys = EndKeys {
    end: "sink",
    vertex: "sink.taintVertex",
    owner: "sink.owner",
    caller: "sink.caller",
    physical: "sink.physicalLocations",
    saturating: "sink.saturating",
};

const ABSORBED: EndKeys = EndKeys {
    end: "absorbed",
    vertex: "absorbed.taintVertex",
    owner: "absorbed.owner",
    caller: "absorbed.caller",
    physical: "absorbed.physicalLocations",
    saturating: "absorbed.saturating",
};

/// A path result's `source` or `sink`, or an absorbing result's `absorbed`: an object with a
/// `taintVertex`, an `owner`, and optionally `caller`, `physicalLocations` (absent is empty)
/// and `saturating`. The `callee` and `argument` of `absorbed` are read beside it.
fn end(v: &Value, keys: &EndKeys, atoms: &mut Atoms) -> Result<End<u32>, Error> {
    let Value::Object(m) = v else {
        return Err(Error::Property {
            key: keys.end,
            expected: "an object",
            owner: Owner::Result,
        });
    };
    let field = |key: &'static str, f: &str| {
        m.get(f).ok_or(Error::Property {
            key,
            expected: "a string",
            owner: Owner::Result,
        })
    };
    let vertex = string(field(keys.vertex, "taintVertex")?, keys.vertex, atoms)?;
    let owner = string(field(keys.owner, "owner")?, keys.owner, atoms)?;
    let caller = m
        .get("caller")
        .map(|v| string(v, keys.caller, atoms))
        .transpose()?;
    let physical = m
        .get("physicalLocations")
        .map(|v| physicals(v, keys.physical, atoms))
        .transpose()?
        .unwrap_or_default();
    let saturating = m
        .get("saturating")
        .map(|v| flag(v, keys.saturating))
        .transpose()?;
    Ok(End {
        vertex,
        owner,
        caller,
        physical,
        saturating,
    })
}

/// An array of SARIF physical locations.
fn physicals(v: &Value, key: &'static str, atoms: &mut Atoms) -> Result<Vec<Physical<u32>>, Error> {
    let err = || Error::Property {
        key,
        expected: "an array of physical locations",
        owner: Owner::Result,
    };
    let Value::Array(xs) = v else {
        return Err(err());
    };
    xs.iter()
        .map(|x| {
            sarif::PhysicalLocation::deserialize(x)
                .map(|p| physical(&p, atoms))
                .map_err(|_| err())
        })
        .collect()
}

fn flag(v: &Value, key: &'static str) -> Result<bool, Error> {
    v.as_bool().ok_or(Error::Property {
        key,
        expected: "a boolean",
        owner: Owner::Result,
    })
}

const NON_NEGATIVE: &str = "a non-negative integer";

/// A non-negative integer, interned as its decimal text.
fn count(v: &Value, key: &'static str, atoms: &mut Atoms) -> Result<u32, Error> {
    v.as_u64()
        .map(|n| atoms.intern(&n.to_string()))
        .ok_or(Error::Property {
            key,
            expected: NON_NEGATIVE,
            owner: Owner::Result,
        })
}

fn string(v: &Value, key: &'static str, atoms: &mut Atoms) -> Result<u32, Error> {
    v.as_str().map(|s| atoms.intern(s)).ok_or(Error::Property {
        key,
        expected: "a string",
        owner: Owner::Result,
    })
}

fn strings(v: &Value, key: &'static str, atoms: &mut Atoms) -> Result<Vec<u32>, Error> {
    let err = Error::Property {
        key,
        expected: "an array of strings",
        owner: Owner::Result,
    };
    let Value::Array(xs) = v else {
        return Err(err);
    };
    xs.iter()
        .map(|x| x.as_str().map(|s| atoms.intern(s)))
        .collect::<Option<_>>()
        .ok_or(err)
}

/// An object whose values are arrays of strings, as one entry per key.
fn keyed(v: &Value, key: &'static str, atoms: &mut Atoms) -> Result<Vec<Keyed<u32>>, Error> {
    let err = || Error::Property {
        key,
        expected: "an object of arrays of strings",
        owner: Owner::Result,
    };
    let Value::Object(m) = v else {
        return Err(err());
    };
    m.iter()
        .map(|(k, xs)| {
            Ok(Keyed {
                key: atoms.intern(k),
                values: strings(xs, key, atoms).map_err(|_| err())?,
            })
        })
        .collect()
}

/// `taintVertices`, an array of vertices or, in an older file, an object that maps each label
/// to the same vertices, whose values are concatenated. The list is sorted without repeats, so
/// that the vertices are compared as a set and the two shapes of one set read the same.
fn vertices(v: &Value, atoms: &mut Atoms) -> Result<Vec<u32>, Error> {
    const KEY: &str = "taintVertices";
    let read = match v {
        Value::Array(_) => strings(v, KEY, atoms).ok(),
        Value::Object(_) => keyed(v, KEY, atoms)
            .ok()
            .map(|ks| ks.into_iter().flat_map(|k| k.values).collect()),
        _ => None,
    };
    let mut xs = read.ok_or(Error::Property {
        key: KEY,
        expected: "an array of strings or an object of arrays of strings",
        owner: Owner::Result,
    })?;
    xs.sort_unstable();
    xs.dedup();
    Ok(xs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A run with one result per shape ctadl writes, every kept field present, and dropped
    /// fields set to values the tests change.
    fn doc() -> Value {
        let mut d = json!({
            "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
            "version": "2.1.0",
            "properties": {"parquet_dirs": ["/a/b"]},
            "runs": [{
                "tool": {"driver": {"name": "ctadl", "version": "0.1.7"}},
                "invocations": [{
                    "executionSuccessful": true,
                    "exitCode": 0,
                    "exitCodeDescription": "ok",
                    "arguments": ["query", "/a/b"],
                    "commandLine": "ctadl query /a/b",
                    "startTimeUtc": "2026-01-01T00:00:00Z",
                    "toolConfigurationNotifications": [{
                        "descriptor": {"id": "CFG1"},
                        "level": "note",
                        "message": {"text": "configured"}
                    }],
                    "ruleConfigurationOverrides": [{
                        "descriptor": {"id": "C0001"},
                        "configuration": {"enabled": false}
                    }],
                    "toolExecutionNotifications": [
                        {
                            "descriptor": {"id": "CTADL0111"},
                            "level": "warning",
                            "message": {
                                "id": "call-without-body",
                                "arguments": ["sink_fn", "3"],
                                "text": "sink_fn has no body, called 3 times"
                            },
                            "properties": {"function": "sink_fn", "calls": 3}
                        },
                        {
                            "descriptor": {"id": "CTADL0102"},
                            "level": "note",
                            "message": {
                                "id": "no-paths-found",
                                "arguments": [],
                                "text": "no paths were found"
                            },
                            "properties": {"flags": ["a", "b"]}
                        }
                    ]
                }],
                "originalUriBaseIds": {"SRC0": {"uri": "file:///a/src/"}},
                "properties": {
                    "parquet_dir": "/a/b",
                    "query": {
                        "text": "source(kind = \"L\") -> each sink",
                        "name": "q",
                        "results": 1,
                        "eachSource": false,
                        "eachSink": true
                    }
                },
                "logicalLocations": [
                    {"kind": "member", "name": "main", "fullyQualifiedName": "main"},
                    {"kind": "function", "name": "sink_fn"}
                ],
                "results": [
                    {
                        "ruleId": "C0001",
                        "ruleIndex": 0,
                        "kind": "fail",
                        "level": "error",
                        "message": {"text": "Taint flow"},
                        "locations": [{
                            "message": {"text": "here"},
                            "physicalLocation": {
                                "artifactLocation": {
                                    "uri": "a.c",
                                    "uriBaseId": "SRC0",
                                    "index": 0
                                },
                                "region": {
                                    "startLine": 3,
                                    "startColumn": 1,
                                    "endLine": 4,
                                    "endColumn": 9,
                                    "byteOffset": 10,
                                    "byteLength": 4,
                                    "message": {"text": "r"},
                                    "snippet": {"text": "f(x)"}
                                }
                            },
                            "logicalLocations": [
                                {"index": 0},
                                {"name": "n", "fullyQualifiedName": "inline_fqn"}
                            ]
                        }],
                        "codeFlows": [{
                            "message": {"text": "flow"},
                            "threadFlows": [{
                                "message": {"text": "thread"},
                                "locations": [
                                    {
                                        "executionOrder": 1,
                                        "kinds": ["taint"],
                                        "location": {
                                            "message": {"text": "step one"},
                                            "logicalLocations": [{"index": 0}]
                                        },
                                        "properties": {
                                            "taintVertex": "call-arg(12, 0).f",
                                            "callee": "snk",
                                            "other": 1
                                        }
                                    },
                                    {
                                        "executionOrder": 2,
                                        "kinds": ["call", "taint"],
                                        "location": {
                                            "physicalLocation": {
                                                "address": {
                                                    "absoluteAddress": 4096,
                                                    "relativeAddress": 16,
                                                    "kind": "instruction"
                                                }
                                            },
                                            "logicalLocations": [{"index": 1}]
                                        },
                                        "properties": {"callee": "snk2"}
                                    },
                                    {"executionOrder": 3}
                                ]
                            }]
                        }],
                        "properties": {
                            "taintLabels": ["L"],
                            "sinkLabels": ["S"],
                            "taintVertices": {"L": ["call-arg(12, 0).f", "local(x)"]},
                            "sourceCallee": "src",
                            "sourceFunctions": ["src"],
                            "sinkCallee": "snk",
                            "sinkFunctions": ["snk"],
                            "import": "imp",
                            "fileSpanId": 4,
                            "funcId": 5,
                            "insnId": 6
                        }
                    },
                    {
                        "ruleId": "C0003",
                        "kind": "informational",
                        "level": "none",
                        "message": {"text": "a source"},
                        "locations": [{"logicalLocations": [{"index": 1}]}],
                        "properties": {
                            "taintLabels": ["L"],
                            "taintVertex": "call-arg(99, -1)",
                            "saturating": true
                        }
                    },
                    {
                        "ruleId": "C0007",
                        "kind": "informational",
                        "level": "none",
                        "message": {"text": "Absorbing function: main receives tainted data"},
                        "locations": [{"logicalLocations": [{"index": 0}]}],
                        "properties": {"taintedFormals": {"0": ["L", "M"]}}
                    },
                    {"message": {"text": "no rule, no kind, no level"}}
                ]
            }]
        });
        // A path result's ends, set apart because one `json!` of the whole is too deep.
        d["runs"][0]["results"][0]["properties"]["source"] = json!({
            "taintVertex": "call-arg(12, 0).f",
            "owner": "function main",
            "caller": "run",
            "saturating": false,
            "physicalLocations": [{
                "artifactLocation": {"uri": "a.c", "index": 0},
                "region": {"startLine": 3, "snippet": {"text": "f(x)"}}
            }],
            "other": 1
        });
        d["runs"][0]["results"][0]["properties"]["sink"] =
            json!({"taintVertex": "local(x)", "owner": "global g"});
        d["runs"][0]["results"]
            .as_array_mut()
            .unwrap()
            .insert(3, absorbing_result());
        d
    }

    /// A `C0007.absorbing-function` result as `ctadl query` writes one, which `doc()` holds
    /// beside the older `C0007` result.
    fn absorbing_result() -> Value {
        json!({
            "ruleId": "C0007.absorbing-function",
            "kind": "review",
            "level": "none",
            "message": {
                "text": "Taint reaches argument 0 of log_one, which has no body and no model"
            },
            "locations": [{"logicalLocations": [{"index": 0}]}],
            "properties": {
                "taintLabels": ["L"],
                "sourceFunctions": ["src"],
                "source": {"taintVertex": "call-arg(20, -1)", "owner": "function src"},
                "absorbed": {
                    "taintVertex": "call-arg(21, 0)",
                    "owner": "function log_one",
                    "caller": "main",
                    "physicalLocations": [{
                        "artifactLocation": {"uri": "a.c", "index": 0},
                        "region": {"startLine": 21}
                    }],
                    "callee": "log_one",
                    "argument": 0
                },
                "callSitesReached": 2,
                "flowPathLength": 3
            }
        })
    }

    fn parse(v: &Value, atoms: &mut Atoms) -> Result<Parsed, Error> {
        parse_runs(&serde_json::to_vec(v).unwrap(), atoms)
    }

    /// `doc()` with `value` at each JSON pointer (a missing last key is added).
    fn edit<P: AsRef<str>>(edits: &[(P, Value)]) -> Value {
        let mut d = doc();
        for (ptr, value) in edits {
            let (parent, key) = ptr.as_ref().rsplit_once('/').unwrap();
            match d.pointer_mut(parent) {
                Some(Value::Object(m)) => {
                    m.insert(key.to_string(), value.clone());
                }
                Some(Value::Array(xs)) => xs[key.parse::<usize>().unwrap()] = value.clone(),
                _ => panic!("no object or array at {parent}"),
            }
        }
        d
    }

    /// `doc()` without the key at each JSON pointer.
    fn remove<P: AsRef<str>>(ptrs: &[P]) -> Value {
        let mut d = doc();
        for ptr in ptrs {
            let (parent, key) = ptr.as_ref().rsplit_once('/').unwrap();
            let m = d.pointer_mut(parent).unwrap().as_object_mut().unwrap();
            assert!(m.remove(key).is_some(), "nothing at {}", ptr.as_ref());
        }
        d
    }

    const FIRST: &str = "/runs/0/results/0";
    const INV: &str = "/runs/0/invocations/0";
    /// The execution notification `doc()` writes first.
    const NOTE: &str = "/runs/0/invocations/0/toolExecutionNotifications/0";
    /// The properties of `doc()`'s absorbing result.
    const ABSORBING: &str = "/runs/0/results/3/properties";

    /// `doc()`'s notification and status rows, sorted.
    const NOTIFICATION_ROWS: [&str; 2] = [
        r#"{"descriptor":{"id":"CTADL0102"},"level":"note","message":{"id":"no-paths-found"},"properties":{"flags":["a","b"]}}"#,
        r#"{"descriptor":{"id":"CTADL0111"},"level":"warning","message":{"id":"call-without-body"},"properties":{"calls":3,"function":"sink_fn"}}"#,
    ];
    const STATUS_ROW: &str = r#"{"executionSuccessful":true,"exitCode":0}"#;
    /// `doc()`'s query row.
    const QUERY_ROW: &str = r#"{"name":"q","text":"source(kind = \"L\") -> each sink"}"#;
    /// `doc()`'s run query.
    const QUERY: &str = "/runs/0/properties/query";
    /// The form of `doc()`'s run query.
    const FORM: RunForm = RunForm::Recorded(Form {
        each_source: false,
        each_sink: true,
        absorbing: false,
    });

    /// Every kept field of `doc()` lands where the raw types say.
    #[test]
    fn reads_kept_fields() {
        use sarif_canon::types::RawLogicalRef::{Index, Inline};
        let mut atoms = Atoms::new();
        let parsed = parse(&doc(), &mut atoms).unwrap();
        let rows: Vec<&str> = parsed
            .notifications
            .iter()
            .map(|(r, _)| r.as_str())
            .collect();
        assert_eq!(rows, NOTIFICATION_ROWS);
        let ids: Vec<Option<&str>> = parsed
            .notifications
            .iter()
            .map(|(_, id)| id.as_deref())
            .collect();
        assert_eq!(ids, [Some("CTADL0102"), Some("CTADL0111")]);
        assert_eq!(parsed.forms, [FORM]);
        assert_eq!(parsed.statuses, [STATUS_ROW]);
        assert_eq!(parsed.queries, [QUERY_ROW]);
        let runs = parsed.runs;
        let a = |s: &str| atoms.get_id(s).unwrap_or_else(|| panic!("no atom {s}"));
        let none = Props {
            labels: None,
            sink_labels: None,
            vertex: None,
            vertices: None,
            source_fns: None,
            sink_fns: None,
            tainted_formals: None,
            import: None,
            saturating: None,
            source: None,
            sink: None,
            absorbed: None,
            absorbed_callee: None,
            absorbed_argument: None,
            call_sites_reached: None,
            flow_path_length: None,
        };
        let no_region = Region {
            start_line: None,
            start_column: None,
            end_line: None,
            end_column: None,
            byte_offset: None,
            byte_length: None,
        };
        let logical_only = |r| RawLocation {
            physical: None,
            logical: vec![Index(r)],
        };
        let want = vec![RawRun {
            logical: vec![
                RawLogical { fqn: a("main") },
                RawLogical { fqn: a("sink_fn") },
            ],
            results: vec![
                RawResult {
                    rule: Some(a("C0001")),
                    kind: a("fail"),
                    level: a("error"),
                    locations: vec![RawLocation {
                        physical: Some(Physical {
                            base: Some(a("SRC0")),
                            uri: Some(a("a.c")),
                            region: Region {
                                start_line: Some(3),
                                start_column: Some(1),
                                end_line: Some(4),
                                end_column: Some(9),
                                byte_offset: Some(10),
                                byte_length: Some(4),
                            },
                            address: None,
                        }),
                        logical: vec![Index(0), Inline(a("inline_fqn"))],
                    }],
                    code_flows: vec![RawCodeFlow {
                        thread_flows: vec![RawThreadFlow {
                            steps: vec![
                                RawStep {
                                    order: Some(1),
                                    kinds: vec![a("taint")],
                                    location: Some(logical_only(0)),
                                    vertex: Some(a("call-arg(12, 0).f")),
                                    callee: Some(a("snk")),
                                    summarized: None,
                                },
                                RawStep {
                                    order: Some(2),
                                    kinds: vec![a("call"), a("taint")],
                                    location: Some(RawLocation {
                                        physical: Some(Physical {
                                            base: None,
                                            uri: None,
                                            region: no_region.clone(),
                                            address: Some(Address {
                                                absolute: Some(4096),
                                                relative: Some(16),
                                                kind: Some(a("instruction")),
                                            }),
                                        }),
                                        logical: vec![Index(1)],
                                    }),
                                    vertex: None,
                                    callee: Some(a("snk2")),
                                    summarized: None,
                                },
                                RawStep {
                                    order: Some(3),
                                    kinds: vec![],
                                    location: None,
                                    vertex: None,
                                    callee: None,
                                    summarized: None,
                                },
                            ],
                        }],
                    }],
                    props: Props {
                        labels: Some(vec![a("L")]),
                        sink_labels: Some(vec![a("S")]),
                        vertices: Some({
                            let mut v = vec![a("call-arg(12, 0).f"), a("local(x)")];
                            v.sort_unstable();
                            v
                        }),
                        source_fns: Some(vec![a("src")]),
                        sink_fns: Some(vec![a("snk")]),
                        import: Some(a("imp")),
                        source: Some(End {
                            vertex: a("call-arg(12, 0).f"),
                            owner: a("function main"),
                            caller: Some(a("run")),
                            physical: vec![Physical {
                                base: None,
                                uri: Some(a("a.c")),
                                region: Region {
                                    start_line: Some(3),
                                    ..no_region.clone()
                                },
                                address: None,
                            }],
                            saturating: Some(false),
                        }),
                        sink: Some(End {
                            vertex: a("local(x)"),
                            owner: a("global g"),
                            caller: None,
                            physical: vec![],
                            saturating: None,
                        }),
                        ..none.clone()
                    },
                },
                RawResult {
                    rule: Some(a("C0003")),
                    kind: a("informational"),
                    level: a("none"),
                    locations: vec![logical_only(1)],
                    code_flows: vec![],
                    props: Props {
                        labels: Some(vec![a("L")]),
                        vertex: Some(a("call-arg(99, -1)")),
                        saturating: Some(true),
                        ..none.clone()
                    },
                },
                RawResult {
                    rule: Some(a("C0007")),
                    kind: a("informational"),
                    level: a("none"),
                    locations: vec![logical_only(0)],
                    code_flows: vec![],
                    props: Props {
                        tainted_formals: Some(vec![Keyed {
                            key: a("0"),
                            values: vec![a("L"), a("M")],
                        }]),
                        ..none.clone()
                    },
                },
                RawResult {
                    rule: Some(a("C0007.absorbing-function")),
                    kind: a("review"),
                    level: a("none"),
                    locations: vec![logical_only(0)],
                    code_flows: vec![],
                    props: Props {
                        labels: Some(vec![a("L")]),
                        source_fns: Some(vec![a("src")]),
                        source: Some(End {
                            vertex: a("call-arg(20, -1)"),
                            owner: a("function src"),
                            caller: None,
                            physical: vec![],
                            saturating: None,
                        }),
                        absorbed: Some(End {
                            vertex: a("call-arg(21, 0)"),
                            owner: a("function log_one"),
                            caller: Some(a("main")),
                            physical: vec![Physical {
                                base: None,
                                uri: Some(a("a.c")),
                                region: Region {
                                    start_line: Some(21),
                                    ..no_region.clone()
                                },
                                address: None,
                            }],
                            saturating: None,
                        }),
                        absorbed_callee: Some(a("log_one")),
                        absorbed_argument: Some(a("0")),
                        call_sites_reached: Some(a("2")),
                        flow_path_length: Some(a("3")),
                        ..none.clone()
                    },
                },
                RawResult {
                    rule: None,
                    kind: a("fail"),
                    level: a("warning"),
                    locations: vec![],
                    code_flows: vec![],
                    props: none,
                },
            ],
        }];
        assert_eq!(runs, want);
        // `taintVertices` reads the same as an array and as an object with two keys holding
        // the same vertices.
        let vs = format!("{FIRST}/properties/taintVertices");
        for value in [
            json!(["local(x)", "call-arg(12, 0).f"]),
            json!({"L": ["call-arg(12, 0).f", "local(x)"], "M": ["local(x)", "call-arg(12, 0).f"]}),
        ] {
            let other = parse(&edit(&[(&vs, value.clone())]), &mut atoms).unwrap();
            assert_eq!(other.runs, want, "{value}");
        }
        // No dropped string was interned.
        for s in [
            "Taint flow",
            "here",
            "r",
            "f(x)",
            "member",
            "n",
            "file:///a/src/",
            "/a/b",
            "ctadl",
            "0.1.7",
            "CTADL0111",
            "call-without-body",
            "sink_fn has no body, called 3 times",
            "CFG1",
            "q",
            "source(kind = \"L\") -> each sink",
            "Taint reaches argument 0 of log_one, which has no body and no model",
        ] {
            assert_eq!(atoms.get_id(s), None, "{s}");
        }
    }

    /// A change to any kept field changes the parse.
    #[test]
    fn kept_fields_matter() {
        let tf = format!("{FIRST}/codeFlows/0/threadFlows/0/locations");
        let phys = format!("{FIRST}/locations/0/physicalLocation");
        let props = format!("{FIRST}/properties");
        let edits: Vec<(String, Value)> = vec![
            (format!("{FIRST}/ruleId"), json!("C0002")),
            (format!("{FIRST}/kind"), json!("pass")),
            (format!("{FIRST}/level"), json!("note")),
            (format!("{phys}/artifactLocation/uri"), json!("b.c")),
            (format!("{phys}/artifactLocation/uriBaseId"), json!("SRC1")),
            (format!("{phys}/region/startLine"), json!(30)),
            (format!("{phys}/region/startColumn"), json!(2)),
            (format!("{phys}/region/endLine"), json!(40)),
            (format!("{phys}/region/endColumn"), json!(10)),
            (format!("{phys}/region/byteOffset"), json!(11)),
            (format!("{phys}/region/byteLength"), json!(5)),
            (
                format!("{FIRST}/locations/0/logicalLocations/0/index"),
                json!(1),
            ),
            (
                format!("{FIRST}/locations/0/logicalLocations/1/fullyQualifiedName"),
                json!("other"),
            ),
            (
                "/runs/0/logicalLocations/0/fullyQualifiedName".into(),
                json!("main2"),
            ),
            ("/runs/0/logicalLocations/1/name".into(), json!("sink_fn2")),
            (format!("{tf}/0/executionOrder"), json!(0)),
            (format!("{tf}/0/kinds/0"), json!("return")),
            (
                format!("{tf}/0/location/logicalLocations/0/index"),
                json!(1),
            ),
            (
                format!("{tf}/1/location/physicalLocation/address/absoluteAddress"),
                json!(4097),
            ),
            (
                format!("{tf}/1/location/physicalLocation/address/relativeAddress"),
                json!(17),
            ),
            (
                format!("{tf}/1/location/physicalLocation/address/kind"),
                json!("data"),
            ),
            (
                format!("{tf}/0/properties/taintVertex"),
                json!("call-arg(12, 1).f"),
            ),
            (
                format!("{tf}/0/properties/taintVertex"),
                json!("call-arg(12, 0).g"),
            ),
            (format!("{tf}/0/properties/callee"), json!("snk3")),
            (format!("{tf}/1/properties/callee"), json!("snk3")),
            (format!("{tf}/1/properties/summarized"), json!(true)),
            (format!("{props}/taintLabels/0"), json!("M")),
            (format!("{props}/sinkLabels/0"), json!("T")),
            (format!("{props}/taintVertices/L/1"), json!("local(y)")),
            (
                format!("{props}/taintVertices/L/0"),
                json!("call-arg(12, 1).f"),
            ),
            (format!("{props}/taintVertices"), json!({"M": ["local(x)"]})),
            (format!("{props}/sourceFunctions/0"), json!("src2")),
            (format!("{props}/sinkFunctions/0"), json!("snk2")),
            (format!("{props}/import"), json!("imp2")),
            (
                "/runs/0/results/1/properties/taintVertex".into(),
                json!("call-arg(99, -2)"),
            ),
            (
                "/runs/0/results/2/properties/taintedFormals/0/1".into(),
                json!("N"),
            ),
            (
                "/runs/0/results/2/properties/taintedFormals".into(),
                json!({"1": ["L", "M"]}),
            ),
            (
                format!("{ABSORBING}/absorbed/taintVertex"),
                json!("call-arg(22, 0)"),
            ),
            (
                format!("{ABSORBING}/absorbed/physicalLocations/0/region/startLine"),
                json!(22),
            ),
            (format!("{ABSORBING}/absorbed/callee"), json!("log_two")),
            (format!("{ABSORBING}/absorbed/argument"), json!(1)),
            (format!("{ABSORBING}/callSitesReached"), json!(1)),
            (format!("{ABSORBING}/flowPathLength"), json!(4)),
            (format!("{INV}/executionSuccessful"), json!(false)),
            (format!("{INV}/exitCode"), json!(1)),
            (format!("{NOTE}/level"), json!("error")),
            (format!("{NOTE}/descriptor/id"), json!("CTADL0112")),
            (format!("{NOTE}/message/id"), json!("other")),
            (format!("{NOTE}/properties/calls"), json!(4)),
            (format!("{QUERY}/text"), json!("source -> sink")),
            (format!("{QUERY}/name"), json!("r")),
            (format!("{QUERY}/eachSource"), json!(true)),
            (format!("{QUERY}/eachSink"), json!(false)),
        ];
        let mut atoms = Atoms::new();
        let base = parse(&doc(), &mut atoms).unwrap();
        for (ptr, value) in edits {
            let edited = edit(&[(&ptr, value)]);
            assert_ne!(edited, doc(), "{ptr}: the edit changed nothing");
            assert_ne!(parse(&edited, &mut atoms).unwrap(), base, "{ptr}");
        }
        for ptr in [
            format!("{INV}/exitCode"),
            format!("{tf}/0/properties/taintVertex"),
            format!("{tf}/0/properties/callee"),
            format!("{tf}/1/properties/callee"),
            format!("{QUERY}/name"),
            format!("{QUERY}/eachSource"),
            format!("{QUERY}/eachSink"),
            QUERY.into(),
            format!("{ABSORBING}/callSitesReached"),
            format!("{ABSORBING}/flowPathLength"),
            format!("{ABSORBING}/absorbed"),
        ] {
            let removed = remove(std::slice::from_ref(&ptr));
            assert_ne!(parse(&removed, &mut atoms).unwrap(), base, "{ptr}");
        }
        // `taintVertices` is its set of vertices: which label holds a vertex, and how many do,
        // makes no difference.
        for value in [
            json!({"M": ["call-arg(12, 0).f", "local(x)"]}),
            json!({"L": ["call-arg(12, 0).f"], "M": ["local(x)", "call-arg(12, 0).f"]}),
        ] {
            let edited = edit(&[(&format!("{props}/taintVertices"), value.clone())]);
            assert_ne!(edited, doc(), "{value}: the edit changed nothing");
            assert_eq!(parse(&edited, &mut atoms).unwrap(), base, "{value}");
        }
        let mut one_fewer = doc();
        one_fewer
            .pointer_mut(&format!("{INV}/toolExecutionNotifications"))
            .unwrap()
            .as_array_mut()
            .unwrap()
            .remove(0);
        assert_ne!(parse(&one_fewer, &mut atoms).unwrap(), base);
    }

    #[test]
    fn drops_unread_fields() {
        let tf = format!("{FIRST}/codeFlows/0/threadFlows/0");
        let phys = format!("{FIRST}/locations/0/physicalLocation");
        let props = format!("{FIRST}/properties");
        let edits: Vec<(String, Value)> = vec![
            (format!("{FIRST}/message/text"), json!("changed")),
            (
                format!("{FIRST}/locations/0/message/text"),
                json!("changed"),
            ),
            (
                format!("{FIRST}/codeFlows/0/message/text"),
                json!("changed"),
            ),
            (format!("{tf}/message/text"), json!("changed")),
            (
                format!("{tf}/locations/0/location/message/text"),
                json!("changed"),
            ),
            (format!("{tf}/locations/0/properties/other"), json!(2)),
            (format!("{FIRST}/ruleIndex"), json!(7)),
            (format!("{phys}/artifactLocation/index"), json!(3)),
            (format!("{phys}/region/message/text"), json!("changed")),
            (format!("{phys}/region/snippet/text"), json!("changed")),
            (
                format!("{FIRST}/locations/0/logicalLocations/1/name"),
                json!("m"),
            ),
            ("/runs/0/logicalLocations/0/name".into(), json!("main2")),
            ("/runs/0/logicalLocations/0/kind".into(), json!("function")),
            (format!("{props}/fileSpanId"), json!(40)),
            (format!("{props}/funcId"), json!(50)),
            (format!("{props}/insnId"), json!(60)),
            (format!("{props}/sourceCallee"), json!("other")),
            (format!("{props}/sinkCallee"), json!("other")),
            (format!("{INV}/commandLine"), json!("ctadl query /c")),
            (format!("{INV}/startTimeUtc"), json!("2026-02-02T00:00:00Z")),
            (format!("{NOTE}/message/text"), json!("changed")),
            (
                format!("{NOTE}/message/arguments"),
                json!(["other_fn", "4"]),
            ),
            (
                format!("{INV}/toolConfigurationNotifications/0/level"),
                json!("error"),
            ),
            (format!("{INV}/exitCodeDescription"), json!("changed")),
            (format!("{INV}/arguments"), json!(["query", "/c"])),
            (
                format!("{INV}/ruleConfigurationOverrides/0/configuration/enabled"),
                json!(true),
            ),
            ("/runs/0/tool/driver/version".into(), json!("0.1.8")),
            (
                "/runs/0/originalUriBaseIds/SRC0/uri".into(),
                json!("file:///c/src/"),
            ),
            ("/runs/0/properties/parquet_dir".into(), json!("/c")),
            ("/runs/0/properties/other".into(), json!(1)),
            (format!("{QUERY}/results"), json!(2)),
            (format!("{QUERY}/other"), json!("x")),
            ("/properties/parquet_dirs".into(), json!(["/c"])),
            (
                "/properties/query".into(),
                json!({"text": "source -> sink"}),
            ),
        ];
        let mut atoms = Atoms::new();
        let base = parse(&doc(), &mut atoms).unwrap();
        let all: Vec<(&str, Value)> = edits.iter().map(|(p, v)| (p.as_str(), v.clone())).collect();
        for edit1 in &all {
            let edited = edit(std::slice::from_ref(edit1));
            assert_ne!(edited, doc(), "{}: the edit changed nothing", edit1.0);
            assert_eq!(parse(&edited, &mut atoms).unwrap(), base, "{}", edit1.0);
        }
        assert_eq!(parse(&edit(&all), &mut atoms).unwrap(), base);
        // Removing what is dropped is no change either.
        let removed = remove(&[
            format!("{FIRST}/ruleIndex"),
            format!("{tf}/locations/0/properties/other"),
            format!("{props}/sourceCallee"),
            format!("{props}/fileSpanId"),
            format!("{NOTE}/message/text"),
            format!("{NOTE}/message/arguments"),
            format!("{INV}/toolConfigurationNotifications"),
            format!("{INV}/exitCodeDescription"),
            format!("{INV}/arguments"),
            format!("{INV}/ruleConfigurationOverrides"),
            format!("{INV}/commandLine"),
            "/runs/0/originalUriBaseIds".into(),
            "/runs/0/properties/parquet_dir".into(),
            format!("{QUERY}/results"),
        ]);
        assert_eq!(parse(&removed, &mut atoms).unwrap(), base);
    }

    /// A step's `summarized` is read as the boolean it is; a step without it has `None`.
    #[test]
    fn step_summarized() {
        let tf = format!("{FIRST}/codeFlows/0/threadFlows/0/locations");
        let summarized = |d: &Value| -> Vec<Option<bool>> {
            let parsed = parse(d, &mut Atoms::new()).unwrap();
            parsed.runs[0].results[0].code_flows[0].thread_flows[0]
                .steps
                .iter()
                .map(|s| s.summarized)
                .collect()
        };
        assert_eq!(summarized(&doc()), [None, None, None]);
        for b in [true, false] {
            let d = edit(&[(&format!("{tf}/1/properties/summarized"), json!(b))]);
            assert_eq!(summarized(&d), [None, Some(b), None], "{b}");
        }
    }

    #[test]
    fn kind_level_defaults() {
        let mut atoms = Atoms::new();
        let absent = parse(
            &remove(&[&format!("{FIRST}/kind"), &format!("{FIRST}/level")]),
            &mut atoms,
        );
        let explicit = parse(
            &edit(&[
                (&format!("{FIRST}/kind"), json!("fail")),
                (&format!("{FIRST}/level"), json!("warning")),
            ]),
            &mut atoms,
        );
        assert_eq!(absent.unwrap(), explicit.unwrap());
        // `doc()`'s level is `error`, not the default.
        let no_level = parse(&remove(&[&format!("{FIRST}/level")]), &mut atoms).unwrap();
        assert_ne!(no_level, parse(&doc(), &mut atoms).unwrap());
        let pass = edit(&[(&format!("{FIRST}/kind"), json!("pass"))]);
        let no_kind = remove(&[&format!("{FIRST}/kind")]);
        assert_ne!(
            parse(&pass, &mut atoms).unwrap(),
            parse(&no_kind, &mut atoms).unwrap()
        );
    }

    #[test]
    fn absent_and_empty_differ() {
        let mut atoms = Atoms::new();
        for key in ["taintLabels", "sinkLabels"] {
            let ptr = format!("{FIRST}/properties/{key}");
            let empty = parse(&edit(&[(&ptr, json!([]))]), &mut atoms);
            let absent = parse(&remove(&[&ptr]), &mut atoms);
            assert_ne!(empty.unwrap(), absent.unwrap(), "{key}");
        }
    }

    #[test]
    fn bad_inputs_error() {
        let mut atoms = Atoms::new();
        assert!(matches!(
            parse_runs(b"{not json", &mut atoms),
            Err(Error::Sarif(_))
        ));
        assert!(matches!(
            parse(
                &edit(&[(&format!("{FIRST}/kind"), json!("bogus"))]),
                &mut atoms
            ),
            Err(Error::Sarif(_))
        ));
        for (key, value) in [
            ("taintLabels", json!("L")),
            ("taintLabels", json!([1])),
            ("sinkLabels", json!("S")),
            ("sinkLabels", json!([1])),
            ("taintVertex", json!(["x"])),
            ("taintVertices", json!({"L": "x"})),
            ("taintVertices", json!([1])),
            ("taintVertices", json!("x")),
            ("sourceFunctions", json!({})),
            ("sinkFunctions", json!(null)),
            ("taintedFormals", json!({"0": [0]})),
            ("import", json!(3)),
            ("saturating", json!("true")),
            ("source", json!("x")),
            ("sink", json!(["x"])),
        ] {
            let bad = edit(&[(&format!("{FIRST}/properties/{key}"), value)]);
            match parse(&bad, &mut atoms) {
                Err(e @ Error::Property { key: k, owner, .. }) => {
                    assert_eq!(k, key);
                    assert_eq!(owner, Owner::Result, "{key}");
                    assert!(e.to_string().starts_with("result property"), "{e}");
                    if key == "taintVertices" {
                        assert_eq!(
                            e.to_string(),
                            "result property `taintVertices` is not an array of strings or \
                             an object of arrays of strings"
                        );
                    }
                }
                other => panic!("{key}: {other:?}"),
            }
        }
        let ends = [
            (
                "source/physicalLocations",
                json!({}),
                "source.physicalLocations",
            ),
            (
                "source/physicalLocations",
                json!([3]),
                "source.physicalLocations",
            ),
            ("source/taintVertex", json!(1), "source.taintVertex"),
            ("source/owner", json!(null), "source.owner"),
            ("source/saturating", json!(0), "source.saturating"),
            ("sink/owner", json!([]), "sink.owner"),
        ];
        for (ptr, value, key) in ends {
            let bad = edit(&[(&format!("{FIRST}/properties/{ptr}"), value)]);
            match parse(&bad, &mut atoms) {
                Err(Error::Property { key: k, owner, .. }) => {
                    assert_eq!(k, key, "{ptr}");
                    assert_eq!(owner, Owner::Result, "{ptr}");
                }
                other => panic!("{ptr}: {other:?}"),
            }
        }
        for (ptr, value, key, expected) in [
            ("absorbed", json!(["x"]), "absorbed", "an object"),
            ("absorbed/owner", json!(1), "absorbed.owner", "a string"),
            (
                "absorbed/callee",
                json!(null),
                "absorbed.callee",
                "a string",
            ),
            (
                "absorbed/argument",
                json!(-1),
                "absorbed.argument",
                "a non-negative integer",
            ),
            (
                "absorbed/argument",
                json!("0"),
                "absorbed.argument",
                "a non-negative integer",
            ),
            (
                "callSitesReached",
                json!(1.5),
                "callSitesReached",
                "a non-negative integer",
            ),
            (
                "flowPathLength",
                json!(-2),
                "flowPathLength",
                "a non-negative integer",
            ),
        ] {
            match parse(&edit(&[(format!("{ABSORBING}/{ptr}"), value)]), &mut atoms) {
                Err(e @ Error::Property { key: k, owner, .. }) => {
                    assert_eq!((k, owner), (key, Owner::Result), "{ptr}");
                    assert_eq!(
                        e.to_string(),
                        format!("result property `{key}` is not {expected}")
                    );
                }
                other => panic!("{ptr}: {other:?}"),
            }
        }
        for (path, key) in [
            (
                format!("{FIRST}/properties/source/taintVertex"),
                "source.taintVertex",
            ),
            (format!("{FIRST}/properties/sink/owner"), "sink.owner"),
            (format!("{ABSORBING}/absorbed/callee"), "absorbed.callee"),
            (
                format!("{ABSORBING}/absorbed/argument"),
                "absorbed.argument",
            ),
        ] {
            match parse(&remove(&[&path]), &mut atoms) {
                Err(Error::Property { key: k, .. }) => assert_eq!(k, key),
                other => panic!("{path}: {other:?}"),
            }
        }
        // An end without physical locations is read, as one with none.
        let pl = format!("{FIRST}/properties/source/physicalLocations");
        assert!(parse(&remove(&[&pl]), &mut atoms).is_ok());
        // An array of vertices is read.
        let vs = format!("{FIRST}/properties/taintVertices");
        assert!(parse(&edit(&[(&vs, json!(["x"]))]), &mut atoms).is_ok());
        let tf = format!("{FIRST}/codeFlows/0/threadFlows/0/locations");
        for (key, value, expected) in [
            ("taintVertex", json!(["x"]), "a string"),
            ("callee", json!(3), "a string"),
            ("summarized", json!("true"), "a boolean"),
            ("summarized", json!(1), "a boolean"),
            ("summarized", json!(null), "a boolean"),
        ] {
            let what = format!("step {key} {value}");
            let bad = edit(&[(&format!("{tf}/0/properties/{key}"), value)]);
            match parse(&bad, &mut atoms) {
                Err(e @ Error::Property { key: k, owner, .. }) => {
                    assert_eq!(k, key, "{what}");
                    assert_eq!(owner, Owner::Step, "{what}");
                    assert_eq!(
                        e.to_string(),
                        format!("step property `{key}` is not {expected}")
                    );
                }
                other => panic!("{what}: {other:?}"),
            }
        }
        for (ptr, value, key, expected) in [
            (
                QUERY.to_string(),
                json!("source -> sink"),
                "query",
                "an object",
            ),
            (QUERY.to_string(), json!(null), "query", "an object"),
            (
                QUERY.to_string(),
                json!({"name": "q"}),
                "query.text",
                "a string",
            ),
            (format!("{QUERY}/text"), json!(3), "query.text", "a string"),
            (
                format!("{QUERY}/name"),
                json!(null),
                "query.name",
                "a string",
            ),
            (
                format!("{QUERY}/name"),
                json!(["q"]),
                "query.name",
                "a string",
            ),
            (
                format!("{QUERY}/eachSource"),
                json!("true"),
                "query.eachSource",
                "a boolean",
            ),
            (
                format!("{QUERY}/eachSink"),
                json!(null),
                "query.eachSink",
                "a boolean",
            ),
        ] {
            let what = format!("{ptr} {value}");
            match parse(&edit(&[(ptr, value)]), &mut atoms) {
                Err(e @ Error::Property { key: k, owner, .. }) => {
                    assert_eq!(k, key, "{what}");
                    assert_eq!(owner, Owner::Run, "{what}");
                    assert_eq!(
                        e.to_string(),
                        format!("run property `{key}` is not {expected}")
                    );
                }
                other => panic!("{what}: {other:?}"),
            }
        }
        assert!(matches!(
            parse(
                &edit(&[(
                    &format!("{FIRST}/locations/0/logicalLocations/0/index"),
                    json!(-1)
                )]),
                &mut atoms
            ),
            Err(Error::NegativeIndex(-1))
        ));
        assert!(matches!(
            parse(&remove(&["/runs/0/logicalLocations/1/name"]), &mut atoms),
            Err(Error::UnnamedLogical)
        ));
        assert!(matches!(
            parse(
                &edit(&[(
                    &format!("{FIRST}/locations/0/logicalLocations/1"),
                    json!({})
                )]),
                &mut atoms
            ),
            Err(Error::UnnamedLogical)
        ));
        let missing = Path::new(env!("CARGO_MANIFEST_DIR")).join("no-such-file.sarif");
        assert!(matches!(
            read_runs(&missing, &mut atoms),
            Err(Error::Read(_))
        ));
    }

    #[test]
    fn atoms_shared() {
        let mut atoms = Atoms::new();
        let a = parse(&doc(), &mut atoms).unwrap();
        // B interns a string A never had before the strings both have.
        let b = parse(
            &edit(&[(
                "/runs/0/logicalLocations/0/fullyQualifiedName",
                json!("fresh"),
            )]),
            &mut atoms,
        )
        .unwrap();
        let (a, b) = (&a.runs[0], &b.runs[0]);
        assert_eq!(a.results, b.results);
        assert_eq!(a.logical[1], b.logical[1]);
        assert_ne!(a.logical[0], b.logical[0]);
        assert_eq!(b.logical[0].fqn, atoms.get_id("fresh").unwrap());
    }

    #[test]
    fn reads_file_and_pools_runs() {
        let mut two_runs = doc();
        let run = two_runs["runs"][0].clone();
        two_runs["runs"].as_array_mut().unwrap().push(run);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sarif");
        std::fs::write(&path, serde_json::to_vec(&two_runs).unwrap()).unwrap();
        let mut atoms = Atoms::new();
        let parsed = read_runs(&path, &mut atoms).unwrap();
        let one = parse(&doc(), &mut atoms).unwrap();
        assert_eq!(parsed.runs.len(), 2);
        assert_eq!(parsed.runs[0], parsed.runs[1]);
        assert_eq!(parsed.runs[0], one.runs[0]);
        // Each run's rows, pooled and sorted.
        fn twice<T: Clone + Ord>(rows: &[T]) -> Vec<T> {
            let mut xs = [rows, rows].concat();
            xs.sort();
            xs
        }
        assert_eq!(parsed.notifications, twice(&one.notifications));
        assert_eq!(parsed.statuses, twice(&one.statuses));
        assert_eq!(parsed.queries, twice(&one.queries));
        assert_eq!(parsed.notifications.len(), 4);
        assert_eq!(parsed.statuses.len(), 2);
        assert_eq!(parsed.queries, [QUERY_ROW, QUERY_ROW]);
        assert_eq!(parsed.forms, [FORM, FORM]);
        // A run that records no query adds no row; the other run's stays. Each run has its
        // form, in file order.
        let mut one_without = two_runs.clone();
        one_without["runs"][0]["properties"]
            .as_object_mut()
            .unwrap()
            .remove("query");
        let parsed = parse(&one_without, &mut atoms).unwrap();
        assert_eq!(parsed.queries, [QUERY_ROW]);
        assert_eq!(parsed.forms, [RunForm::Unrecorded, FORM]);
        // A query without either flag has no form, and its row is as with them.
        for flag in ["eachSource", "eachSink"] {
            let mut lacking = two_runs.clone();
            lacking["runs"][1]["properties"]["query"]
                .as_object_mut()
                .unwrap()
                .remove(flag);
            let parsed = parse(&lacking, &mut atoms).unwrap();
            assert_eq!(parsed.queries, [QUERY_ROW, QUERY_ROW], "{flag}");
            assert_eq!(parsed.forms, [FORM, RunForm::Missing], "{flag}");
        }
    }

    /// A form's right side is `absorbing` when the text names that relation after the arrow,
    /// whatever a string on either side holds.
    #[test]
    fn the_text_names_the_right_side() {
        let mut atoms = Atoms::new();
        for (text, absorbing) in [
            ("query(each source -> each absorbing);", true),
            ("source -> absorbing", true),
            ("query(any source -> any absorbing);", true),
            ("query(source(kind = \"a\") ->absorbing);", true),
            ("source -> each sink", false),
            ("query(source(kind = \"a -> absorbing\") -> sink);", false),
            (
                "query(source(kind = \"\\\" -> absorbing\") -> sink);",
                false,
            ),
            ("source -> absorbing_too", false),
            ("absorbing", false),
        ] {
            let parsed = parse(&edit(&[(format!("{QUERY}/text"), json!(text))]), &mut atoms);
            let want = RunForm::Recorded(Form {
                each_source: false,
                each_sink: true,
                absorbing,
            });
            assert_eq!(parsed.unwrap().forms, [want], "{text}");
        }
    }

    fn notification(v: Value) -> sarif::Notification {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn notification_row_canonical() {
        // The same keys in other orders, at the top and inside a property's value.
        let x = notification(json!({
            "level": "warning",
            "descriptor": {"id": "D"},
            "message": {"id": "m", "text": "t"},
            "properties": {"p": {"b": 1, "a": {"y": 2, "x": [3, 1]}}}
        }));
        let y = notification(json!({
            "properties": {"p": {"a": {"x": [3, 1], "y": 2}, "b": 1}},
            "message": {"text": "u", "id": "m"},
            "descriptor": {"id": "D"},
            "level": "warning"
        }));
        let want = r#"{"descriptor":{"id":"D"},"level":"warning","message":{"id":"m"},"properties":{"p":{"a":{"x":[3,1],"y":2},"b":1}}}"#;
        assert_eq!(notification_row(&x), want);
        assert_eq!(notification_row(&y), want);
        // An array's order is kept.
        let z = notification(json!({
            "level": "warning",
            "descriptor": {"id": "D"},
            "message": {"id": "m", "text": "t"},
            "properties": {"p": {"b": 1, "a": {"y": 2, "x": [1, 3]}}}
        }));
        assert_ne!(notification_row(&x), notification_row(&z));
    }

    #[test]
    fn status_row_absent_exit_code() {
        let status = |v: Value| status_row(&serde_json::from_value(v).unwrap());
        let absent = status(json!({"executionSuccessful": true}));
        let zero = status(json!({"executionSuccessful": true, "exitCode": 0}));
        assert_eq!(absent, r#"{"executionSuccessful":true}"#);
        assert_eq!(zero, r#"{"executionSuccessful":true,"exitCode":0}"#);
        assert_ne!(absent, zero);
    }
}
