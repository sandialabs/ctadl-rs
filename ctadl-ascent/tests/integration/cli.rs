/*!
NOTE: Tests in this file have a special structure.

The store is a temp directory shared by every test in this binary (see [`crate::common`]). To make
sure it is set up for your store tests, wrap the test body in [`run_store_test`].

Also, tests need to be sure their artifact import and project names are distinct, across every
file in this binary. This needs to be done manually.

Every test kept here runs in milliseconds. Keep it that way: a case that needs a real artifact
belongs in `xtask`, and one that needs only a synthetic one belongs here.

*/
use std::path::PathBuf;
use std::process::Command;
use tempfile::tempdir;

use ctadl_ascent::cli;
use ctadl_ascent::project::*;

use crate::common::c_fixture;

/// Wrap the body of your store tests in this. See the note at the top of the file.
fn run_store_test<F>(test: F)
where
    F: FnOnce() + std::panic::UnwindSafe,
{
    crate::common::store_dir();
    let result = std::panic::catch_unwind(test);
    assert!(result.is_ok())
}

/// Importing a single `.c` file parses it into an IR program and stores it.
#[test]
fn test_cli_import_c_file() {
    run_store_test(|| {
        let dir = tempdir().unwrap();
        let file = dir.path().join("xfer.c");
        std::fs::write(
            &file,
            "int source();\nvoid sink(int);\nint transfer(int a) { return a; }\n",
        )
        .unwrap();

        let import =
            ArtifactImport::try_create("test_import_c_file", ArtifactLanguage::C, &file).unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();

        assert!(import.program_path().is_file());
        let data = std::fs::read(import.program_path()).unwrap();
        assert!(ctadl_ir::encode::decode_program(&data).is_ok());
    });
}

/// Importing a directory of C sources and headers parses every `.c`/`.h` file
/// underneath it as a translation unit of its own and lowers them into one program.
#[test]
fn test_cli_import_c_directory() {
    run_store_test(|| {
        let dir = tempdir().unwrap();
        let root = dir.path().join("c_sources");
        std::fs::create_dir_all(root.join("nested")).unwrap();
        // A header (declarations) and two .c files, one nested, that reference it.
        std::fs::write(root.join("util.h"), "int helper(int z);\n").unwrap();
        std::fs::write(
            root.join("main.c"),
            "int helper(int z) { return z; }\nint main() { return helper(1); }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("nested").join("more.c"),
            "int other(int a) { return a; }\n",
        )
        .unwrap();
        // A non-C file that must be ignored by the importer.
        std::fs::write(root.join("README.md"), "not C\n").unwrap();

        let import =
            ArtifactImport::try_create("test_import_c_dir", ArtifactLanguage::C, &root).unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();

        assert!(import.program_path().is_file());
        let data = std::fs::read(import.program_path()).unwrap();
        assert!(ctadl_ir::encode::decode_program(&data).is_ok());
    });
}

/// End-to-end: import `xfer.c`, index it, and run the `xfer.json` taint query. This
/// exercises the C-specific model wiring: `source`/`sink` are only *declared* in the C
/// source (no body), so the importer must register them as external functions for the
/// model's `signature` patterns to match them; the query must then find the
/// source -> sink flow through `transfer`. Also confirms imported C carries source
/// locations: the reported result, and the source and sink results, resolve to their lines in
/// `xfer.c`.
///
/// This is also the end-to-end check on element-address composition: `transfer(&x[1], s)`
/// passes the *address* `x.[1]`, `transfer` writes its parameter at `@p0.[1].deref`, and
/// `sink(x[2])` reads `x.[2].deref`. The flow exists only if those two paths compose --
/// offsets are summed where they meet -- which is why the fixture indexes two different
/// slots rather than one. The unit-test version of the same shape is
/// `address_of_element_composes_with_callee_index` in the tree-sitter frontend's `tests.rs`.
#[test]
fn test_cli_query_c_sources_and_sinks() {
    use ctadl_ascent::cli;
    use ctadl_ascent::codegen::CallResolutionStrategy;

    run_store_test(|| {
        let import =
            ArtifactImport::try_create("test_xfer_c", ArtifactLanguage::C, &c_fixture("xfer.c"))
                .unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();

        // `xfer.json`, and a model whose source port has two heads, one with `kind = "xfer"` and
        // one without: the port is one source either way, with the one kind given.
        let model_dir = tempdir().unwrap();
        let two_heads = model_dir.path().join("xfer.ctadl");
        std::fs::write(
            &two_heads,
            r#"source(F::return, kind = "xfer"), source(F::return) :- fun(F, name = "source");
sink(F::arg(0), kind = "xfer") :- fun(F, name = "sink");
"#,
        )
        .unwrap();
        for (proj, model) in [
            ("test_xfer_c_proj", c_fixture("xfer.json")),
            ("test_xfer_c_two_heads_proj", two_heads),
        ] {
            let project =
                AnalysisProject::try_create(proj, &["test_xfer_c"], SubImports::All).unwrap();
            let models = vec![model];
            cli::index(
                &project,
                &[],
                &models,
                false,
                cli::IndexOptions {
                    strategy: CallResolutionStrategy::default(),
                    ..Default::default()
                },
            )
            .unwrap();

            let out_dir = tempdir().unwrap();
            let sarif = out_dir.path().join("out.sarif");
            crate::common::query(&project, &models, &sarif, None).unwrap();

            let text = std::fs::read_to_string(&sarif).unwrap();
            let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
            let results = doc["runs"][0]["results"].as_array().unwrap();

            // The SARIF also holds informational `taint-source`/`taint-sink` results
            // describing which endpoints matched, and `tainted-path` itself reports a non-`fail`
            // result when the query ran but found nothing. Those are context, not findings, so
            // the flow assertions look only at the `fail` `tainted-path` results.
            let paths: Vec<_> = results
                .iter()
                .filter(|r| {
                    r["ruleId"]
                        .as_str()
                        .is_some_and(|id| id.contains("tainted-path"))
                        && r["kind"].as_str() == Some("fail")
                })
                .collect();

            // No model file states a query, so the run answers the default, `source -> sink`, which
            // reports one path when a source reaches a sink. The source (`s = source()`) flows
            // through `transfer` to the sink (`sink(x[2])`), so there is exactly one tainted-path
            // result.
            let query = &doc["runs"][0]["properties"]["query"];
            assert_eq!(query["text"], "query(source -> sink);", "{text}");
            assert_eq!(query["results"], 1, "{text}");
            assert_eq!(
                paths.len(),
                1,
                "expected exactly one source->sink flow, got: {text}"
            );
            let result = paths[0];

            // The reported location resolves back to a line in the C source, proving the
            // importer attached source-info spans that survive to SARIF.
            let region = &result["locations"][0]["physicalLocation"]["region"];
            assert!(
                region["startLine"].as_u64().is_some_and(|n| n > 0),
                "result has no source line: {result}"
            );

            // The code flow must visit the summarized interprocedural call itself, not
            // just its source and sink endpoints. `transfer` is analyzed by summary (the
            // flow links its actual-arg vertices by an intra edge rather than descending
            // into it), so its call on line 12 -- between `s = source()` on 11 and
            // `sink(x[2])` on 13 -- is on no Call/Return path edge and would be elided
            // unless the formatter surfaces the interior call-arg vertex. Assert all
            // three lines appear as code-flow steps.
            let mut step_lines = std::collections::BTreeSet::new();
            for flow in result["codeFlows"].as_array().into_iter().flatten() {
                for thread in flow["threadFlows"].as_array().into_iter().flatten() {
                    for loc in thread["locations"].as_array().into_iter().flatten() {
                        if let Some(line) =
                            loc["location"]["physicalLocation"]["region"]["startLine"].as_u64()
                        {
                            step_lines.insert(line);
                        }
                    }
                }
            }
            for line in [11, 12, 13] {
                assert!(
                    step_lines.contains(&line),
                    "code flow is missing line {line} (steps at lines {step_lines:?}); \
                 line 12 is the summarized `transfer(&x[1], s)` call: {text}"
                );
            }

            // The source and sink results are located at their calls: `s = source()` on line 11
            // and `sink(x[2])` on line 13.
            for (rule, line) in [("C0003.taint-source", 11), ("C0004.taint-sink", 13)] {
                let endpoint_lines: Vec<_> = results
                    .iter()
                    .filter(|r| r["ruleId"].as_str() == Some(rule))
                    .map(|r| r["locations"][0]["physicalLocation"]["region"]["startLine"].as_u64())
                    .collect();
                assert_eq!(
                    endpoint_lines,
                    [Some(line)],
                    "expected one {rule} result, at line {line}: {text}"
                );
            }
            let source_kinds: Vec<&serde_json::Value> = results
                .iter()
                .filter(|r| r["ruleId"].as_str() == Some("C0003.taint-source"))
                .map(|r| &r["properties"]["taintLabels"])
                .collect();
            assert_eq!(source_kinds, [&serde_json::json!(["xfer"])], "{text}");
        }
    });
}

/// One source reaching two sinks (`tests/tnt/one_source_two_sinks.tnt`) gives two paths,
/// both reported at the source's span. Each path's result must carry its own code flow only: when every result
/// at a span carried the flows of all paths there, a consumer reading a result's first
/// flow saw the same sink for both results and lost the other flow.
#[test]
fn test_cli_query_each_path_result_carries_only_its_flow() {
    use ctadl_ascent::cli;
    use ctadl_ascent::codegen::CallResolutionStrategy;

    run_store_test(|| {
        let tnt: PathBuf = [
            env!("CARGO_MANIFEST_DIR"),
            "tests",
            "tnt",
            "one_source_two_sinks.tnt",
        ]
        .iter()
        .collect();
        let import =
            ArtifactImport::try_create("test_two_sinks", ArtifactLanguage::Flowy, &tnt).unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();

        let project = AnalysisProject::try_create(
            "test_two_sinks_proj",
            &["test_two_sinks"],
            SubImports::All,
        )
        .unwrap();
        cli::index(
            &project,
            &[],
            &[],
            false,
            cli::IndexOptions {
                strategy: CallResolutionStrategy::default(),
                ..Default::default()
            },
        )
        .unwrap();

        let out_dir = tempdir().unwrap();
        let sarif = out_dir.path().join("out.sarif");
        let query = crate::common::query_file(out_dir.path(), "source -> each sink");
        crate::common::query(&project, &[query], &sarif, None).unwrap();

        let text = std::fs::read_to_string(&sarif).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        let paths: Vec<_> = doc["runs"][0]["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| {
                r["ruleId"]
                    .as_str()
                    .is_some_and(|id| id.contains("tainted-path"))
                    && r["kind"].as_str() == Some("fail")
            })
            .collect();

        let mut sinks = std::collections::BTreeSet::new();
        for result in &paths {
            let flows = result["codeFlows"].as_array().unwrap();
            assert_eq!(
                flows.len(),
                1,
                "a path result has several code flows: {text}"
            );
            let last = flows[0]["threadFlows"][0]["locations"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["location"]["message"]["text"]
                .as_str()
                .unwrap()
                .to_string();
            let sink = ["to_a", "to_b"]
                .into_iter()
                .find(|s| last.contains(s))
                .unwrap_or_else(|| panic!("last step names no sink: {last}"));
            let callee = result["properties"]["sinkFunctions"][0].as_str().unwrap();
            assert!(
                callee.contains(sink),
                "result names sink {callee} but its flow ends at {last}"
            );
            sinks.insert(sink);
        }
        assert_eq!(
            sinks.into_iter().collect::<Vec<_>>(),
            ["to_a", "to_b"],
            "expected one flow to each sink: {text}"
        );
    });
}

#[test]
fn test_android_phase4_explicit_activity_extra_flow() {
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        let manifest = r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.example">
            <application>
                <activity android:name=".AppActivity" android:exported="false" />
            </application>
        </manifest>"#;
        let app = r#"package com.example;

import android.app.Activity;
import android.os.Bundle;
import android.content.Intent;

public class Sender extends Activity {
    public void go(String tainted) {
        Intent i = new Intent(this, AppActivity.class);
        i.putExtra("k", tainted);
        startActivity(i);
    }
}

class AppActivity extends Activity {
    public void onCreate(Bundle b) {
        sink(getIntent().getStringExtra("k"));
    }
    static void sink(String s) {}
}
"#;
        run_android_icc_link_case("phase4_explicit_activity", manifest, app, 1);
    });
}

#[test]
fn test_android_phase4_implicit_activity_extra_flow() {
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        let manifest = r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.example">
            <application>
                <activity android:name=".AppActivity" android:exported="true">
                    <intent-filter>
                        <action android:name="com.example.SEND" />
                        <category android:name="android.intent.category.DEFAULT" />
                        <data android:mimeType="text/plain" />
                    </intent-filter>
                </activity>
            </application>
        </manifest>"#;
        let app = r#"package com.example;

import android.app.Activity;
import android.os.Bundle;
import android.content.Intent;

public class Sender extends Activity {
    public void go(String tainted) {
        Intent i = new Intent("com.example.SEND");
        i.setType("text/plain");
        i.putExtra("k", tainted);
        startActivity(i);
    }
}

class AppActivity extends Activity {
    public void onCreate(Bundle b) {
        sink(getIntent().getStringExtra("k"));
    }
    static void sink(String s) {}
}
"#;
        run_android_icc_link_case("phase4_implicit_activity", manifest, app, 1);
    });
}

