//! A directory holding sources in more than one language: `ctadl import` gives it one import per
//! language, recorded as sub-imports of the directory's own, so naming the directory indexes and
//! queries every language in it. Run through the binary, since choosing the languages is
//! `ctadl import`'s autodetection.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use ctadl_ascent::project::{ArtifactImport, ArtifactLanguage, hash_artifact};
use serde_json::Value;

/// A flow from `c_source` to `c_sink` on line 4.
const C_PROGRAM: &str = "int c_source(void) { return 0; }
void c_sink(int x) { }
void c_main(void) {
  c_sink(c_source());
}
";

/// A flow from `lua_source` to `lua_sink` on line 9.
const LUA_PROGRAM: &str = "local function lua_source()
  return io.read()
end

local function lua_sink(x)
  print(x)
end

lua_sink(lua_source())
";

const MODEL: &str = r#"{"model_generators":[
{"find":"methods","where":[{"constraint":"signature_match","names":["c_source","lua_source"]}],
 "model":{"sources":[{"port":"Return","kind":"UserInput"}]}},
{"find":"methods","where":[{"constraint":"signature_match","names":["c_sink","lua_sink"]}],
 "model":{"sinks":[{"port":"Argument(0)","kind":"UserInput"}]}}
]}"#;

/// Runs `ctadl` on the test store, and returns its stderr, failing the test if it fails.
fn ctadl(args: &[&std::ffi::OsStr]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_ctadl"))
        .arg("--store")
        .arg(crate::common::store_dir())
        .args(args)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "ctadl {args:?}: {stderr}");
    stderr
}

fn import(dir: &Path, name: &str) -> String {
    ctadl(&[
        "import".as_ref(),
        dir.as_os_str(),
        "--name".as_ref(),
        name.as_ref(),
    ])
}

/// The file name and line each `fail` result's sink is at, as `"a.c:4"`.
fn sinks(sarif: &Value) -> BTreeSet<String> {
    sarif["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|run| run["results"].as_array())
        .flatten()
        .filter(|r| r["kind"] == "fail")
        .map(|r| {
            let physical = &r["locations"][0]["physicalLocation"];
            let uri = physical["artifactLocation"]["uri"].as_str().unwrap_or("");
            let file = uri.rsplit('/').next().unwrap_or(uri);
            format!("{file}:{}", physical["region"]["startLine"])
        })
        .collect()
}

/// A directory of C and Lua imports both, and indexing it finds the flow in each.
#[test]
fn a_c_and_lua_directory_imports_and_indexes_both() {
    let store = crate::common::store_dir();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("src");
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(dir.join("a.c"), C_PROGRAM).unwrap();
    std::fs::write(dir.join("lib/b.lua"), LUA_PROGRAM).unwrap();

    let name = "mixed_c_lua";
    import(&dir, name);
    let container = ArtifactImport::load_by_name(name).unwrap();
    assert_eq!(
        container.sub_imports,
        ["mixed_c_lua__c", "mixed_c_lua__lua"]
    );
    assert_eq!(container.language, ArtifactLanguage::Mixed);
    for (child, language) in [
        ("mixed_c_lua__c", ArtifactLanguage::C),
        ("mixed_c_lua__lua", ArtifactLanguage::Lua),
    ] {
        let child = ArtifactImport::load_by_name(child).unwrap();
        assert_eq!(child.language, language);
        assert_eq!(child.artifact_path, container.artifact_path);
    }

    ctadl(&["index".as_ref(), name.as_ref()]);
    let models = store.join(format!("{name}.json"));
    std::fs::write(&models, MODEL).unwrap();
    let query = crate::common::query_file(store, "source -> each sink");
    let sarif = store.join(format!("{name}.sarif"));
    ctadl(&[
        "query".as_ref(),
        name.as_ref(),
        "-m".as_ref(),
        models.as_os_str(),
        "-m".as_ref(),
        query.as_os_str(),
        "-o".as_ref(),
        sarif.as_os_str(),
    ]);
    let sarif: Value = serde_json::from_slice(&std::fs::read(&sarif).unwrap()).unwrap();
    assert_eq!(
        sinks(&sarif),
        BTreeSet::from(["a.c:4".to_string(), "b.lua:9".to_string()])
    );
}

/// An unchanged directory is not imported again; a change to one language's files re-imports
/// the directory, and each language's import records the directory's new hash.
#[test]
fn a_mixed_directory_is_reimported_when_any_file_changes() {
    crate::common::store_dir();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("a.c"), C_PROGRAM).unwrap();
    std::fs::write(dir.join("b.lua"), LUA_PROGRAM).unwrap();

    let name = "mixed_rehash";
    import(dir, name);
    assert!(
        import(dir, name).contains(&format!("skipping import '{name}'")),
        "an unchanged directory is not imported again"
    );

    std::fs::write(dir.join("b.lua"), format!("{LUA_PROGRAM}-- changed\n")).unwrap();
    let stderr = import(dir, name);
    assert!(!stderr.contains("skipping"), "{stderr}");
    let hash = hash_artifact(&std::fs::canonicalize(dir).unwrap()).unwrap();
    for import in [name, "mixed_rehash__c", "mixed_rehash__lua"] {
        let import = ArtifactImport::load_by_name(import).unwrap();
        assert_eq!(import.hash.as_ref(), Some(&hash), "{}", import.name);
    }
}
