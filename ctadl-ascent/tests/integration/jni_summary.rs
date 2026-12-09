//! How `ctadl index --summary` feeds the JNI bridge, at the store level.
//!
//! The end-to-end JNI case, with real Dex and ELF inputs, is the `+summary` packaging in
//! `cargo xtask regression --frontend jni`. This file checks what can be checked with Lua alone,
//! which needs no toolchain.

use crate::common::store_dir;
use ctadl_ascent::cli;
use ctadl_ascent::project::{AnalysisProject, ArtifactImport, ArtifactLanguage, SubImports};

fn import_lua(name: &str, text: &str) -> ArtifactImport {
    let src = store_dir().join(format!("{name}.lua"));
    std::fs::write(&src, text).expect("writing lua source");
    let import =
        ArtifactImport::try_create(name, ArtifactLanguage::Lua, &src).expect("import args");
    cli::import(&import, cli::ImportOptions::default()).expect("importing lua");
    import
}

fn full_message(err: &dyn std::error::Error) -> String {
    let mut parts = vec![err.to_string()];
    let mut source = err.source();
    while let Some(cause) = source {
        parts.push(cause.to_string());
        source = cause.source();
    }
    parts.join(": ")
}

/// The bridge reads a summary project's imports -- their symbol tables only -- and
/// `--no-jni-bridge` turns that off along with the rest of the bridge. With the summary
/// project's import made unreadable after it was indexed, the first index fails reading its VMT
/// and the second never looks.
#[test]
fn no_jni_bridge_skips_reading_summary_imports() {
    let lib = import_lua(
        "nobridge_lib",
        "local function f(x)\n  return x\nend\nreturn f\n",
    );
    let summary = AnalysisProject::try_create("nobridge_sp", &["nobridge_lib"], SubImports::All)
        .expect("summary project");
    cli::index(&summary, &[], &[], false, cli::IndexOptions::default()).expect("indexing sp");
    std::fs::remove_file(lib.vmt_path()).expect("removing the library's vmt");

    import_lua("nobridge_app", "print(io.read())\n");
    let app = AnalysisProject::try_create("nobridge_app", &["nobridge_app"], SubImports::All)
        .expect("app project");
    let summaries = ["nobridge_sp".to_string()];

    let err = cli::index(&app, &summaries, &[], false, cli::IndexOptions::default())
        .expect_err("the bridge reads the summary project's imports");
    let message = full_message(&err);
    assert!(message.contains("vmt"), "{message}");

    cli::index(
        &app,
        &summaries,
        &[],
        false,
        cli::IndexOptions {
            no_jni_bridge: true,
            ..Default::default()
        },
    )
    .expect("--no-jni-bridge does not read the summary project's imports");
}

/// An import config named `name` with no program behind it, which is all the provenance check
/// reads. Its artifact holds `contents`, and its hash is recorded, as a finished import's is.
fn fake_import(name: &str, language: ArtifactLanguage, subs: &[&str], contents: &str) {
    let artifact = store_dir().join(format!("{name}.artifact"));
    std::fs::write(&artifact, contents).expect("writing artifact");
    let mut import =
        ArtifactImport::try_create(name, language, &artifact).expect("creating import");
    import.sub_imports = subs.iter().map(|s| s.to_string()).collect();
    import.record_artifact_hash().expect("recording hash");
}

/// A summary project over `imports`, stamped as indexed now.
fn fake_summary_project(name: &str, imports: &[&str]) -> AnalysisProject {
    let project = AnalysisProject::try_create(name, imports, SubImports::All).expect("project");
    project
        .write_index_config(None, None)
        .expect("index config");
    project
}

#[test]
fn provenance_is_silent_for_this_apps_library_and_flags_the_rest() {
    use cli::SummaryProvenance::*;
    fake_import("prov_app__x86__libx", ArtifactLanguage::Pcode, &[], "x v1");
    fake_import("prov_app__x86__liby", ArtifactLanguage::Pcode, &[], "y");
    fake_import(
        "prov_app",
        ArtifactLanguage::Apk,
        &["prov_app__x86__libx", "prov_app__x86__liby"],
        "apk",
    );
    fake_import(
        "prov_other__x86__libx",
        ArtifactLanguage::Pcode,
        &[],
        "other x",
    );
    // The app project the way the summary workflow builds it: its libraries filtered out.
    let app = AnalysisProject::try_create("prov_app", &["prov_app"], SubImports::NoNativeLibs)
        .expect("app project");
    assert_eq!(app.imports, ["prov_app"]);

    // This app's own library, unchanged since it was indexed: nothing to say.
    let xproj = fake_summary_project("prov_xproj", &["prov_app__x86__libx"]);
    assert_eq!(cli::check_summary_provenance(&app, &xproj), []);

    // Another app's library.
    let other = fake_summary_project("prov_otherproj", &["prov_other__x86__libx"]);
    assert_eq!(
        cli::check_summary_provenance(&app, &other),
        [NotThisApp {
            project: "prov_otherproj".into(),
            import: "prov_other__x86__libx".into()
        }]
    );

    // This app's library, re-imported from a different build after the project was indexed.
    fake_import("prov_app__x86__libx", ArtifactLanguage::Pcode, &[], "x v2");
    assert_eq!(
        cli::check_summary_provenance(&app, &xproj),
        [Stale {
            project: "prov_xproj".into(),
            import: "prov_app__x86__libx".into()
        }]
    );
}