#[test]
fn test_android_phase4_broadcast_receiver_extra_flow() {
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        let manifest = r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.example">
            <application>
                <receiver android:name=".MyReceiver" android:exported="true">
                    <intent-filter>
                        <action android:name="com.example.RECEIVE" />
                    </intent-filter>
                </receiver>
            </application>
        </manifest>"#;
        let app = r#"package com.example;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

public class Sender extends Context {
    public void go(String tainted) {
        Intent i = new Intent("com.example.RECEIVE");
        i.putExtra("k", tainted);
        sendBroadcast(i);
    }
}

class MyReceiver extends BroadcastReceiver {
    public void onReceive(Context c, Intent i) {
        sink(i.getStringExtra("k"));
    }
    static void sink(String s) {}
}
"#;
        run_android_icc_link_case("phase4_broadcast", manifest, app, 1);
    });
}

#[test]
fn test_android_phase4_started_service_extra_flow() {
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        let manifest = r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.example">
            <application>
                <service android:name=".MyService" android:exported="false" />
            </application>
        </manifest>"#;
        let app = r#"package com.example;

import android.app.Service;
import android.content.Context;
import android.content.Intent;

public class Sender extends Context {
    public void go(String tainted) {
        Intent i = new Intent(this, MyService.class);
        i.putExtra("k", tainted);
        startService(i);
    }
}

class MyService extends Service {
    public int onStartCommand(Intent i, int flags, int startId) {
        sink(i.getStringExtra("k"));
        return 0;
    }
    static void sink(String s) {}
}
"#;
        run_android_icc_link_case("phase4_started_service", manifest, app, 1);
    });
}

#[test]
fn test_android_phase4_explicit_activity_extra_tainted_path() {
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        let manifest = r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.example">
            <application>
                <activity android:name=".AppActivity" android:exported="false" />
            </application>
        </manifest>"#;
        let app = r#"package com.example;

import android.app.Activity;
import android.content.Intent;

public class Sender extends Activity {
    public void go(String tainted) {
        Intent i = new Intent(this, AppActivity.class);
        i.putExtra("k", tainted);
        startActivity(i);
    }
}

class AppActivity extends Activity {
    public void onNewIntent(Intent i) {
        sink(i.getStringExtra("k"));
    }
    static void sink(String s) {}
}
"#;
        run_android_icc_flow_case(
            "phase4_explicit_activity_flow",
            manifest,
            app,
            "Lcom/example/AppActivity;",
        );
    });
}

#[test]
fn test_android_phase4_explicit_activity_get_intent_extra_tainted_path() {
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        let manifest = r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.example">
            <application>
                <activity android:name=".AppActivity" android:exported="false" />
            </application>
        </manifest>"#;
        let app = r#"package com.example;

import android.app.Activity;
import android.os.Bundle;
import android.content.Intent;

public class Sender extends Activity {
    public void go(String tainted) {
        Intent i = new Intent(this, AppActivity.class);
        i.putExtra("k", tainted);
        startActivity(i);
    }
}

class AppActivity extends Activity {
    public void onCreate(Bundle b) {
        sink(getIntent().getStringExtra("k"));
    }
    static void sink(String s) {}
}
"#;
        run_android_icc_flow_case(
            "phase4_explicit_activity_get_intent_flow",
            manifest,
            app,
            "Lcom/example/AppActivity;",
        );
    });
}

#[test]
fn test_android_phase4_broadcast_receiver_extra_tainted_path() {
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        let manifest = r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.example">
            <application>
                <receiver android:name=".MyReceiver" android:exported="true">
                    <intent-filter>
                        <action android:name="com.example.RECEIVE" />
                    </intent-filter>
                </receiver>
            </application>
        </manifest>"#;
        let app = r#"package com.example;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

public class Sender extends Context {
    public void go(String tainted) {
        Intent i = new Intent("com.example.RECEIVE");
        i.putExtra("k", tainted);
        sendBroadcast(i);
    }
}

class MyReceiver extends BroadcastReceiver {
    public void onReceive(Context c, Intent i) {
        sink(i.getStringExtra("k"));
    }
    static void sink(String s) {}
}
"#;
        run_android_icc_flow_case(
            "phase4_broadcast_flow",
            manifest,
            app,
            "Lcom/example/MyReceiver;",
        );
    });
}

#[test]
fn test_android_phase4_started_service_extra_tainted_path() {
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        let manifest = r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.example">
            <application>
                <service android:name=".MyService" android:exported="false" />
            </application>
        </manifest>"#;
        let app = r#"package com.example;

import android.app.Service;
import android.content.Context;
import android.content.Intent;

public class Sender extends Context {
    public void go(String tainted) {
        Intent i = new Intent(this, MyService.class);
        i.putExtra("k", tainted);
        startService(i);
    }
}

class MyService extends Service {
    public int onStartCommand(Intent i, int flags, int startId) {
        sink(i.getStringExtra("k"));
        return 0;
    }
    static void sink(String s) {}
}
"#;
        run_android_icc_flow_case(
            "phase4_started_service_flow",
            manifest,
            app,
            "Lcom/example/MyService;",
        );
    });
}

/// A helper puts a secret into an intent's extras, and its caller, which never touches the
/// extras, sends the intent. The send's wildcard sink on the intent must see the taint at
/// `.<extras>`, which arrives from the helper.
#[test]
fn test_android_wildcard_sink_sees_extras_a_callee_wrote() {
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        let manifest = r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.example">
            <application />
        </manifest>"#;
        let app = r#"package com.example;

import android.content.Context;
import android.content.Intent;

public class Sender {
    static String secret() { return "s"; }
    static void writeIt(Intent i) { i.putExtra("k", secret()); }
    static void go(Context c) {
        Intent i = new Intent();
        writeIt(i);
        c.startActivity(i);
    }
}
"#;
        let model = r#"{
  "model_generators": [
    {
      "find": "methods",
      "where": [{"constraint": "signature_match", "name": "secret", "parent": "Lcom/example/Sender;"}],
      "model": {"sources": [{"kind": "Secret", "port": "Return"}]}
    },
    {
      "find": "methods",
      "where": [{"constraint": "signature_match", "name": "startActivity", "parent": "Landroid/content/Context;"}],
      "model": {"sinks": [{"kind": "Exfiltration", "port": "Argument(1)"}]}
    }
  ]
}"#;
        let name = "wildcard_sink_callee_extras";
        let (project, dir) =
            import_index_android_icc_case(name, manifest, app, Some(model.to_string()));
        let sarif = dir.path().join("out.sarif");
        crate::common::query(&project, &[dir.path().join("query.json")], &sarif, None).unwrap();
        let text = std::fs::read_to_string(&sarif).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        let paths = doc["runs"][0]["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| {
                r["ruleId"]
                    .as_str()
                    .is_some_and(|id| id.contains("tainted-path"))
                    && r["kind"].as_str() == Some("fail")
            })
            .count();
        assert_eq!(paths, 1, "SARIF was {text}");
    });
}

/// `putExtra` writes its value past the call's arguments, but its built-in summary also crosses
/// the call from receiver to return, so a sanitizer on its return cuts the builder chain
/// `send(new Intent().putExtra(..))` and not the call whose receiver is sent. `CTADL0014` names
/// the rule `writesPastArguments` and must not say it cuts nothing.
#[test]
fn test_android_sanitized_put_extra_chain_is_cut_and_not_called_inert() {
    const SOURCE: &str = r#"package android.content;
public class Intent {
    public native Intent putExtra(String k, String v);
}
class Main {
    static native String source();
    static native void send(Intent i);
    static void chained() { send(new Intent().putExtra("k", source())); }
    static void kept() { Intent i = new Intent(); i.putExtra("k", source()); send(i); }
}
"#;
    const MODEL: &str = r#"source(F::return) :- fun(F, name = "source", parent = "Landroid/content/Main;");
sink(F::arg(0)) :- fun(F, name = "send", parent = "Landroid/content/Main;");
query(source -> each sink);
sanitizer(F::return) :- fun(F, name = "putExtra", parent = "Landroid/content/Intent;");
"#;
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        let dir = tempdir().unwrap();
        let name = "test_sanitized_put_extra_chain";
        let dex = build_dex(dir.path(), "Intent", SOURCE);
        let import = ArtifactImport::try_create(name, ArtifactLanguage::Dex, &dex).unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        let project =
            AnalysisProject::try_create(&format!("{name}_project"), &[name], SubImports::All)
                .unwrap();
        cli::index(&project, &[], &[], false, cli::IndexOptions::default()).unwrap();
        let model = dir.path().join("m.ctadl");
        std::fs::write(&model, MODEL).unwrap();
        let sarif = dir.path().join("out.sarif");
        crate::common::query(&project, &[model], &sarif, None).unwrap();
        let text = std::fs::read_to_string(&sarif).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();

        let callers: std::collections::BTreeSet<&str> = doc["runs"][0]["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| {
                r["ruleId"]
                    .as_str()
                    .is_some_and(|id| id.contains("tainted-path"))
                    && r["kind"] == "fail"
            })
            .filter_map(|r| r["properties"]["sink"]["caller"].as_str())
            .collect();
        assert_eq!(
            callers.into_iter().collect::<Vec<_>>(),
            ["Landroid/content/Main;->kept()V"],
            "only kept()'s flow paths are left: {text}"
        );

        let named: Vec<&serde_json::Value> =
            doc["runs"][0]["invocations"][0]["toolConfigurationNotifications"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|n| n["descriptor"]["id"] == "CTADL0014.sanitizer-without-site")
                .collect();
        assert_eq!(named.len(), 1, "{text}");
        assert_eq!(named[0]["properties"]["reason"], "writesPastArguments");
        let message = named[0]["message"]["text"].as_str().unwrap();
        assert!(
            message.contains("may cut nothing") && !message.contains("it cuts nothing"),
            "{message}"
        );
    });
}

/// R8 names a bundle getter or putter after the class that declares it, `BaseBundle`, and javac
/// a `PersistableBundle`'s after `PersistableBundle`: the default models read and write such a
/// bundle as they do a `Bundle`. The extras come out of `getString` whichever class the call
/// names, and a value put under one key comes out under that key and no other.
#[test]
fn test_android_bundle_superclass_calls_are_modelled() {
    const MODEL: &str = r#"source(F::return) :- fun(F, name = "getExtras", parent = "Landroid/content/Intent;");
source(F::return) :- fun(F, name = "src", parent = "Lrepro/Main;");
sink(F::arg(0), kind = "sink") :- fun(F, name = "sink", parent = "Lrepro/Main;");
sink(F::arg(0), kind = "sinkObj") :- fun(F, name = "sinkObj", parent = "Lrepro/Main;");
query(each source -> each sink);
"#;
    run_store_test(|| {
        let dex = crate::common::fixture("dex", "basebundle/basebundle.dex");
        let project = crate::common::indexed_project(
            "test_bundle_superclass_calls",
            ArtifactLanguage::Dex,
            &dex,
            &[],
        );
        let dir = tempdir().unwrap();
        let model = dir.path().join("m.ctadl");
        std::fs::write(&model, MODEL).unwrap();
        let sarif = dir.path().join("out.sarif");
        crate::common::query(&project, &[model], &sarif, None).unwrap();
        let text = std::fs::read_to_string(&sarif).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        let flows: std::collections::BTreeSet<(&str, &str)> = doc["runs"][0]["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| {
                r["ruleId"]
                    .as_str()
                    .is_some_and(|id| id.contains("tainted-path"))
                    && r["kind"] == "fail"
            })
            .map(|r| {
                let caller = r["properties"]["sink"]["caller"].as_str().unwrap();
                let caller = caller.strip_prefix("Lrepro/Main;->").unwrap();
                (caller, r["properties"]["sinkLabels"][0].as_str().unwrap())
            })
            .collect();
        assert_eq!(
            flows.into_iter().collect::<Vec<_>>(),
            [
                ("keyedBaseBundle()V", "sink"),
                ("keyedPersistableBundle()V", "sink"),
                ("receiverOnly()V", "sinkObj"),
                ("viaBaseBundle()V", "sink"),
                ("viaBundle()V", "sink"),
            ],
            "{text}"
        );
    });
}

fn android_tools_available() -> bool {
    which::which("javac").is_ok() && which::which("dx").is_ok()
}

