//! The labels a `C0001` path result carries: `taintLabels`, the labels of the sources the path
//! starts from (its first vertex, with the same saturating flag), and `sinkLabels`, those of
//! every sink on its last vertex. A path is reported whatever the two labels are.
//!
//! The fixture is `labels.c` indexed with `labels.json` and queried for a path from each source.
//! Every flow in it ends at the one sink, `sink_exec`, labelled `Exec`; the tests tell the
//! results apart by their `sourceFunctions`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ctadl_ascent::cli;
use ctadl_ascent::project::{AnalysisProject, ArtifactImport, ArtifactLanguage, SubImports};
use serde_json::Value;

use crate::common::{self, store_dir};

fn fixture(name: &str) -> PathBuf {
    [env!("CARGO_MANIFEST_DIR"), "tests", "c", name]
        .iter()
        .collect()
}

/// The project of `labels.c`, indexed with `labels.json`.
fn project() -> AnalysisProject {
    const PROJECT: &str = "sink_labels_proj";
    static INDEXED: OnceLock<()> = OnceLock::new();
    INDEXED.get_or_init(|| {
        store_dir();
        let name = "sink_labels";
        let import =
            ArtifactImport::try_create(name, ArtifactLanguage::C, &fixture("labels.c")).unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        let project = AnalysisProject::try_create(PROJECT, &[name], SubImports::All).unwrap();
        cli::index(
            &project,
            &[],
            &[fixture("labels.json")],
            false,
            cli::IndexOptions::default(),
        )
        .unwrap();
    });
    AnalysisProject::try_load_name(PROJECT).unwrap()
}

/// Queries `labels.c` with `labels.json` and a file holding `query(<form>);`, writing
/// `<out>.sarif` in the store, and returns the run's status and its SARIF.
fn query(form: &str, out: &str) -> (cli::QueryStatus, Value) {
    let project = project();
    let sarif: &Path = &store_dir().join(format!("{out}.sarif"));
    let models = [
        fixture("labels.json"),
        common::query_file(store_dir(), form),
    ];
    let status = common::query(&project, &models, sarif, None).unwrap();
    let doc = serde_json::from_slice(&std::fs::read(sarif).unwrap()).unwrap();
    (status, doc)
}

/// The SARIF of `labels.c`.
fn labels() -> &'static Value {
    static DOC: OnceLock<Value> = OnceLock::new();
    DOC.get_or_init(|| query("each source -> sink", "sink_labels").1)
}

fn strings(result: &Value, key: &str) -> Vec<String> {
    result["properties"][key]
        .as_array()
        .unwrap_or_else(|| panic!("no {key}: {result}"))
        .iter()
        .map(|l| l.as_str().unwrap().to_string())
        .collect()
}

/// The one path result whose source function is `source`.
fn result_from(source: &str) -> &'static Value {
    let doc = labels();
    let found: Vec<&Value> = doc["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| {
            r["ruleId"]
                .as_str()
                .is_some_and(|id| id.starts_with("C0001"))
        })
        .filter(|r| strings(r, "sourceFunctions") == [source])
        .collect();
    assert_eq!(
        found.len(),
        1,
        "expected one path result from {source}: {doc}"
    );
    found[0]
}

/// A source labelled `Net` reaches a sink labelled `Exec`: the path is reported, with each
/// label in its own property.
#[test]
fn cross_label_flow_carries_both_labels() {
    let result = result_from("src_net");
    assert_eq!(strings(result, "taintLabels"), ["Net"], "{result}");
    assert_eq!(strings(result, "sinkLabels"), ["Exec"], "{result}");
    assert_eq!(strings(result, "sinkFunctions"), ["sink_exec"], "{result}");
}

/// Two sources on one return, labelled `Net` and `File`: the result carries both.
#[test]
fn two_source_labels_on_one_vertex() {
    let result = result_from("src_net_file");
    assert_eq!(strings(result, "taintLabels"), ["File", "Net"], "{result}");
    assert_eq!(strings(result, "sinkLabels"), ["Exec"], "{result}");
}

/// A plain source `Plain` and a saturating source `Sat` on the bytes behind one returned
/// pointer are two sources. Only `Sat` taints the field the sink reads, so the one path from
/// `src_msg` is `Sat`'s, and only `Sat` is credited with it.
#[test]
fn labels_are_credited_by_source() {
    let result = result_from("src_msg");
    assert_eq!(strings(result, "taintLabels"), ["Sat"], "{result}");
    assert_eq!(strings(result, "sinkLabels"), ["Exec"], "{result}");
}

/// A query whose source side selects no matched source: the run warns, naming the side and the
/// query, records the query with no result, and reports no flow found, as a run of matched
/// endpoints with no path between them does.
#[test]
fn a_side_that_selects_nothing_is_named() {
    let (status, doc) = query(r#"source(kind = "Nope") -> sink"#, "sink_labels_nope");
    let text = r#"query(source(kind = "Nope") -> sink);"#;
    let run = &doc["runs"][0];
    let invocation = &run["invocations"][0];
    let warnings: Vec<&Value> = invocation["toolConfigurationNotifications"]
        .as_array()
        .expect("configuration notifications")
        .iter()
        .filter(|n| {
            n["descriptor"]["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("CTADL0013"))
        })
        .collect();
    assert_eq!(warnings.len(), 1, "{invocation}");
    let warning = warnings[0];
    assert_eq!(warning["level"], "warning", "{warning}");
    assert_eq!(warning["properties"]["side"], "source", "{warning}");
    assert_eq!(warning["properties"]["query"], text, "{warning}");

    assert_eq!(run["properties"]["query"]["text"], text, "{run}");
    assert_eq!(run["properties"]["query"]["results"], 0, "{run}");
    let results = run["results"].as_array().unwrap();
    let path_rule: Vec<&Value> = results
        .iter()
        .filter(|r| {
            r["ruleId"]
                .as_str()
                .is_some_and(|id| id.starts_with("C0001"))
        })
        .collect();
    assert_eq!(path_rule.len(), 1, "{path_rule:?}");
    assert_eq!(path_rule[0]["kind"], "open", "{}", path_rule[0]);

    // The exit status is that of a run whose query selects every endpoint.
    assert!(status.execution_successful);
    let selecting = &labels()["runs"][0]["invocations"][0];
    for key in ["executionSuccessful", "exitCode"] {
        assert_eq!(invocation[key], selecting[key], "{key}");
    }
    assert!(
        !selecting["toolConfigurationNotifications"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["descriptor"]["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("CTADL0013"))),
        "{selecting}"
    );
}