/// An index written before import hashes were recorded cannot be checked for staleness, which
/// is said once rather than warned about.
#[test]
fn provenance_says_when_it_cannot_check_staleness() {
    fake_import("old_app__x86__libx", ArtifactLanguage::Pcode, &[], "x");
    fake_import(
        "old_app",
        ArtifactLanguage::Apk,
        &["old_app__x86__libx"],
        "apk",
    );
    let app = AnalysisProject::try_create("old_app", &["old_app"], SubImports::NoNativeLibs)
        .expect("app project");
    let xproj = AnalysisProject::try_create("old_xproj", &["old_app__x86__libx"], SubImports::All)
        .expect("summary project");
    std::fs::write(
        xproj.index_path().unwrap().join("index_config.json"),
        serde_json::json!({"version": ctadl_ascent::project::INDEX_FORMAT_VERSION}).to_string(),
    )
    .unwrap();
    assert_eq!(
        cli::check_summary_provenance(&app, &xproj),
        [cli::SummaryProvenance::NoHashes {
            project: "old_xproj".into()
        }]
    );
}

/// A summary project's notifications reach the app through its summaries, so the app's index
/// repeats them, naming the project in their properties as it names an import for its imports'
/// notifications, and the app's query reports them under their own descriptor. Indexing the app
/// again without the summary project drops the summary project's.
#[test]
fn summary_project_notifications_reach_the_app_and_its_sarif() {
    use ctadl_import::notifications::{self, Level, Notifications};

    import_lua(
        "notes_lib",
        "local function f(x)\n  return x\nend\nreturn f\n",
    );
    let summary = AnalysisProject::try_create("notes_sp", &["notes_lib"], SubImports::All)
        .expect("summary project");
    cli::index(&summary, &[], &[], false, cli::IndexOptions::default()).expect("indexing sp");
    // Lua has no stack slots to promote, so the note stands in for one mem2reg would write.
    let note = "mem2reg full: f: frame address escapes (call input); flows through those slots \
                may be missed";
    let mut summary_notes = Notifications::default();
    summary_notes.push(
        &notifications::STACK_SLOTS_PROMOTED_FULLY,
        notifications::DEFAULT_MESSAGE,
        Level::Warning,
        vec!["f".into(), "call input".into()],
        [("callInput".to_string(), serde_json::json!(1))].into(),
    );
    let summary_index = summary.index_path().expect("summary index path");
    summary_notes.save(&summary_index).expect("writing note");

    let app_import = import_lua("notes_app", "print(io.read())\n");
    let mut import_notes = Notifications::default();
    import_notes.push(
        &notifications::MERGED_CLASSES_SPLIT,
        notifications::DEFAULT_MESSAGE,
        Level::Note,
        vec!["3".into()],
        Default::default(),
    );
    import_notes
        .save(app_import.import_path())
        .expect("writing import note");
    let app = AnalysisProject::try_create("notes_app", &["notes_app"], SubImports::All)
        .expect("app project");
    let app_index = app.index_path().expect("app index path");
    let from_import = "split 3 merged classes";
    cli::index(
        &app,
        &["notes_sp".to_string()],
        &[],
        false,
        cli::IndexOptions::default(),
    )
    .expect("indexing app");
    // The notes under test; the index adds its own about calls that do nothing (`print`).
    let texts = |n: &Notifications| -> Vec<String> {
        n.notifications()
            .iter()
            .filter(|n| {
                n.descriptor.as_ref().and_then(|d| d.id.as_deref())
                    != Some(notifications::CALL_WITHOUT_BODY.id)
            })
            .map(|n| notifications::text(n).to_string())
            .collect()
    };
    let app_notes = Notifications::load(&app_index).expect("reading app notes");
    assert_eq!(texts(&app_notes), [note, from_import]);
    let origin = |descriptor, key| {
        let n = app_notes.of(descriptor).next().expect("carried");
        notifications::property(n, key).cloned()
    };
    let carried = app_notes
        .of(&notifications::STACK_SLOTS_PROMOTED_FULLY)
        .next()
        .expect("the summary project's note");
    assert_eq!(notifications::property_u64(carried, "callInput"), Some(1));
    assert_eq!(
        carried.message.arguments,
        Some(vec!["f".to_string(), "call input".to_string()])
    );
    assert_eq!(
        origin(&notifications::STACK_SLOTS_PROMOTED_FULLY, "summaryProject"),
        Some(serde_json::json!("notes_sp"))
    );
    assert_eq!(
        origin(&notifications::MERGED_CLASSES_SPLIT, "import"),
        Some(serde_json::json!("notes_app"))
    );

    let sarif = store_dir().join("notes_app.sarif");
    crate::common::query(&app, &[], &sarif, None).expect("querying");
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&sarif).expect("reading sarif"))
            .expect("parsing sarif");
    let run = &doc["runs"][0];
    let warnings: Vec<&str> = run["invocations"][0]["toolExecutionNotifications"]
        .as_array()
        .expect("toolExecutionNotifications")
        .iter()
        .filter(|n| n["descriptor"]["id"] == notifications::STACK_SLOTS_PROMOTED_FULLY.id)
        .map(|n| {
            assert_eq!(n["level"], "warning");
            n["message"]["text"].as_str().expect("message text")
        })
        .collect();
    assert_eq!(warnings, [note]);
    let declared: Vec<&str> = run["tool"]["driver"]["notifications"]
        .as_array()
        .expect("driver notifications")
        .iter()
        .map(|d| d["id"].as_str().expect("descriptor id"))
        .collect();
    for id in [
        notifications::STACK_SLOTS_PROMOTED_FULLY.id,
        notifications::MERGED_CLASSES_SPLIT.id,
    ] {
        assert_eq!(
            declared.iter().filter(|d| **d == id).count(),
            1,
            "{id} is declared once"
        );
    }

    cli::index(&app, &[], &[], false, cli::IndexOptions::default()).expect("reindexing app");
    assert_eq!(
        texts(&Notifications::load(&app_index).expect("reading app notes")),
        [from_import]
    );
}