/// Compiles `source`, a Java file declaring the top-level class `class`, into `dir/<class>.dex`.
fn build_dex(dir: &std::path::Path, class: &str, source: &str) -> PathBuf {
    let src = dir.join(format!("{class}-src"));
    let classes = dir.join(format!("{class}-classes"));
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&classes).unwrap();
    let java = src.join(format!("{class}.java"));
    std::fs::write(&java, source).unwrap();
    let status = Command::new("javac")
        .args(["--release", "8", "-encoding", "UTF-8", "-d"])
        .arg(&classes)
        .arg(&java)
        .status()
        .unwrap();
    assert!(status.success(), "javac failed");
    let dex = dir.join(format!("{class}.dex"));
    let status = Command::new("dx")
        .current_dir(&classes)
        .arg("--dex")
        .arg("--min-sdk-version=24")
        .arg(format!("--output={}", dex.display()))
        .args(collect_class_files_for_dx(&classes))
        .status()
        .unwrap();
    assert!(status.success(), "dx failed");
    dex
}

/// The shape R8 gives a class merging several lambdas: a final int class id set by the
/// constructor, and a switch on it.
const MERGED_CLASS_SOURCE: &str = r#"public final class Merged {
    final int id;
    Merged(int id) { this.id = id; }
    public String apply(String s) {
        switch (id) {
            case 0: return s;
            case 1: return s.trim();
            default: return "other";
        }
    }
    public static String main(String s) {
        return new Merged(0).apply(s) + new Merged(1).apply(s) + new Merged(2).apply(s);
    }
}"#;

/// Importing Dex with R8-merged classes writes the split's counts to the import's
/// `notifications.sarif`; importing Dex without them again removes the file.
#[test]
fn test_cli_import_dex_merged_classes_notifications() {
    use ctadl_import::notifications::{self, MERGED_CLASSES_SPLIT, Notifications};
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        let dir = tempdir().unwrap();
        let name = "test_import_dex_merged_notifications";

        let dex = build_dex(dir.path(), "Merged", MERGED_CLASS_SOURCE);
        let import = ArtifactImport::try_create(name, ArtifactLanguage::Dex, &dex).unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        let notes = Notifications::load(import.import_path()).unwrap();
        let split: Vec<_> = notes.of(&MERGED_CLASSES_SPLIT).collect();
        assert_eq!(split.len(), 1, "{notes:?}");
        for (key, value) in [
            ("split", 1),
            ("notClosed", 0),
            ("overCap", 0),
            ("unresolvedAllocations", 0),
            ("allocations", 3),
        ] {
            assert_eq!(
                notifications::property_u64(split[0], key),
                Some(value),
                "{key}"
            );
        }
        assert!(notifications::property_u64(split[0], "cloneStatements").unwrap() > 0);
        assert!(notifications::property_u64(split[0], "statements").unwrap() > 0);

        let dex = build_dex(dir.path(), "Plain", "public class Plain { void f() {} }");
        let import = ArtifactImport::try_create(name, ArtifactLanguage::Dex, &dex).unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        assert!(
            !import
                .import_path()
                .join(notifications::NOTIFICATIONS_FILE)
                .exists()
        );
    });
}

/// A dependency-injection lookup by int key: `Di.get(id)` builds one of `n` classes by a switch
/// on `id`, and site `j` casts what `get(j)` returns to their shared interface and calls it.
fn keyed_lookup_source(n: usize) -> String {
    let mut s = String::from("public class Di {\n    interface Svc { int run(); }\n");
    for i in 0..n {
        s += &format!(
            "    static class S{i} implements Svc {{ public int run() {{ return {i}; }} }}\n"
        );
    }
    s += "    static Object get(int id) {\n        switch (id) {\n";
    for i in 0..n {
        s += &format!("            case {i}: return new S{i}();\n");
    }
    s += "            default: return null;\n        }\n    }\n";
    for j in 0..n {
        s += &format!("    static int use{j}() {{ Svc s = (Svc) get({j}); return s.run(); }}\n");
    }
    s + "}\n"
}

/// Each constant-key lookup site resolves its call on the result to the one class its key
/// builds, not to every class the lookup can build.
#[test]
fn test_cli_dex_keyed_lookup_resolves_to_its_own_class() {
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        const N: usize = 8;
        let dir = tempdir().unwrap();
        let name = "test_dex_keyed_lookup";
        let dex = build_dex(dir.path(), "Di", &keyed_lookup_source(N));
        let import = ArtifactImport::try_create(name, ArtifactLanguage::Dex, &dex).unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        let project =
            AnalysisProject::try_create(&format!("{name}_project"), &[name], SubImports::All)
                .unwrap();
        cli::index(&project, &[], &[], false, cli::IndexOptions::default()).unwrap();
        let index_path = project.index_path().unwrap();
        let ids = ctadl_ascent::facts::IdMap::try_load(&index_path).unwrap();
        let name = |f| {
            ids.get_function(f)
                .expect("an interned function")
                .0
                .to_string()
        };
        let calls = final_call_graph(&index_path);
        for j in 0..N {
            let caller = format!("LDi;->use{j}()I");
            let mut runs: Vec<String> = calls
                .iter()
                .filter(|(c, _, _)| name(*c) == caller)
                .map(|(_, _, callee)| name(*callee))
                .filter(|callee| callee.ends_with("->run()I"))
                .collect();
            runs.sort_unstable();
            runs.dedup();
            assert_eq!(runs, [format!("LDi$S{j};->run()I")], "{caller}");
        }
    });
}

/// `ctadl check --against` takes a field a class declares as known though only native code uses
/// it, under Dex and the JVM, and still warns about a misspelled one, with the declared name
/// as its fix, and about one no class declares.
#[test]
fn test_cli_check_against_knows_declared_fields() {
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        let dir = tempdir().unwrap();
        let dex = build_dex(
            dir.path(),
            "Inst",
            "public final class Inst {
                private long mNativePtr;
                private native void update(String data);
                private native String finish();
            }",
        );
        let class = std::fs::read(dir.path().join("Inst-classes/Inst.class")).unwrap();
        let jar = write_apk(dir.path(), "Inst.jar", &[("Inst.class", &class)]);
        let flowy = dir.path().join("n.tnt");
        std::fs::write(
            &flowy,
            "def Java_Inst_finish(shared this): 1 {\n\
             s:\n  r = value(this.\"<LInst;->mNativePtr:J>\".st);\n  return r;\n}\n\n\
             def Java_Inst_update(shared this, shared a0) {\n\
             s:\n  this.\"<LInst;->mNativePtrr:J>\".st = value(a0);\n\
             \x20 this.\"<LNope;->q:I>\".st = value(a0);\n  return;\n}\n",
        )
        .unwrap();
        for (name, language, artifact) in [
            ("test_check_against_dex", ArtifactLanguage::Dex, &dex),
            ("test_check_against_jar", ArtifactLanguage::Jar, &jar),
        ] {
            let import = ArtifactImport::try_create(name, language, artifact).unwrap();
            cli::import(&import, cli::ImportOptions::default()).unwrap();
            let out = Command::new(env!("CARGO_BIN_EXE_ctadl"))
                .arg("--store")
                .arg(crate::common::store_dir())
                .args(["check", "--json", "--against", name])
                .arg(&flowy)
                .output()
                .unwrap();
            let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
                panic!("{name}: {e}: {}", String::from_utf8_lossy(&out.stderr))
            });
            let unknown: Vec<(u64, &str)> = doc["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|d| d["id"] == "unknown-field")
                .map(|d| (d["line"].as_u64().unwrap(), d["fix"].as_str().unwrap()))
                .collect();
            assert_eq!(unknown.len(), 2, "{name}: {doc:#}");
            assert_eq!(unknown[0].0, 9, "{name}");
            assert_eq!(
                unknown[0].1, "did you mean .\"<LInst;->mNativePtr:J>\"?",
                "{name}"
            );
            assert_eq!(unknown[1].0, 10, "{name}");
            assert!(
                unknown[1]
                    .1
                    .starts_with("spell the field `<Lcls;->name:type>`"),
                "{name}: {}",
                unknown[1].1
            );
        }
    });
}

/// A Dex instance field is `<Lcls;->name:type>`, so a sink on `arg(0).data` names a field no
/// access path in the index has: `CTADL0015` says so and spells the field, and the query finds
/// no flow path. The sink spelled that way finds it, with no `CTADL0015`.
#[test]
fn test_cli_dex_port_field_not_in_index() {
    run_store_test(|| {
        if !android_tools_available() {
            return;
        }
        let dir = tempdir().unwrap();
        let name = "test_dex_port_field";
        let dex = build_dex(
            dir.path(),
            "Fld",
            "public class Fld {
                public String data;
                static native String src();
                static native void sink(Fld f);
                static void flow() { Fld b = new Fld(); b.data = src(); sink(b); }
            }",
        );
        let import = ArtifactImport::try_create(name, ArtifactLanguage::Dex, &dex).unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        let project =
            AnalysisProject::try_create(&format!("{name}_project"), &[name], SubImports::All)
                .unwrap();
        cli::index(&project, &[], &[], true, cli::IndexOptions::default()).unwrap();
        let field = "<LFld;->data:Ljava/lang/String;>";
        for (port, warns) in [
            (".data".to_string(), true),
            (format!(".\"{field}\""), false),
        ] {
            let models = dir.path().join("models.ctadl");
            std::fs::write(
                &models,
                format!(
                    "source(F::return) :- fun(F, name = \"src\", parent = \"LFld;\");\n\
                     sink(F::arg(0){port}) :- fun(F, name = \"sink\", parent = \"LFld;\");\n"
                ),
            )
            .unwrap();
            let sarif = dir.path().join("out.sarif");
            let (_, doc) =
                crate::common::query_form(&project, &[models], "each source -> each sink", &sarif);
            let warned: Vec<&serde_json::Value> =
                doc["runs"][0]["invocations"][0]["toolConfigurationNotifications"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|n| n["descriptor"]["id"] == "CTADL0015.port-field-not-in-index")
                    .collect();
            let flows = doc["runs"][0]["results"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["ruleId"] == "C0001.tainted-path" && r["kind"] == "fail")
                .count();
            if warns {
                assert_eq!(warned.len(), 1, "{port}: {warned:#?}");
                let properties = &warned[0]["properties"];
                assert_eq!(properties["field"], "data", "{port}");
                assert_eq!(properties["head"], "sink", "{port}");
                assert_eq!(
                    properties["suggestions"],
                    serde_json::json!([field]),
                    "{port}"
                );
                assert_eq!(flows, 0, "{port}");
            } else {
                assert!(warned.is_empty(), "{port}: {warned:#?}");
                assert_eq!(flows, 1, "{port}");
            }
        }
    });
}

/// The final call graph as `query` sees it: codegen's `call` table plus the calls the index
/// derived (`resolved_call`), which is where ICC pairs are persisted.
fn final_call_graph(
    index_path: &std::path::Path,
) -> Vec<ctadl_ascent::facts::schema::call::Record> {
    use ctadl_ascent::facts::schema;
    let mut calls = schema::call::try_load(index_path).unwrap();
    calls.extend(schema::resolved_call::try_load(index_path).unwrap());
    calls
}

fn run_android_icc_link_case(name: &str, manifest: &str, app_source: &str, expected_pairs: usize) {
    use ctadl_ascent::facts::schema;

    let (project, _dir) = import_index_android_icc_case(name, manifest, app_source, None);
    let index_path = project.index_path().unwrap();
    let pairs = schema::intent_pair::try_load(&index_path).unwrap();
    assert_eq!(
        pairs.len(),
        expected_pairs,
        "unexpected ICC pairs for {name}"
    );
    let calls = final_call_graph(&index_path);
    assert!(
        calls.iter().any(|(caller, insn, callee)| pairs.iter().any(
            |(pair_caller, pair_insn, pair_callee, _)| caller == pair_caller
                && insn == pair_insn
                && callee == pair_callee
        )),
        "expected derived ICC pair to be persisted in final call graph for {name}"
    );
}

fn run_android_icc_flow_case(name: &str, manifest: &str, app_source: &str, sink_parent: &str) {
    use ctadl_ascent::facts::schema;

    let (project, dir) = import_index_android_icc_case(
        name,
        manifest,
        app_source,
        Some(android_icc_model(sink_parent)),
    );
    let model = dir.path().join("query.json");
    let index_path = project.index_path().unwrap();
    let pairs = schema::intent_pair::try_load(&index_path).unwrap();
    assert!(
        !pairs.is_empty(),
        "expected at least one ICC pair for {name}"
    );
    let calls = final_call_graph(&index_path);
    assert!(
        calls.iter().any(|(caller, insn, callee)| pairs.iter().any(
            |(pair_caller, pair_insn, pair_callee, _)| caller == pair_caller
                && insn == pair_insn
                && callee == pair_callee
        )),
        "expected derived ICC pair to be persisted in final call graph for {name}"
    );
    let assign_like = schema::assign::try_load(&index_path).unwrap();
    let paths = schema::paths::try_load(&index_path).unwrap();
    assert!(
        paths.iter().any(|(p,)| p.to_dot_string() == ".<extras>"),
        "missing extras path for {name}; paths={paths:?}"
    );
    assert!(
        paths
            .iter()
            .any(|(p,)| p.to_dot_string() == ".<intent>.<extras>"),
        "missing composed activity intent extras path for {name}; paths={paths:?}"
    );
    assert!(
        assign_like.iter().any(
            |(_, _, dst, _, src)| dst.to_dot_string().contains("<extras>")
                || src.to_dot_string().contains("<extras>")
        ),
        "missing extras assign_like rows for {name}; assign_like={assign_like:?}"
    );

    let sarif = dir.path().join("out.sarif");
    crate::common::query(&project, &[model], &sarif, None).unwrap();

    let text = std::fs::read_to_string(&sarif).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    let findings = doc["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|result| {
            result["ruleId"]
                .as_str()
                .is_some_and(|id| id.contains("tainted-path"))
                && result["kind"].as_str() == Some("fail")
        })
        .count();
    if findings == 0 {
        panic!(
            "expected an ICC tainted-path finding for {name}; pairs={pairs:?}; SARIF was {text}"
        );
    }
}

