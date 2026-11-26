//! The labels a `C0001` path result carries: `taintLabels`, the labels of every source on the
//! path's first vertex, and `sinkLabels`, those of every sink on its last. A path is reported
//! whatever the two labels are.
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

/// The SARIF of `labels.c`.
fn labels() -> &'static Value {
    static DOC: OnceLock<Value> = OnceLock::new();
    DOC.get_or_init(|| {
        store_dir();
        let name = "sink_labels";
        let import =
            ArtifactImport::try_create(name, ArtifactLanguage::C, &fixture("labels.c")).unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        let project =
            AnalysisProject::try_create("sink_labels_proj", &[name], SubImports::All).unwrap();
        let models = [fixture("labels.json")];
        cli::index(&project, &[], &models, false, cli::IndexOptions::default()).unwrap();
        let sarif: &Path = &store_dir().join("sink_labels.sarif");
        let query = [
            models[0].clone(),
            common::query_file(store_dir(), "each source -> sink"),
        ];
        common::query(&project, &query, sarif, None).unwrap();
        serde_json::from_slice(&std::fs::read(sarif).unwrap()).unwrap()
    })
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
/// pointer. Only `Sat` taints the field the sink reads, yet the result carries both labels:
/// labels are credited by the vertex a path starts at, which cannot tell the two apart. This is
/// a known false positive in the labels, not in the paths.
#[test]
fn labels_are_credited_by_vertex() {
    let result = result_from("src_msg");
    assert_eq!(strings(result, "taintLabels"), ["Plain", "Sat"], "{result}");
    assert_eq!(strings(result, "sinkLabels"), ["Exec"], "{result}");
}