/// The calls that are zero assignments (S10 of `docs/ir.md`): an indirect call no target
/// reaches and a call to a function with neither a body nor a model are each reported in the
/// index's `notifications.sarif`, and the query carries both into its SARIF. The call without a
/// body names the caller with the smallest name as its example, and the indirect call the
/// smallest callee path, under every engine.
#[test]
fn zero_assignment_calls_are_reported() {
    use ctadl_ascent::index_engine::{Parallelism, Storage};
    use ctadl_import::notifications::{self, Notifications};

    import_lua(
        "zero_calls",
        "local t = {}\nlocal f = t.k\nlocal g = t.j\ng(io.read())\nf(io.read())\n\
         local function zz() print(1) end\nlocal function aa() print(2) end\nzz()\naa()\n",
    );
    let project = AnalysisProject::try_create("zero_calls", &["zero_calls"], SubImports::All)
        .expect("project");
    let notes = || Notifications::load(project.index_path().expect("index path")).expect("notes");
    // `zz` calls `print` before `aa` does, and the call through `%L4_1` comes before the one
    // through `%L2_1`, so neither example is the first met.
    for parallelism in [Parallelism::Serial, Parallelism::from_jobs(4)] {
        for storage in [Storage::Memory, Storage::Lsm] {
            let options = cli::IndexOptions {
                parallelism,
                storage,
                ..Default::default()
            };
            cli::index(&project, &[], &[], false, options).expect("indexing");
            let args = |descriptor| {
                notes()
                    .of(descriptor)
                    .map(|n| n.message.arguments.clone())
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                args(&notifications::UNRESOLVED_INDIRECT_CALL),
                [Some(vec![
                    "zero_calls.%chunk".into(),
                    "2".into(),
                    "%L2_1".into()
                ])],
                "{parallelism} {storage:?}"
            );
            assert_eq!(
                args(&notifications::CALL_WITHOUT_BODY),
                [Some(vec![
                    "print".into(),
                    "2".into(),
                    "zero_calls.aa".into()
                ])],
                "{parallelism} {storage:?}"
            );
        }
    }
    let notes = notes();
    for descriptor in [
        &notifications::UNRESOLVED_INDIRECT_CALL,
        &notifications::CALL_WITHOUT_BODY,
    ] {
        assert!(
            notes.of(descriptor).next().is_some(),
            "{} in notifications.sarif: {:?}",
            descriptor.id,
            notes.notifications()
        );
    }

    let sarif = store_dir().join("zero_calls.sarif");
    crate::common::query(&project, &[], &sarif, None).expect("querying");
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&sarif).expect("reading sarif"))
            .expect("parsing sarif");
    let ids: Vec<&str> = doc["runs"][0]["invocations"][0]["toolExecutionNotifications"]
        .as_array()
        .expect("toolExecutionNotifications")
        .iter()
        .filter_map(|n| n["descriptor"]["id"].as_str())
        .collect();
    for id in [
        notifications::UNRESOLVED_INDIRECT_CALL.id,
        notifications::CALL_WITHOUT_BODY.id,
    ] {
        assert!(ids.contains(&id), "{id} in the query's SARIF: {ids:?}");
    }
}