fn import_index_android_icc_case(
    name: &str,
    manifest: &str,
    app_source: &str,
    model_text: Option<String>,
) -> (AnalysisProject, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let apk = build_android_icc_apk(dir.path(), name, manifest, app_source);
    let import = ArtifactImport::try_create(name, ArtifactLanguage::Apk, &apk).unwrap();
    cli::import(
        &import,
        cli::ImportOptions {
            native_libs: false,
            ..Default::default()
        },
    )
    .unwrap();
    let project =
        AnalysisProject::try_create(&format!("{name}_project"), &[name], SubImports::All).unwrap();
    let models = if let Some(model_text) = model_text {
        let model = dir.path().join("query.json");
        std::fs::write(&model, model_text).unwrap();
        vec![model]
    } else {
        Vec::new()
    };
    cli::index(&project, &[], &models, false, cli::IndexOptions::default()).unwrap();
    (project, dir)
}

fn android_icc_model(sink_parent: &str) -> String {
    format!(
        r#"{{
  "model_generators": [
    {{
      "find": "callsites",
      "where": [{{"constraint": "signature_match", "name": "putExtra", "parent": "Landroid/content/Intent;"}}],
      "model": {{"sources": [{{"kind": "UserInput", "port": "Argument(2)"}}]}}
    }},
    {{
      "find": "methods",
      "where": [{{"constraint": "signature_match", "name": "sink", "parent": "{sink_parent}"}}],
      "model": {{"sinks": [{{"kind": "TaintedData", "port": "Argument(0)"}}]}}
    }}
  ]
}}"#
    )
}

fn build_android_icc_apk(
    dir: &std::path::Path,
    name: &str,
    manifest: &str,
    app_source: &str,
) -> PathBuf {
    let src = dir.join("src");
    let classes = dir.join("classes");
    std::fs::create_dir_all(src.join("android/app")).unwrap();
    std::fs::create_dir_all(src.join("android/content")).unwrap();
    std::fs::create_dir_all(src.join("android/os")).unwrap();
    std::fs::create_dir_all(src.join("com/example")).unwrap();

    std::fs::write(src.join("android/content/Context.java"), ANDROID_CONTEXT).unwrap();
    std::fs::write(src.join("android/content/Intent.java"), ANDROID_INTENT).unwrap();
    std::fs::write(
        src.join("android/content/BroadcastReceiver.java"),
        ANDROID_RECEIVER,
    )
    .unwrap();
    std::fs::write(
        src.join("android/content/ComponentName.java"),
        ANDROID_COMPONENT_NAME,
    )
    .unwrap();
    std::fs::write(
        src.join("android/content/ServiceConnection.java"),
        ANDROID_SERVICE_CONNECTION,
    )
    .unwrap();
    std::fs::write(src.join("android/app/Activity.java"), ANDROID_ACTIVITY).unwrap();
    std::fs::write(src.join("android/app/Service.java"), ANDROID_SERVICE).unwrap();
    std::fs::write(src.join("android/os/Bundle.java"), ANDROID_BUNDLE).unwrap();
    std::fs::write(src.join("android/os/IBinder.java"), ANDROID_IBINDER).unwrap();
    std::fs::write(src.join("com/example/Sender.java"), app_source).unwrap();

    std::fs::create_dir_all(&classes).unwrap();
    let mut sources = Vec::new();
    collect_java_sources(&src, &mut sources);
    let mut javac = Command::new("javac");
    javac
        .args(["--release", "8", "-encoding", "UTF-8", "-d"])
        .arg(&classes)
        .args(&sources);
    assert!(javac.status().unwrap().success(), "javac failed");

    let dex = dir.join("classes.dex");
    let class_files = collect_class_files_for_dx(&classes);
    let mut dx = Command::new("dx");
    dx.current_dir(&classes)
        .arg("--dex")
        .arg("--min-sdk-version=24")
        .arg(format!("--output={}", dex.display()))
        .args(class_files);
    assert!(dx.status().unwrap().success(), "dx failed");

    let apk = dir.join(format!("{name}.apk"));
    let file = std::fs::File::create(&apk).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    use std::io::Write as _;
    zip.start_file("AndroidManifest.xml", options).unwrap();
    zip.write_all(manifest.as_bytes()).unwrap();
    zip.start_file("classes.dex", options).unwrap();
    zip.write_all(&std::fs::read(dex).unwrap()).unwrap();
    zip.finish().unwrap();
    apk
}

fn collect_java_sources(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_java_sources(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("java") {
            out.push(path);
        }
    }
}

fn collect_class_files_for_dx(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect_class_files_relative(dir, dir, &mut out);
    out
}

fn collect_class_files_relative(
    root: &std::path::Path,
    dir: &std::path::Path,
    out: &mut Vec<PathBuf>,
) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_class_files_relative(root, &path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("class") {
            out.push(path.strip_prefix(root).unwrap().to_path_buf());
        }
    }
}

const ANDROID_CONTEXT: &str = r#"package android.content;
public class Context {
  public void startActivity(Intent i) {}
  public void sendBroadcast(Intent i) {}
  public ComponentName startService(Intent i) { return null; }
  public boolean bindService(Intent i, ServiceConnection c, int flags) { return true; }
}"#;

const ANDROID_INTENT: &str = r#"package android.content;
public class Intent {
  public Intent() {}
  public Intent(String action) {}
  public Intent(Context c, Class cls) {}
  public Intent setAction(String s) { return this; }
  public Intent setType(String s) { return this; }
  public Intent setDataAndType(Object d, String s) { return this; }
  public Intent putExtra(String k, String v) { return this; }
  public String getStringExtra(String k) { return null; }
}"#;

const ANDROID_ACTIVITY: &str = r#"package android.app;
public class Activity extends android.content.Context {
  public android.content.Intent getIntent() { return null; }
  public void setIntent(android.content.Intent i) {}
}"#;

const ANDROID_RECEIVER: &str = r#"package android.content;
public class BroadcastReceiver {
  public void onReceive(Context c, Intent i) {}
}"#;

const ANDROID_SERVICE: &str = r#"package android.app;
public class Service extends android.content.Context {
}"#;

const ANDROID_BUNDLE: &str = "package android.os; public class Bundle {}";
const ANDROID_IBINDER: &str = "package android.os; public interface IBinder {}";
const ANDROID_COMPONENT_NAME: &str = "package android.content; public class ComponentName { public ComponentName(Context c, String s) {} public ComponentName(String p, String c) {} }";
const ANDROID_SERVICE_CONNECTION: &str =
    "package android.content; public interface ServiceConnection {}";

/// Precision at call sites and through operands (`callsmear.c`): every `sink_hit*` is a
/// real flow and must be reported; every `sink_clean*` reads a value that merely shares a
/// call site, an expression or a struct with a tainted one and must stay silent.
#[test]
fn test_cli_query_c_no_callsite_smear() {
    use ctadl_ascent::cli;
    use ctadl_ascent::codegen::CallResolutionStrategy;

    run_store_test(|| {
        let import = ArtifactImport::try_create(
            "test_callsmear_c",
            ArtifactLanguage::C,
            &c_fixture("callsmear.c"),
        )
        .unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();

        let project = AnalysisProject::try_create(
            "test_callsmear_c_proj",
            &["test_callsmear_c"],
            SubImports::All,
        )
        .unwrap();
        let mut models = vec![c_fixture("callsmear.json")];
        cli::index(
            &project,
            &[],
            &models,
            false,
            cli::IndexOptions {
                strategy: CallResolutionStrategy::default(),
                ..Default::default()
            },
        )
        .unwrap();

        let out_dir = tempdir().unwrap();
        let sarif = out_dir.path().join("out.sarif");
        models.push(crate::common::query_file(
            out_dir.path(),
            "source -> each sink",
        ));
        crate::common::query(&project, &models, &sarif, None).unwrap();

        let text = std::fs::read_to_string(&sarif).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        let reached: std::collections::BTreeSet<&str> = doc["runs"][0]["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| {
                r["ruleId"]
                    .as_str()
                    .is_some_and(|id| id.contains("tainted-path"))
                    && r["kind"].as_str() == Some("fail")
            })
            .flat_map(|r| r["properties"]["sinkFunctions"].as_array().unwrap())
            .filter_map(|f| f.as_str())
            .collect();

        let expected: std::collections::BTreeSet<&str> = [
            "sink_hit_buf",
            "sink_hit_mul",
            "sink_hit_prod",
            "sink_hit_ret",
        ]
        .into_iter()
        .collect();
        assert_eq!(reached, expected, "sinks reached: {text}");
    });
}

/// Imports, indexes (`<stem>.json` + `index_models`) and queries `<stem>.c`; returns the sinks reached.
fn c_sinks_reached(stem: &str, index_models: &[PathBuf]) -> std::collections::BTreeSet<String> {
    use ctadl_ascent::codegen::CallResolutionStrategy;

    let import_name = format!("test_{stem}_c");
    let import = ArtifactImport::try_create(
        &import_name,
        ArtifactLanguage::C,
        &c_fixture(&format!("{stem}.c")),
    )
    .unwrap();
    cli::import(&import, cli::ImportOptions::default()).unwrap();
    let project = AnalysisProject::try_create(
        &format!("{import_name}_proj"),
        &[&import_name],
        SubImports::All,
    )
    .unwrap();
    let mut models = vec![c_fixture(&format!("{stem}.json"))];
    let all_index_models: Vec<PathBuf> = models.iter().chain(index_models).cloned().collect();
    cli::index(
        &project,
        &[],
        &all_index_models,
        false,
        cli::IndexOptions {
            strategy: CallResolutionStrategy::default(),
            ..Default::default()
        },
    )
    .unwrap();

    let out_dir = tempdir().unwrap();
    let sarif = out_dir.path().join("out.sarif");
    models.push(crate::common::query_file(
        out_dir.path(),
        "source -> each sink",
    ));
    crate::common::query(&project, &models, &sarif, None).unwrap();
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&sarif).unwrap()).unwrap();
    doc["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| {
            r["ruleId"]
                .as_str()
                .is_some_and(|id| id.contains("tainted-path"))
                && r["kind"].as_str() == Some("fail")
        })
        .flat_map(|r| r["properties"]["sinkFunctions"].as_array().unwrap())
        .filter_map(|f| f.as_str().map(str::to_string))
        .collect()
}

/// `pointers.c`: exactly the `sink_hit_*` calls are reached.
#[test]
fn test_cli_query_c_pointer_model() {
    run_store_test(|| {
        assert_eq!(
            c_sinks_reached("pointers", &[]),
            [
                "sink_hit_copy",
                "sink_hit_index_star",
                "sink_hit_loop",
                "sink_hit_moved",
                "sink_hit_offset",
                "sink_hit_out",
                "sink_hit_rest",
                "sink_hit_star_index",
            ]
            .map(String::from)
            .into()
        );
    });
}

/// Writes an APK built from `(entry name, contents)` pairs into `dir`, and returns its
/// path. Enough of an APK for the import path: a ZIP whose entry names are what the Dex
/// and native-library passes look for.
fn write_apk(dir: &std::path::Path, name: &str, entries: &[(&str, &[u8])]) -> PathBuf {
    use std::io::Write;
    let path = dir.join(name);
    let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (entry, contents) in entries {
        writer.start_file(*entry, options).unwrap();
        writer.write_all(contents).unwrap();
    }
    writer.finish().unwrap();
    path
}

