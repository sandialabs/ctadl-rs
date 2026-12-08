//! Sources and sinks on a local, end to end.
//!
//! A `local(L)` port seeds one vertex: the local's lowest SSA version left in the index graph,
//! here its first assignment. A later value the program puts in the same local is a later
//! version, which the port does not name (`docs/portcullis.md`, `local(L)`).

use crate::common::{indexed_project, store_dir};
use ctadl_ascent::project::ArtifactLanguage;

/// `x` holds two unrelated values, one after the other. The `+ 1` keeps each assignment from
/// being a copy, which copy propagation would fold into the call's result, leaving `x` no
/// version at all.
const PROGRAM: &str = r"
void sink_a(int x);
void sink_b(int x);
int first(void);
int second(void);

void reuse(void) {
  int x = first() + 1;
  sink_a(x);
  x = second() + 1;
  sink_b(x);
}
";

/// The last step of every flow path `query` finds in `project`, which names its sink.
fn flow_ends(
    project: &ctadl_ascent::project::AnalysisProject,
    dir: &std::path::Path,
    name: &str,
    query: &str,
) -> Vec<String> {
    let models = dir.join(format!("{name}.ctadl"));
    std::fs::write(&models, query).unwrap();
    let sarif = dir.join(format!("{name}.sarif"));
    crate::common::query(project, &[models], &sarif, None).expect("querying");
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&sarif).unwrap()).unwrap();
    doc["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["ruleId"] == "C0001.tainted-path" && r["kind"] == "fail")
        .map(|r| {
            let steps = r["codeFlows"][0]["threadFlows"][0]["locations"]
                .as_array()
                .unwrap();
            steps.last().unwrap()["location"]["message"]["text"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

/// `local(x)` names `x`'s first value only: as a source it reaches `sink_a` and not `sink_b`,
/// and as a sink it is reached from `first` and not from `second`. The later value is named by
/// the call that produces it.
#[test]
fn a_local_port_names_the_locals_first_value_only() {
    let dir = store_dir().join("local_port_first_version");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("reuse.c");
    std::fs::write(&src, PROGRAM).unwrap();
    let project = indexed_project("local_port_first_version", ArtifactLanguage::C, &src, &[]);
    let sinks = r#"sink(F::arg(0), kind = "a") :- fun(F, name = "sink_a");
                   sink(F::arg(0), kind = "b") :- fun(F, name = "sink_b");"#;
    let local_x = r#"fun(F, name = "reuse"), local(F, L, name = "x")"#;

    let ends = flow_ends(
        &project,
        &dir,
        "source_local",
        &format!("source(F::local(L), kind = \"x\") :- {local_x};\n{sinks}"),
    );
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert!(ends[0].contains("sink_a"), "{ends:?}");

    for (callee, reached) in [("first", true), ("second", false)] {
        let ends = flow_ends(
            &project,
            &dir,
            &format!("sink_local_{callee}"),
            &format!(
                "source(F::return, kind = \"r\") :- fun(F, name = \"{callee}\");\n\
                 sink(F::local(L), kind = \"x\") :- {local_x};"
            ),
        );
        assert_eq!(ends.len(), usize::from(reached), "{callee}: {ends:?}");
    }

    let ends = flow_ends(
        &project,
        &dir,
        "source_second",
        &format!(
            "source(S::return, kind = \"second\") :-\n  \
             callsite(C, S, callee_string = G), fun(G, name = \"second\"), fun(C, name = \"reuse\");\n\
             {sinks}"
        ),
    );
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert!(ends[0].contains("sink_b"), "{ends:?}");
}