/// An index stopped before its fixpoint says so in its `notifications.sarif` and names the
/// function that holds most of its `locals` rows, with the model line that skips it; the query
/// carries both into its SARIF. Indexed again with that line, the fixpoint is reached and
/// neither is reported. `force_partial` makes the stop, which a program this small never
/// reaches by time, and stands in for the million-row floor.
#[test]
fn heavy_function_is_reported_and_its_model_line_skips_it() {
    use ctadl_import::notifications::{self, Notifications};

    import_lua(
        "heavy_fn",
        "local function heavy(a, b, c)\n  local t = {}\n  t.x = a\n  t.y = b\n  t.z = c\n  \
         local u = {p = t, q = t.x, r = t.y}\n  local v = {s = u, w = u.p, k = u.q}\n  \
         local w = {m = v, n = v.s, o = v.w}\n  return w, v, u, t\nend\n\
         local function light(x) return x end\n\
         print(heavy(io.read(), io.read(), io.read()))\nprint(light(1))\n",
    );
    let project =
        AnalysisProject::try_create("heavy_fn", &["heavy_fn"], SubImports::All).expect("project");
    let notes = || Notifications::load(project.index_path().expect("index path")).expect("notes");
    let reached_fixpoint = || {
        project
            .index_config()
            .and_then(|c| c.engine)
            .expect("index record with an engine")
            .reached_fixpoint
    };
    let options = cli::IndexOptions {
        force_partial: Some(1),
        ..Default::default()
    };
    cli::index(&project, &[], &[], false, options).expect("indexing");
    let stopped = notes();
    let stop: Vec<_> = stopped.of(&notifications::INDEX_STOPPED).collect();
    assert_eq!(stop.len(), 1, "{:?}", stopped.notifications());
    assert_eq!(stop[0].level, Some(serde_json::json!("warning")));
    let props = &stop[0]
        .properties
        .as_ref()
        .expect("properties")
        .additional_properties;
    assert_eq!(props["stopReason"], "timeout");
    assert_eq!(props["timeoutSecs"], 0);
    let heavy: Vec<_> = stopped.of(&notifications::HEAVY_FUNCTION).collect();
    assert_eq!(heavy.len(), 1, "{:?}", stopped.notifications());
    let props = &heavy[0]
        .properties
        .as_ref()
        .expect("properties")
        .additional_properties;
    assert_eq!(props["function"], "heavy_fn.heavy");
    assert_eq!(props["relation"], "locals");
    let model = props["model"].as_str().expect("model").to_string();
    assert_eq!(model, r#"skip_analysis("heavy_fn.heavy");"#);
    assert!(!reached_fixpoint(), "the record says the run stopped");

    let sarif = store_dir().join("heavy_fn.sarif");
    crate::common::query(&project, &[], &sarif, None).expect("querying");
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&sarif).expect("reading sarif"))
            .expect("parsing sarif");
    let ids: Vec<&str> = doc["runs"][0]["invocations"][0]["toolExecutionNotifications"]
        .as_array()
        .expect("toolExecutionNotifications")
        .iter()
        .filter_map(|n| n["descriptor"]["id"].as_str())
        .collect();
    for id in [
        notifications::INDEX_STOPPED.id,
        notifications::HEAVY_FUNCTION.id,
    ] {
        assert!(ids.contains(&id), "{id} in the query's SARIF: {ids:?}");
    }

    let models = store_dir().join("heavy_fn.ctadl");
    std::fs::write(&models, &model).expect("writing the model file");
    cli::index(
        &project,
        &[],
        &[models],
        false,
        cli::IndexOptions::default(),
    )
    .expect("indexing with the model line");
    let skipped = notes();
    for descriptor in [
        &notifications::INDEX_STOPPED,
        &notifications::HEAVY_FUNCTION,
    ] {
        assert!(
            skipped.of(descriptor).next().is_none(),
            "{}: {:?}",
            descriptor.id,
            skipped.notifications()
        );
    }
    assert!(reached_fixpoint());
}