/// A split APK out of an app bundle -- `config.arm64_v8a.apk` inside an XAPK -- carries
/// native libraries and no `classes*.dex` at all. It imports: the Java half is simply
/// empty, and the libraries are what the import is for.
///
/// `native_libs: false` keeps this test off Ghidra, which the native half needs and
/// which no unit-test worker is guaranteed to have. What is under test here is that a
/// Dex-less APK is accepted at all.
#[test]
fn test_cli_import_native_only_split_apk() {
    run_store_test(|| {
        let dir = tempdir().unwrap();
        let apk = write_apk(
            dir.path(),
            "config.arm64_v8a.apk",
            &[
                ("AndroidManifest.xml", b"\x03\x00\x08\x00"),
                ("lib/arm64-v8a/libfoo.so", b"\x7fELFstub"),
            ],
        );

        let name = "test_import_native_only";
        let import = ArtifactImport::try_create(name, ArtifactLanguage::Apk, &apk).unwrap();
        cli::import(
            &import,
            cli::ImportOptions {
                native_libs: false,
                ..Default::default()
            },
        )
        .unwrap();

        // The parent import is real and its (empty) Java program round-trips.
        let data = std::fs::read(import.program_path()).unwrap();
        assert!(ctadl_ir::encode::decode_program(&data).is_ok());
        assert!(ArtifactImport::load_by_name(name).is_ok());
    });
}

/// The other splits of the same bundle hold only resources -- no Dex, no `lib/<abi>/`.
/// Importing one can only produce an empty program that indexes to nothing, so it is
/// rejected with a message that says where the code actually is.
#[test]
fn test_cli_import_resource_only_split_apk_is_rejected() {
    run_store_test(|| {
        let dir = tempdir().unwrap();
        let apk = write_apk(
            dir.path(),
            "config.en.apk",
            &[
                ("AndroidManifest.xml", b"\x03\x00\x08\x00"),
                ("res/values/strings.xml", b"<resources/>"),
            ],
        );

        let import =
            ArtifactImport::try_create("test_import_res_only", ArtifactLanguage::Apk, &apk)
                .unwrap();
        let err = cli::import(&import, cli::ImportOptions::default()).unwrap_err();
        assert!(
            matches!(
                err,
                ctadl_ascent::error::Error::Import(ctadl_import::Error::NothingToImport { .. })
            ),
            "expected NothingToImport, got {err:?}"
        );
        // The message has to name both halves it looked for; that is what tells the user
        // this APK is a split rather than a broken one.
        let message = err.to_string();
        assert!(message.contains("classes*.dex"), "{message}");
        assert!(message.contains("lib/<abi>/"), "{message}");
    });
}

/// Naming an import in a project also co-indexes whatever was imported out of it --
/// this is what makes `ctadl import app.apk && ctadl index p app` see the APK's native
/// libraries without the user naming them.
#[test]
fn test_project_expands_sub_imports() {
    run_store_test(|| {
        let dir = tempdir().unwrap();
        let artifact = dir.path().join("libfoo.so");
        std::fs::write(&artifact, b"\x7fELF").unwrap();

        for name in ["expand_child_a", "expand_child_b"] {
            ArtifactImport::try_create(name, ArtifactLanguage::Pcode, &artifact).unwrap();
        }
        let mut parent =
            ArtifactImport::try_create("expand_parent", ArtifactLanguage::Apk, &artifact).unwrap();
        parent.sub_imports = vec!["expand_child_a".into(), "expand_child_b".into()];
        parent.save().unwrap();

        let project =
            AnalysisProject::try_create("expand_proj", &["expand_parent"], SubImports::All)
                .unwrap();
        // Parent first, then its sub-imports in order.
        assert_eq!(
            project.imports,
            ["expand_parent", "expand_child_a", "expand_child_b"]
        );

        // Naming a sub-import explicitly alongside its parent does not index it twice.
        let project = AnalysisProject::try_create(
            "expand_proj_dedup",
            &["expand_parent", "expand_child_b"],
            SubImports::All,
        )
        .unwrap();
        assert_eq!(
            project.imports,
            ["expand_parent", "expand_child_a", "expand_child_b"]
        );
    });
}

/// A project may name an import that does not exist yet; `index` has its own preflight
/// gates that report that properly, so expansion must not turn it into an error here.
#[test]
fn test_project_expansion_tolerates_a_missing_import() {
    run_store_test(|| {
        let project =
            AnalysisProject::try_create("expand_missing", &["no_such_import"], SubImports::All)
                .unwrap();
        assert_eq!(project.imports, ["no_such_import"]);
    });
}

#[test]
fn test_hash_artifact_file_and_dir() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // A single file hashes deterministically and is sensitive to content.
    let file = root.join("a.bin");
    std::fs::write(&file, b"hello").unwrap();
    let h1 = hash_artifact(&file).unwrap();
    assert_eq!(h1, hash_artifact(&file).unwrap());
    std::fs::write(&file, b"hello!").unwrap();
    assert_ne!(h1, hash_artifact(&file).unwrap());

    // A directory hashes over its files deterministically, independent of
    // creation order, and changes when a file changes.
    let sub = root.join("tree");
    std::fs::create_dir_all(sub.join("nested")).unwrap();
    std::fs::write(sub.join("nested").join("y.txt"), b"world").unwrap();
    std::fs::write(sub.join("x.txt"), b"foo").unwrap();
    let d1 = hash_artifact(&sub).unwrap();
    assert_eq!(d1, hash_artifact(&sub).unwrap());
    std::fs::write(sub.join("x.txt"), b"bar").unwrap();
    assert_ne!(d1, hash_artifact(&sub).unwrap());
}

// ---------------------------------------------------------------------------
// The index format-version gate.
//
// `index` and `query` are separate processes and every access path crosses the
// parquet boundary between them. The decoders are infallible-by-construction for
// anything this build wrote and panic on anything else, so this gate is what turns
// a stale `index/` into an actionable "re-run `ctadl index`" instead of a panic.
// ---------------------------------------------------------------------------

#[test]
fn index_version_gate_accepts_what_this_build_wrote() {
    run_store_test(|| {
        let project =
            AnalysisProject::try_create("gate_ok", &["nonexistent_import"], SubImports::All)
                .unwrap();
        project.write_index_config(None, None).unwrap();
        assert!(
            project.check_index_config().is_ok(),
            "an index this build just stamped must be readable"
        );
    });
}

#[test]
fn index_version_gate_rejects_an_index_from_before_the_gate() {
    run_store_test(|| {
        let project =
            AnalysisProject::try_create("gate_missing", &["nonexistent_import"], SubImports::All)
                .unwrap();
        // An `index/` with no config is one written before the gate existed -- exactly the
        // stale-encoding case, since those builds wrote unescaped `.[]` / `.[_elem_]`.
        std::fs::create_dir_all(project.index_path().unwrap()).unwrap();
        match project.check_index_config() {
            Err(ctadl_import::Error::IncompatibleIndex {
                project: p,
                expected,
                ..
            }) => {
                assert_eq!(p, "gate_missing");
                assert_eq!(expected, INDEX_FORMAT_VERSION);
            }
            other => panic!("expected IncompatibleIndex, got: {other:?}"),
        }
    });
}

/// An index in a format this build cannot read is refused, not misread: one from before
/// globals were variables (format 7), with formal-only root columns in `summary.parquet` and no
/// `globals.parquet`, one the legacy engine wrote (format 8), whose tables are that engine's
/// results and whose engine record states options this build no longer has, and one from before
/// the conditional tables (format 9), which has none of them.
#[test]
fn index_version_gate_rejects_an_index_from_an_older_format() {
    run_store_test(|| {
        for (name, version) in [
            ("gate_globals", "7"),
            ("gate_legacy", "8"),
            ("gate_simple", "9"),
        ] {
            let project =
                AnalysisProject::try_create(name, &["nonexistent_import"], SubImports::All)
                    .unwrap();
            let path = project.index_path().unwrap().join(INDEX_CONFIG_FILE);
            std::fs::write(&path, format!(r#"{{"version":"{version}"}}"#)).unwrap();
            match project.check_index_config() {
                Err(ctadl_import::Error::IncompatibleIndex {
                    found, expected, ..
                }) => {
                    assert_eq!((found.as_str(), expected.as_str()), (version, "10"));
                }
                other => panic!("format {version}: expected IncompatibleIndex, got: {other:?}"),
            }
        }
    });
}

#[test]
fn index_version_gate_rejects_a_different_version() {
    run_store_test(|| {
        let project =
            AnalysisProject::try_create("gate_stale", &["nonexistent_import"], SubImports::All)
                .unwrap();
        let path = project.index_path().unwrap().join(INDEX_CONFIG_FILE);
        std::fs::write(&path, r#"{"version":"1"}"#).unwrap();
        match project.check_index_config() {
            Err(ctadl_import::Error::IncompatibleIndex { found, .. }) => {
                assert_eq!(found, "1");
            }
            other => panic!("expected IncompatibleIndex, got: {other:?}"),
        }
        // The message must name the fix -- it is the whole point of the variant.
        let msg = project.check_index_config().unwrap_err().to_string();
        assert!(
            msg.contains("ctadl index gate_stale"),
            "message must name the command to run: {msg}"
        );
    });
}

/// `--index-timeout` and `CTADL_INDEX_TIMEOUT_SECS` both set the time limit, the flag wins when
/// both are given, and `--index-memory-limit` sets the memory limit. The index record states
/// both limits, whether the fixpoint was reached and which limit stopped it. A run that stops
/// says so in its notifications, by the limit that stopped it, with the largest share of
/// `points` one function held, and names no heavy function: none of this program's reaches a
/// million rows. A memory limit the run never reaches leaves the tables as they are without it.
/// Run as child processes, so the variable is set on each child and never on this shared
/// process.
#[test]
fn index_limits_flags_and_variable() {
    use ctadl_import::notifications::{HEAVY_FUNCTION, INDEX_STOPPED, Notifications};
    let project = crate::common::indexed_project(
        "index_timeout_xfer",
        ArtifactLanguage::C,
        &c_fixture("xfer.c"),
        &[c_fixture("xfer.json")],
    );
    let record = |flag: Option<&str>, var: Option<&str>, memory: Option<&str>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ctadl"));
        cmd.arg("--store")
            .arg(crate::common::store_dir())
            .args(["index", &project.name, "index_timeout_xfer", "-m"])
            .arg(c_fixture("xfer.json"))
            .env_remove("CTADL_INDEX_TIMEOUT_SECS");
        if let Some(secs) = flag {
            cmd.args(["--index-timeout", secs]);
        }
        if let Some(secs) = var {
            cmd.env("CTADL_INDEX_TIMEOUT_SECS", secs);
        }
        if let Some(size) = memory {
            cmd.args(["--index-memory-limit", size]);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "flag {flag:?}, variable {var:?}, memory {memory:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let engine = project
            .index_config()
            .and_then(|c| c.engine)
            .expect("index record with an engine");
        let notes = Notifications::load(project.index_path().unwrap()).unwrap();
        // Each stop notification's message id and properties, with `footprintBytes`, which
        // changes from run to run, as whether it is positive, and `topSharePercent` as present.
        let stops: Vec<(Option<String>, serde_json::Value)> = notes
            .of(&INDEX_STOPPED)
            .map(|n| {
                let mut props = n.properties.as_ref().unwrap().additional_properties.clone();
                if let Some(bytes) = props.get_mut("footprintBytes") {
                    *bytes = serde_json::json!(bytes.as_u64().unwrap() > 0);
                }
                if let Some(share) = props.get_mut("topSharePercent") {
                    *share = serde_json::json!(true);
                }
                (n.message.id.clone(), serde_json::json!(props))
            })
            .collect();
        let heavy = notes.of(&HEAVY_FUNCTION).count();
        (
            engine.timeout_secs,
            engine.memory_limit_bytes,
            engine.reached_fixpoint,
            engine.stop_reason,
            stops,
            heavy,
        )
    };
    let timeout = Some("timeout".to_string());
    let stopped_for_time = || {
        vec![(
            timeout.clone(),
            serde_json::json!({"stopReason": "timeout", "timeoutSecs": 0, "topSharePercent": true}),
        )]
    };
    assert_eq!(
        record(Some("0"), None, None),
        (Some(0), None, false, timeout.clone(), stopped_for_time(), 0)
    );
    assert_eq!(
        record(None, Some("0"), None),
        (Some(0), None, false, timeout.clone(), stopped_for_time(), 0)
    );
    assert_eq!(
        record(Some("100000"), Some("0"), None),
        (Some(100000), None, true, None, vec![], 0)
    );

    // Only macOS and Linux have the footprint reading the memory limit is checked against.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let memory_limit = Some("memory-limit".to_string());
        assert_eq!(
            record(None, None, Some("1")),
            (
                None,
                Some(1),
                false,
                memory_limit.clone(),
                vec![(
                    memory_limit,
                    serde_json::json!({
                        "stopReason": "memory-limit",
                        "memoryLimitBytes": 1,
                        "footprintBytes": true,
                        "topSharePercent": true,
                    }),
                )],
                0
            )
        );
        // Time is checked first, so it wins when both limits are reached at the same check.
        assert_eq!(
            record(Some("0"), None, Some("1T")),
            (
                Some(0),
                Some(1 << 40),
                false,
                timeout.clone(),
                stopped_for_time(),
                0
            )
        );
        assert_eq!(
            record(None, None, Some("1T")),
            (None, Some(1 << 40), true, None, vec![], 0)
        );
        let (_tmp, with_limit) = crate::common::copy_index(&project.index_path().unwrap());
        assert_eq!(
            record(None, None, None),
            (None, None, true, None, vec![], 0)
        );
        let (code, out, err) = run_diff_index(&with_limit, &project.name);
        assert_eq!(code, 0, "{out}{err}");
        assert_eq!(out.lines().next(), Some("IDENTICAL"), "{out}");
    }
    assert_eq!(
        record(None, None, None),
        (None, None, true, None, vec![], 0)
    );
}

// ---------------------------------------------------------------------------
// `ctadl diff-index`: run as a process, since what it answers with is its exit code (0 the
// same, 1 different, 2 an error).
// ---------------------------------------------------------------------------

/// The project `xfer.c` is indexed into, once, for the `diff-index` tests, and its index
/// directory.
fn diff_index_project() -> &'static (String, PathBuf) {
    static PROJECT: std::sync::OnceLock<(String, PathBuf)> = std::sync::OnceLock::new();
    PROJECT.get_or_init(|| {
        crate::common::store_dir();
        let project = index_xfer_project("diff_index_xfer", "diff_index_xfer_proj");
        (project.name.clone(), project.dir().join("index"))
    })
}

/// A copy of the `diff-index` project's index directory, in a temporary directory.
fn copy_of_index() -> (tempfile::TempDir, PathBuf) {
    crate::common::copy_index(&diff_index_project().1)
}

/// Runs `ctadl diff-index` on `a` and `b` against the store this binary uses, and returns its
/// exit code, stdout and stderr.
fn run_diff_index(
    a: impl AsRef<std::ffi::OsStr>,
    b: impl AsRef<std::ffi::OsStr>,
) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ctadl"))
        .arg("--store")
        .arg(crate::common::store_dir())
        .arg("diff-index")
        .arg(a)
        .arg(b)
        .output()
        .unwrap();
    (
        out.status.code().expect("exited, not killed"),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// A project compared with itself is identical, named by project or by index directory.
#[test]
fn same_project_is_identical() {
    let (name, dir) = diff_index_project();
    for (a, b) in [
        (name.as_str(), name.as_str()),
        (dir.to_str().unwrap(), name.as_str()),
    ] {
        let (code, out, err) = run_diff_index(a, b);
        assert_eq!(code, 0, "{a} vs {b}: {out}{err}");
        assert_eq!(out.lines().next(), Some("IDENTICAL"), "{out}");
        assert!(
            out.contains("call: same,"),
            "every table gets a line: {out}"
        );
    }
}

/// An index in another format is refused before any row is read, on one side or on both: the
/// decoders read only this build's format, so two equal old formats are not comparable either.
#[test]
fn refuses_old_format() {
    let (name, _) = diff_index_project();
    let (_tmp, old) = copy_of_index();
    std::fs::write(old.join(INDEX_CONFIG_FILE), r#"{"version":"7"}"#).unwrap();
    for (a, b) in [
        (name.as_str(), old.to_str().unwrap()),
        (old.to_str().unwrap(), old.to_str().unwrap()),
    ] {
        let (code, out, err) = run_diff_index(a, b);
        assert_eq!(code, 2, "{a} vs {b}: {out}{err}");
        assert!(out.is_empty(), "nothing is compared: {out}");
        assert!(
            err.contains("index format 7") && err.contains(INDEX_FORMAT_VERSION),
            "the error names both formats: {err}"
        );
    }
}

/// An index directory with no config is refused, and the error says so.
#[test]
fn refuses_missing_config() {
    let (name, _) = diff_index_project();
    let (_tmp, copy) = copy_of_index();
    std::fs::remove_file(copy.join(INDEX_CONFIG_FILE)).unwrap();
    let (code, out, err) = run_diff_index(&copy, name);
    assert_eq!(code, 2, "{out}{err}");
    assert!(
        err.contains(&format!("has no {INDEX_CONFIG_FILE}")),
        "the error says what is missing: {err}"
    );
}

/// A table that does not decode is an error naming it, not a difference.
#[test]
fn unreadable_table() {
    let (name, _) = diff_index_project();
    let (_tmp, copy) = copy_of_index();
    std::fs::write(copy.join("call.parquet"), b"not parquet").unwrap();
    let (code, out, err) = run_diff_index(name, &copy);
    assert_eq!(code, 2, "{out}{err}");
    assert!(out.is_empty(), "no report is printed: {out}");
    assert!(err.contains("call"), "the error names the table: {err}");
}

/// An index written before the deep tables existed has neither file. The query still loads
/// it and finds what it found before, and `diff-index` finds it identical to the index it was
/// copied from, which has both tables empty.
#[test]
fn an_index_without_deep_tables_still_loads() {
    use ctadl_ascent::facts::schema;

    run_store_test(|| {
        let project = index_xfer_project("deep_absent_xfer", "deep_absent_xfer_proj");
        let index = project.dir().join("index");
        let (_tmp, original) = crate::common::copy_index(&index);
        let models = [c_fixture("xfer.json")];
        let out_dir = tempdir().unwrap();
        let flows = |name: &str| {
            let sarif = out_dir.path().join(name);
            cli::query(&project, &models, &sarif, None, false).unwrap();
            let doc: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&sarif).unwrap()).unwrap();
            doc["runs"][0]["results"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| {
                    r["ruleId"]
                        .as_str()
                        .is_some_and(|id| id.contains("tainted-path"))
                        && r["kind"].as_str() == Some("fail")
                })
                .count()
        };
        let before = flows("before.sarif");
        assert_eq!(before, 1);

        for f in [
            schema::deep_summary::FILENAME,
            schema::deep_assign::FILENAME,
        ] {
            assert!(index.join(f).is_file(), "the index writes {f}, even empty");
            std::fs::remove_file(index.join(f)).unwrap();
        }
        assert_eq!(flows("after.sarif"), before);

        let (code, out, err) = run_diff_index(&original, &project.name);
        assert_eq!(code, 0, "{out}{err}");
        assert_eq!(out.lines().next(), Some("IDENTICAL"), "{out}");
        assert!(out.contains("\ndeep_assign: same, 0 rows\n"), "{out}");
        assert!(out.contains("\ndeep_summary: same, 0 rows\n"), "{out}");
    });
}

/// The query loads the index's deep reads from disk and steps over them: in `tests/c/deep.c`,
/// the source stored at `o->name` reaches `sink_hit(r)` only through the deep read `deep.ctadl`
/// gives `digest(o)`. Indexed without that model, the same query finds nothing.
#[test]
fn query_reads_deep_assign_from_disk() {
    use ctadl_ascent::codegen::CallResolutionStrategy;
    use ctadl_ascent::facts::schema;

    run_store_test(|| {
        let import =
            ArtifactImport::try_create("test_deep_c", ArtifactLanguage::C, &c_fixture("deep.c"))
                .unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        let models = [c_fixture("deep.ctadl")];
        let sinks_reached = |project_name: &str, index_models: &[PathBuf]| {
            let project =
                AnalysisProject::try_create(project_name, &["test_deep_c"], SubImports::All)
                    .unwrap();
            cli::index(
                &project,
                &[],
                index_models,
                false,
                cli::IndexOptions {
                    strategy: CallResolutionStrategy::default(),
                    ..Default::default()
                },
            )
            .unwrap();
            let deep_assign = schema::deep_assign::try_load(project.dir().join("index")).unwrap();
            let out_dir = tempdir().unwrap();
            let sarif = out_dir.path().join("out.sarif");
            cli::query(&project, &models, &sarif, None, false).unwrap();
            let doc: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&sarif).unwrap()).unwrap();
            let reached: Vec<String> = doc["runs"][0]["results"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| {
                    r["ruleId"]
                        .as_str()
                        .is_some_and(|id| id.contains("tainted-path"))
                        && r["kind"].as_str() == Some("fail")
                })
                .flat_map(|r| r["properties"]["sinkFunctions"].as_array().unwrap())
                .filter_map(|f| f.as_str().map(str::to_string))
                .collect();
            (deep_assign.len(), reached)
        };

        let (deep_rows, reached) = sinks_reached("test_deep_c_proj", &models);
        assert_eq!(deep_rows, 1, "the index saves the deep read at `digest(o)`");
        assert_eq!(reached, ["sink_hit"]);

        let (deep_rows, reached) = sinks_reached("test_deep_c_no_model_proj", &[]);
        assert_eq!(deep_rows, 0);
        assert!(reached.is_empty(), "{reached:?}");
    });
}

/// A deep read is a model: under an absorbing query, `digest` in `tests/c/deep.c` absorbs the
/// source's taint only when the index has no deep read for it. With one, the taint goes on
/// through it to `sink_hit`, which the query's model leaves with neither a body nor a model.
#[test]
fn a_deep_read_is_not_absorbing() {
    use ctadl_ascent::codegen::CallResolutionStrategy;
    use std::collections::BTreeSet;

    run_store_test(|| {
        let import = ArtifactImport::try_create(
            "test_deep_absorbing_c",
            ArtifactLanguage::C,
            &c_fixture("deep.c"),
        )
        .unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        let out_dir = tempdir().unwrap();
        let query_model = out_dir.path().join("absorbing.ctadl");
        std::fs::write(
            &query_model,
            "source(F::return, kind = \"UserInput\") :- fun(F, name = \"source\");\n\
             query(each source -> each absorbing);\n",
        )
        .unwrap();
        let absorbed = |project_name: &str, index_models: &[PathBuf]| {
            let project = AnalysisProject::try_create(
                project_name,
                &["test_deep_absorbing_c"],
                SubImports::All,
            )
            .unwrap();
            cli::index(
                &project,
                &[],
                index_models,
                false,
                cli::IndexOptions {
                    strategy: CallResolutionStrategy::default(),
                    ..Default::default()
                },
            )
            .unwrap();
            let sarif = out_dir.path().join(format!("{project_name}.sarif"));
            cli::query(
                &project,
                std::slice::from_ref(&query_model),
                &sarif,
                None,
                false,
            )
            .unwrap();
            let doc: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&sarif).unwrap()).unwrap();
            let callees: BTreeSet<String> = doc["runs"][0]["results"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["ruleId"] == "C0007.absorbing-function" && r["kind"] == "review")
                .map(|r| {
                    r["properties"]["absorbed"]["callee"]
                        .as_str()
                        .unwrap()
                        .to_string()
                })
                .collect();
            callees
        };

        assert_eq!(
            absorbed("test_deep_absorbing_proj", &[c_fixture("deep.ctadl")]),
            BTreeSet::from(["sink_hit".to_string()])
        );
        assert_eq!(
            absorbed("test_deep_absorbing_no_model_proj", &[]),
            BTreeSet::from(["digest".to_string()])
        );
    });
}

// ---------------------------------------------------------------------------
// `ctadl diff-query`: run as a process, since what it answers with is its exit code (0 the
// same, 1 different, 2 an error).
// ---------------------------------------------------------------------------

/// The SARIF `ctadl query` writes for `xfer.c`, once, for the `diff-query` tests.
fn diff_query_file() -> &'static PathBuf {
    static SARIF: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    SARIF.get_or_init(|| {
        crate::common::store_dir();
        let project = index_xfer_project("diff_query_xfer", "diff_query_xfer_proj");
        let sarif = project.dir().join("diff_query.sarif");
        crate::common::query(&project, &[c_fixture("xfer.json")], &sarif, None).unwrap();
        sarif
    })
}

/// A copy of the `diff-query` SARIF with `edit` applied, in a temporary directory.
fn sarif_edited(edit: impl FnOnce(&mut serde_json::Value)) -> (tempfile::TempDir, PathBuf) {
    let base: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(diff_query_file()).unwrap()).unwrap();
    let mut doc = base.clone();
    edit(&mut doc);
    assert_ne!(doc, base, "the edit changed nothing");
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("edited.sarif");
    std::fs::write(&path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
    (tmp, path)
}

/// Runs `ctadl diff-query` with `args`, and returns its exit code, stdout and stderr.
fn run_diff_query<I, S>(args: I) -> (i32, String, String)
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let out = Command::new(env!("CARGO_BIN_EXE_ctadl"))
        .arg("--store")
        .arg(crate::common::store_dir())
        .arg("diff-query")
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().expect("exited, not killed"),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// A file that is not SARIF is an error naming it, on either side, and no report is printed.
#[test]
fn diff_query_malformed_exit_2() {
    let tmp = tempdir().unwrap();
    let bad = tmp.path().join("bad.sarif");
    std::fs::write(&bad, "not json").unwrap();
    let missing = tmp.path().join("missing.sarif");
    for (a, b, named) in [
        (diff_query_file(), &bad, &bad),
        (&bad, diff_query_file(), &bad),
        (diff_query_file(), &missing, &missing),
    ] {
        let (code, out, err) = run_diff_query([a, b]);
        assert_eq!(code, 2, "{out}{err}");
        assert!(out.is_empty(), "no report is printed: {out}");
        assert!(
            err.contains(named.to_str().unwrap()),
            "the error names the file: {err}"
        );
    }

    // A path result without `source`, as an older `ctadl query` wrote, is refused by default,
    // even under this `source -> sink` query, which compares no end, and compared under
    // `--strict`.
    let (_tmp_no_source, no_source) = sarif_edited(|doc| {
        let path = path_results_mut(doc)
            .into_iter()
            .next()
            .expect("the fixture has a path result");
        path["properties"]
            .as_object_mut()
            .unwrap()
            .remove("source")
            .expect("a path result has a `source`");
    });
    let sarif = diff_query_file();
    for (a, b) in [(sarif, &no_source), (&no_source, sarif)] {
        let (code, out, err) = run_diff_query([a, b]);
        assert_eq!(code, 2, "{out}{err}");
        assert!(out.is_empty(), "no report is printed: {out}");
        assert!(
            err.contains(no_source.to_str().unwrap()),
            "the error names the file: {err}"
        );
        assert!(
            err.contains("--strict"),
            "the error names `--strict`: {err}"
        );

        let (code, out, err) = run_diff_query([a.as_os_str(), b.as_os_str(), "--strict".as_ref()]);
        assert_eq!(code, 1, "{out}{err}");
        assert_eq!(out.lines().next(), Some("DIFFERENT"), "{out}");
    }
}

/// `--limit 0` and `--json` change what is printed, never the exit code, whether results or
/// notifications differ.
#[test]
fn diff_query_exit_independent_of_limit_and_json() {
    // Both edits are differences under the default too: neither touches a path result or the
    // notification that counts paths without a code flow.
    let (_tmp_removed, removed) = sarif_edited(|doc| {
        let results = doc["runs"][0]["results"].as_array_mut().unwrap();
        let i = results
            .iter()
            .position(|r| r["ruleId"] != "C0001.tainted-path")
            .expect("the fixture has a result that is not a path result");
        results.remove(i);
    });
    let (_tmp_level, level) = sarif_edited(|doc| {
        let level = doc
            .pointer_mut("/runs/0/invocations/0/toolExecutionNotifications")
            .and_then(serde_json::Value::as_array_mut)
            .expect("the fixture has notifications")
            .iter_mut()
            .find(|n| {
                n.pointer("/descriptor/id")
                    .is_none_or(|id| id != "CTADL0103.path-without-code-flow")
            })
            .and_then(|n| n.get_mut("level"))
            .expect("the fixture has a notification with a level");
        *level = serde_json::json!(if *level == "warning" {
            "note"
        } else {
            "warning"
        });
    });
    let sarif = diff_query_file().to_str().unwrap();
    let removed = removed.to_str().unwrap();
    let level = level.to_str().unwrap();
    for (b, expected, first) in [
        (sarif, 0, "IDENTICAL"),
        (removed, 1, "DIFFERENT"),
        (level, 1, "DIFFERENT"),
    ] {
        for flags in [
            &[][..],
            &["--limit", "0"],
            &["--json"],
            &["--limit", "0", "--json"],
            &["--strict"],
            &["--strict", "--limit", "0"],
            &["--strict", "--json"],
            &["--strict", "--limit", "0", "--json"],
        ] {
            let args: Vec<&str> = [sarif, b]
                .into_iter()
                .chain(flags.iter().copied())
                .collect();
            let (code, out, err) = run_diff_query(&args);
            assert_eq!(code, expected, "{args:?}: {out}{err}");
            if flags.contains(&"--json") {
                let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
                assert_eq!(doc["result"], first, "{out}");
            } else {
                assert_eq!(out.lines().next(), Some(first), "{out}");
            }
        }
    }
}

/// The path results of a `diff-query` SARIF: `C0001.tainted-path` results of kind `fail` with a
/// thread flow.
fn path_results_mut(doc: &mut serde_json::Value) -> Vec<&mut serde_json::Value> {
    doc["runs"][0]["results"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .filter(|r| {
            r["ruleId"] == "C0001.tainted-path"
                && r.get("kind").is_none_or(|k| k == "fail")
                && r.pointer("/codeFlows/0/threadFlows/0/locations").is_some()
        })
        .collect()
}

/// With no flag, a path result is compared by the source and sink it connects, so swapping
/// its first and last steps or changing its `sinkLabels` is no difference; under `--strict`,
/// which says so in its report, every result is compared whole and the swap is one. The
/// removed `--label-pairs-only` and `--endpoints-only` are usage errors that exit 2 and print
/// no report.
#[test]
fn diff_query_default_exit_codes() {
    let (_tmp_swapped, swapped) = sarif_edited(|doc| {
        let path = path_results_mut(doc)
            .into_iter()
            .find_map(|r| {
                r.pointer_mut("/codeFlows/0/threadFlows/0/locations")
                    .and_then(serde_json::Value::as_array_mut)
                    .filter(|steps| steps.len() > 1 && steps[0] != steps[steps.len() - 1])
            })
            .expect("the fixture has a path result with two different steps");
        let last = path.len() - 1;
        path.swap(0, last);
        // Each step keeps its place in the order, so the flow stays well formed.
        let order = path[0]["executionOrder"].take();
        path[0]["executionOrder"] = path[last]["executionOrder"].take();
        path[last]["executionOrder"] = order;
    });
    let (_tmp_labels, labels) = sarif_edited(|doc| {
        let path = path_results_mut(doc)
            .into_iter()
            .next()
            .expect("the fixture has a path result");
        let labels = path
            .pointer_mut("/properties/sinkLabels")
            .and_then(serde_json::Value::as_array_mut)
            .expect("a path result has `sinkLabels`");
        labels.push(serde_json::json!("another-label"));
    });
    let sarif = diff_query_file().to_str().unwrap();
    let swapped = swapped.to_str().unwrap();
    let labels = labels.to_str().unwrap();

    for b in [swapped, labels] {
        let (code, out, err) = run_diff_query([sarif, b]);
        assert_eq!(code, 0, "{b}: {out}{err}");
        assert_eq!(out.lines().next(), Some("IDENTICAL"), "{out}");
        assert!(!out.contains("flag: --strict"), "{out}");
    }

    let (code, out, err) = run_diff_query([sarif, swapped, "--strict"]);
    assert_eq!(code, 1, "{out}{err}");
    assert_eq!(out.lines().next(), Some("DIFFERENT"), "{out}");
    assert!(out.lines().any(|l| l == "flag: --strict"), "{out}");

    for flag in ["--label-pairs-only", "--endpoints-only"] {
        let (code, out, err) = run_diff_query([sarif, sarif, flag]);
        assert_eq!(code, 2, "{flag}: {out}{err}");
        assert!(out.is_empty(), "no report is printed: {out}");
        assert!(
            err.contains(&format!("unexpected argument '{flag}'")),
            "the usage error names the unknown flag: {err}"
        );
    }
}

/// `ctadl query` writes compact SARIF, with no newline or indentation, and pretty-prints it
/// under `--pretty`; the two files hold the same findings.
#[test]
fn query_sarif_is_compact_unless_pretty() {
    diff_query_file(); // indexes `diff_query_xfer_proj`
    let tmp = tempdir().unwrap();
    let query = |name: &str, pretty: bool| {
        let sarif = tmp.path().join(name);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ctadl"));
        cmd.arg("--store")
            .arg(crate::common::store_dir())
            .args(["query", "diff_query_xfer_proj", "-m"])
            .arg(c_fixture("xfer.json"))
            .arg("-o")
            .arg(&sarif);
        if pretty {
            cmd.arg("--pretty");
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = std::fs::read_to_string(&sarif).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        (sarif, text, doc)
    };
    let (compact, text, doc) = query("compact.sarif", false);
    assert!(!text.contains('\n'), "{text}");
    assert_eq!(text, serde_json::to_string(&doc).unwrap());
    let (pretty, text, doc) = query("pretty.sarif", true);
    assert_eq!(text, serde_json::to_string_pretty(&doc).unwrap());

    let (code, out, err) =
        run_diff_query([compact.as_os_str(), pretty.as_os_str(), "--strict".as_ref()]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(out.lines().next(), Some("IDENTICAL"), "{out}");
}

// ---------------------------------------------------------------------------
// `inspect --dump-index-graph`: rendering the index graph from a finished index.
//
// `inspect` reads the two tables the graph needs back from the index directory, so what these
// cover is that read path:
// `assign.parquet` for the edges, `function_id.parquet` for the labels.
// ---------------------------------------------------------------------------

/// Imports and indexes `xfer.c` into a project of its own, ready to dump.
fn index_xfer_project(import_name: &str, project_name: &str) -> AnalysisProject {
    let import =
        ArtifactImport::try_create(import_name, ArtifactLanguage::C, &c_fixture("xfer.c")).unwrap();
    cli::import(&import, cli::ImportOptions::default()).unwrap();
    let project =
        AnalysisProject::try_create(project_name, &[import_name], SubImports::All).unwrap();
    cli::index(
        &project,
        &[],
        &[c_fixture("xfer.json")],
        false,
        cli::IndexOptions::default(),
    )
    .unwrap();
    project
}

/// The DOT lines that declare an edge. Skips the leading legend, which explains the `A -> B`
/// convention and would otherwise count as an edge.
fn edge_lines(dot: &str) -> Vec<&str> {
    dot.lines()
        .filter(|l| l.contains("->") && !l.trim_start().starts_with("//"))
        .collect()
}

#[test]
fn inspect_index_graph_writes_a_dot_file() {
    run_store_test(|| {
        let project = index_xfer_project("dump_graph_c", "dump_graph_c_proj");

        let out_dir = tempdir().unwrap();
        let dot_path = out_dir.path().join("index.dot");
        cli::inspect_index_graph(&project, &dot_path).unwrap();

        let dot = std::fs::read_to_string(&dot_path).unwrap();
        // The legend is embedded as a leading DOT comment so the file documents itself.
        assert!(
            dot.starts_with("// Index (assign-like) graph."),
            "expected the legend comment first:\n{dot}"
        );
        assert!(dot.contains("digraph index_graph"), "not a digraph:\n{dot}");
        assert!(
            !edge_lines(&dot).is_empty(),
            "expected at least one edge:\n{dot}"
        );
    });
}

/// The dumped graph is the index's `assign` relation, labelled through its `IdMap`.
///
/// One edge line per stored row, and the labels name the functions the fixture declares rather
/// than the `func_<n>` fallback `render_index_graph` uses when a lookup misses -- which is what
/// says `function_id.parquet` was loaded and really does resolve the ids in `assign.parquet`.
#[test]
fn inspect_index_graph_matches_the_stored_assign_relation() {
    use ctadl_ascent::facts;

    run_store_test(|| {
        let project = index_xfer_project("dump_graph_eq_c", "dump_graph_eq_c_proj");

        let out_dir = tempdir().unwrap();
        let dot_path = out_dir.path().join("index.dot");
        cli::inspect_index_graph(&project, &dot_path).unwrap();
        let dot = std::fs::read_to_string(&dot_path).unwrap();

        let index_path = project.index_path().unwrap();
        let assign = facts::schema::assign::try_load(&index_path).unwrap();
        assert!(!assign.is_empty(), "the fixture must index to something");
        assert_eq!(
            edge_lines(&dot).len(),
            assign.len(),
            "one edge line per assign row:\n{dot}"
        );

        assert!(
            dot.contains("transfer"),
            "expected a function name from the fixture, not the func_<n> fallback:\n{dot}"
        );
        // `render_index_graph` falls back to `func_<n>` for an id the IdMap does not know, and
        // a label always opens with the function name, so this is that fallback and nothing else.
        assert!(
            !dot.contains("[label=\"func_"),
            "every function id must resolve through the IdMap:\n{dot}"
        );
    });
}

/// `profile.json` gives the process's peak memory footprint where the platform has a reading.
#[test]
fn index_profile_reports_peak_footprint() {
    let index = &diff_index_project().1;
    let profile: serde_json::Value =
        serde_json::from_slice(&std::fs::read(index.join("profile.json")).unwrap()).unwrap();
    let peak = &profile["peak_footprint_bytes"];
    if cfg!(any(target_os = "macos", target_os = "linux")) {
        assert!(peak.as_u64().is_some_and(|b| b > 0), "{peak}");
    } else {
        assert!(peak.is_null(), "{peak}");
    }
}

/// The index saves `assign` grouped by function, in ascending function order.
#[test]
fn index_saves_assign_in_function_order() {
    use ctadl_ascent::facts;

    run_store_test(|| {
        let project = index_xfer_project("assign_order_c", "assign_order_c_proj");
        let index_path = project.index_path().unwrap();
        let assign = facts::schema::assign::try_load(&index_path).unwrap();
        let functions: Vec<_> = assign.iter().map(|r| r.0).collect();
        assert!(
            functions.first() != functions.last(),
            "the fixture must have assign rows in more than one function: {functions:?}"
        );
        assert!(
            functions.is_sorted(),
            "assign rows are not in function order: {functions:?}"
        );
    });
}

#[test]
fn inspect_index_graph_without_an_index_fails() {
    run_store_test(|| {
        // Created but never indexed: `has_index` is false, so this must not reach a table.
        let project = AnalysisProject::try_create(
            "dump_graph_noindex",
            &["nonexistent_import"],
            SubImports::All,
        )
        .unwrap();
        let out_dir = tempdir().unwrap();
        let dot_path = out_dir.path().join("index.dot");

        match cli::inspect_index_graph(&project, &dot_path) {
            Err(ctadl_ascent::error::Error::Import(ctadl_import::Error::MissingIndex {
                project: p,
            })) => assert_eq!(p, "dump_graph_noindex"),
            other => panic!("expected MissingIndex, got: {other:?}"),
        }
        assert!(
            !dot_path.exists(),
            "a failed dump must not leave a file behind"
        );
    });
}

/// An index this build cannot read is refused by the version gate, before any table is touched
/// -- so this needs no parquet files at all.
#[test]
fn inspect_index_graph_rejects_a_stale_index() {
    run_store_test(|| {
        let project = AnalysisProject::try_create(
            "dump_graph_stale",
            &["nonexistent_import"],
            SubImports::All,
        )
        .unwrap();
        let config = project.index_path().unwrap().join(INDEX_CONFIG_FILE);
        std::fs::write(&config, r#"{"version":"1"}"#).unwrap();

        let out_dir = tempdir().unwrap();
        match cli::inspect_index_graph(&project, &out_dir.path().join("index.dot")) {
            Err(ctadl_ascent::error::Error::Import(ctadl_import::Error::IncompatibleIndex {
                found,
                ..
            })) => assert_eq!(found, "1"),
            other => panic!("expected IncompatibleIndex, got: {other:?}"),
        }
    });
}

/// `ctadl inspect <name>` on a project reports what the store knows about it. A project that was
/// never indexed says so -- and, since this is a read-only view, leaves no `index/` behind
/// claiming it was.
#[test]
fn inspect_project_reports_a_project_that_was_never_indexed() {
    run_store_test(|| {
        let import = ArtifactImport::try_create(
            "inspect_proj_import",
            ArtifactLanguage::C,
            &c_fixture("xfer.c"),
        )
        .unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();
        let project = AnalysisProject::try_create(
            "inspect_proj_none",
            &["inspect_proj_import"],
            SubImports::All,
        )
        .unwrap();

        let summary = cli::summarize_project(&project).unwrap();
        assert_eq!(summary.name, "inspect_proj_none");
        assert_eq!(summary.imports.len(), 1);
        assert_eq!(summary.imports[0].name, "inspect_proj_import");
        assert!(
            summary.imports[0].problem.is_none(),
            "a readable import has nothing to report: {:?}",
            summary.imports[0]
        );
        assert!(
            matches!(summary.index, cli::IndexStatus::Missing),
            "expected no index, got: {:?}",
            summary.index
        );
        assert!(
            !project.dir().join("index").exists(),
            "inspecting must not create the index directory"
        );
    });
}

/// A project outlives the imports it names. The one that is gone is named in its own line
/// instead of failing the whole summary.
#[test]
fn inspect_project_names_an_import_that_is_gone() {
    run_store_test(|| {
        let project = AnalysisProject::try_create(
            "inspect_proj_missing",
            &["inspect_proj_absent"],
            SubImports::All,
        )
        .unwrap();

        let summary = cli::summarize_project(&project).unwrap();
        assert_eq!(summary.imports.len(), 1);
        assert!(
            summary.imports[0]
                .problem
                .as_deref()
                .is_some_and(|s| s.contains("missing"))
        );
    });
}

/// An import's config is written before the artifact is translated, so a config on its own is
/// not a finished import. The stored program is what says so.
#[test]
fn inspect_project_flags_an_import_that_never_finished() {
    run_store_test(|| {
        // `try_create` writes the config; without `cli::import` there is no stored program,
        // which is exactly what an import that died during translation leaves behind.
        ArtifactImport::try_create(
            "inspect_proj_partial",
            ArtifactLanguage::C,
            &c_fixture("xfer.c"),
        )
        .unwrap();
        let project = AnalysisProject::try_create(
            "inspect_proj_half",
            &["inspect_proj_partial"],
            SubImports::All,
        )
        .unwrap();

        let summary = cli::summarize_project(&project).unwrap();
        let problem = summary.imports[0].problem.as_deref().unwrap_or("");
        assert!(
            problem.contains("never finished"),
            "expected the half-written import to be flagged, got: {problem:?}"
        );
    });
}

/// Tables with no stamp are an index that never finished. They are still counted: the row count
/// comes from the parquet footer, not from the encoding an unreadable index gets wrong, and how
/// big the last index was is what decides whether to re-run `ctadl index`.
#[test]
fn inspect_project_counts_the_tables_of_an_unfinished_index() {
    run_store_test(|| {
        use ctadl_ascent::facts::FunctionId;
        use ctadl_ascent::facts::schema::external_function;

        let project = AnalysisProject::try_create(
            "inspect_proj_partial_index",
            &["inspect_proj_absent"],
            SubImports::All,
        )
        .unwrap();
        let index = project.index_path().unwrap();
        external_function::try_save(&index, vec![(FunctionId::new(1),), (FunctionId::new(2),)])
            .unwrap();

        match cli::summarize_project(&project).unwrap().index {
            cli::IndexStatus::Unfinished { tables } => {
                assert_eq!(tables.len(), 1);
                assert_eq!(tables[0].name, "external_function");
                assert_eq!(tables[0].rows, Some(2));
            }
            other => panic!("expected an unfinished index, got: {other:?}"),
        }
    });
}

/// A stamp naming another format is a stale index, which is a different report from an
/// unfinished one: it finished, this build just cannot read it.
#[test]
fn inspect_project_reports_a_stale_index() {
    run_store_test(|| {
        let project = AnalysisProject::try_create(
            "inspect_proj_stale",
            &["inspect_proj_absent"],
            SubImports::All,
        )
        .unwrap();
        let config = project.index_path().unwrap().join(INDEX_CONFIG_FILE);
        std::fs::write(&config, r#"{"version":"1"}"#).unwrap();

        match cli::summarize_project(&project).unwrap().index {
            cli::IndexStatus::Stale {
                found, expected, ..
            } => {
                assert_eq!(found, "1");
                assert_eq!(expected, INDEX_FORMAT_VERSION);
            }
            other => panic!("expected a stale index, got: {other:?}"),
        }
    });
}

/// A re-index drops the stamp before it overwrites the first table, so a run that dies partway
/// leaves an index that reads as unfinished rather than one the old stamp still vouches for.
#[cfg(unix)]
#[test]
fn a_failed_reindex_leaves_no_stamp() {
    run_store_test(|| {
        use std::os::unix::fs::PermissionsExt;

        let project = index_xfer_project("reindex_c", "reindex_c_proj");
        assert!(project.has_index(), "the first index must stamp");

        // Make one table unwritable so the second run fails after it has overwritten others.
        let table = project.index_path().unwrap().join("summary.parquet");
        let readonly = std::fs::Permissions::from_mode(0o444);
        std::fs::set_permissions(&table, readonly).unwrap();
        let result = cli::index(
            &project,
            &[],
            &[c_fixture("xfer.json")],
            false,
            cli::IndexOptions::default(),
        );
        std::fs::set_permissions(&table, std::fs::Permissions::from_mode(0o644)).unwrap();

        assert!(result.is_err(), "the re-index was supposed to fail");
        assert!(
            !project.has_index(),
            "a half-written index must not carry the previous run's stamp"
        );
        assert!(
            matches!(
                cli::summarize_project(&project).unwrap().index,
                cli::IndexStatus::Unfinished { .. }
            ),
            "the tables are there, so this is an unfinished index, not a missing one"
        );
    });
}

/// A stamped index reads back as ready, one entry per table.
#[test]
fn inspect_project_lists_the_tables_of_a_readable_index() {
    run_store_test(|| {
        use ctadl_ascent::facts::FunctionId;
        use ctadl_ascent::facts::schema::external_function;

        let project = AnalysisProject::try_create(
            "inspect_proj_ready",
            &["inspect_proj_absent"],
            SubImports::All,
        )
        .unwrap();
        let index = project.index_path().unwrap();
        external_function::try_save(&index, vec![(FunctionId::new(7),)]).unwrap();
        project.write_index_config(None, None).unwrap();

        match cli::summarize_project(&project).unwrap().index {
            cli::IndexStatus::Ready { tables } => {
                assert_eq!(tables.len(), 1);
                assert_eq!(tables[0].name, "external_function");
                assert_eq!(tables[0].rows, Some(1));
                assert!(tables[0].bytes > 0);
            }
            other => panic!("expected a readable index, got: {other:?}"),
        }
    });
}

/// End-to-end recall check on `ptrfield.c` with **no propagation model loaded**: a pointer to
/// the source's bytes is stored in a struct field by one function and handed to a body-less
/// sink by another. `sink_hit` must be reached and the constant sibling `sink_clean` must stay
/// silent, so the test fails on either half alone:
///
/// - Without `compute_paths` minting `.deref` for a native-language import
///   (`IndexConfig::deref_paths`), the compound path `arg.deref` is inadmissible (no frame
///   spells it; no model supplies `deref`), the store `req->arg = line + 2` cannot carry the
///   pointee's taint, and `sink_hit` is missed.
/// - With the call-site smear, `verb`'s (real) taint leaks onto its siblings, so `sink_clean`
///   is wrongly reached.
#[test]
fn test_cli_query_c_pointer_field_without_models() {
    use ctadl_ascent::cli;
    use ctadl_ascent::codegen::CallResolutionStrategy;

    run_store_test(|| {
        let import = ArtifactImport::try_create(
            "test_ptrfield_c",
            ArtifactLanguage::C,
            &c_fixture("ptrfield.c"),
        )
        .unwrap();
        cli::import(&import, cli::ImportOptions::default()).unwrap();

        let project = AnalysisProject::try_create(
            "test_ptrfield_c_proj",
            &["test_ptrfield_c"],
            SubImports::All,
        )
        .unwrap();
        // `ptrfield.json` declares sources and sinks only: no propagation entry, so nothing
        // mentions `.deref` at index time and no model path is available to concatenate.
        let mut models = vec![c_fixture("ptrfield.json")];
        cli::index(
            &project,
            &[],
            &models,
            false,
            cli::IndexOptions {
                strategy: CallResolutionStrategy::default(),
                ..Default::default()
            },
        )
        .unwrap();

        let out_dir = tempdir().unwrap();
        let sarif = out_dir.path().join("out.sarif");
        models.push(crate::common::query_file(
            out_dir.path(),
            "source -> each sink",
        ));
        crate::common::query(&project, &models, &sarif, None).unwrap();

        let text = std::fs::read_to_string(&sarif).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        let reached: std::collections::BTreeSet<&str> = doc["runs"][0]["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| {
                r["ruleId"]
                    .as_str()
                    .is_some_and(|id| id.contains("tainted-path"))
                    && r["kind"].as_str() == Some("fail")
            })
            .flat_map(|r| r["properties"]["sinkFunctions"].as_array().unwrap())
            .filter_map(|f| f.as_str())
            .collect();

        let expected: std::collections::BTreeSet<&str> = ["sink_hit"].into_iter().collect();
        assert_eq!(reached, expected, "sinks reached: {text}");
    });
}

/// `ctadl check` on two files checks and indexes each as a program of its own, reports a
/// function both define, and with `--json` writes one document holding both.
#[test]
fn check_takes_several_files() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.tnt");
    let b = dir.path().join("b.tnt");
    std::fs::write(
        &a,
        "def F(x, shared y) {\ns:\n  y.#value = value(x);\n  return;\n}\n",
    )
    .unwrap();
    std::fs::write(
        &b,
        "def G(x): 1 {\ns:\n  r = value(x);\n  return r;\n}\n\
         def F(x, shared y) {\ns:\n  return;\n}\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ctadl"))
        .arg("--store")
        .arg(dir.path().join("store"))
        .args(["check", "--json"])
        .arg(&a)
        .arg(&b)
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(out.status.code(), Some(0), "{doc}");
    assert_eq!(doc["counts"]["file"], 2, "{doc}");
    assert_eq!(doc["counts"]["error"], 0, "{doc}");
    let files = doc["files"].as_array().unwrap();
    let flows = |file: &serde_json::Value, name: &str| {
        file["functions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .map(|f| f["summaries"].as_array().unwrap().len())
    };
    assert_eq!(flows(&files[0], "F"), Some(1), "{doc}");
    assert_eq!(flows(&files[1], "G"), Some(1), "{doc}");
    let ids: Vec<&str> = files[1]["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["duplicate-across-files"], "{doc}");
}
