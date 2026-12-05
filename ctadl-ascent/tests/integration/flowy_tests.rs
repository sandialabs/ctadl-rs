use anyhow::Context;

use ctadl_ascent::codegen::flowy;
use ctadl_ascent::index_engine::{ContextJoin, HybridContext, IndexConfig};

/// The configurations every fixture must pass under: the three context joins compute one
/// fixpoint, so a fixture that passes under one must pass under all. `CTADL_TEST_HYBRID_CONTEXT`
/// (e.g. `collapse`, `bounded:2`) swaps in a coarser hybrid context for all of them, to see
/// which fixtures a precision trade-off breaks; it is not set in CI.
fn configs() -> Vec<IndexConfig> {
    let hybrid_context = std::env::var("CTADL_TEST_HYBRID_CONTEXT")
        .ok()
        .map(|s| {
            s.parse::<HybridContext>()
                .expect("CTADL_TEST_HYBRID_CONTEXT")
        })
        .unwrap_or_default();
    [ContextJoin::Sets, ContextJoin::Scan, ContextJoin::Unfold]
        .into_iter()
        .map(|context_join| IndexConfig {
            hybrid_context,
            context_join,
            ..IndexConfig::default()
        })
        .collect()
}

/// Indexes a .tnt file and ensures the summary requirements are met.
///
/// A sibling `<stem>.models.jsonl` or `<stem>.models.ctadl` is loaded as if passed to
/// `ctadl index --models`. That is how a `.tnt` fixture pins what a *model port* means: flowy
/// needs no toolchain, gets no default models of its own, and its `where summaries [...]` clause
/// asserts on the index summary relation directly — so a fixture can say where taint lands, not
/// merely whether one fixed probe fires.
///
/// Both extensions are picked up, so a fixture can be written in either format.
fn tnt_test<P: AsRef<std::path::Path>>(filename: P) -> anyhow::Result<()> {
    let filename = filename.as_ref();
    let models: Vec<std::path::PathBuf> = vec![
        filename.with_extension("models.jsonl"),
        filename.with_extension("models.ctadl"),
    ]
    .into_iter()
    .filter(|p| p.exists())
    .collect();
    tnt_test_with(filename, &models)
}

/// [`tnt_test`] with the model files given.
fn tnt_test_with(filename: &std::path::Path, models: &[std::path::PathBuf]) -> anyhow::Result<()> {
    for config in configs() {
        flowy::check_with_config(filename, None, models, config.clone())
            .map(|_| ())
            .with_context(|| {
                format!(
            "Running test {} under {:?}. The per-check failures are logged at `warn`, and this test binary prints no log, so run the case on its own to see them: 'RUST_LOG=warn cargo run -p ctadl-ascent --example flowy -- {}'",
            filename.display(),
            config,
            filename.display()
        )
            })?;
    }
    Ok(())
}

/// Fixtures the engine cannot satisfy yet.
///
/// `substitute_prefix_demo.tnt` demonstrates offset-arithmetic path substitution through a
/// field-to-field copy (`result.c.[10] = p_val.a.[60]`). Field reads lower to `Load`
/// instructions, so the copy is `t = load p_val.a.[60]; store result.c.[10] := t`, and the
/// intermediate taint path produced by the offset arithmetic (`.[40]...` = `[100]-[60]`) is not
/// a syntactic program path, so the `paths` gate stops it. Widening the gate to admit
/// arithmetic-derived paths would let the path set grow without bound; covering this case needs
/// an analysis that reasons about heap objects instead of syntactic path composition.
///
/// `path_composition_store.tnt` and `alias_cycle.tnt` reproduce two misses `cil:taint` accepts as
/// known: a path built by storing an object whose own field was stored, which no statement
/// spells and so the index does not admit; and a cycle through a field, which the aliasing rule
/// does not summarize. Each file says what it should derive. Restore them when the engine does.
fn is_known_limitation(path: &std::path::Path) -> bool {
    matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some(
            "substitute_prefix_demo.tnt"
                | "path_composition_store.tnt"
                | "alias_cycle.tnt"
                // red: phase 7
                | "sanitizer_cut.tnt"
        )
    )
}

// Parse index files and discharge the assertions.
#[test]
fn all_flowy_tests() -> anyhow::Result<()> {
    use std::{fs, path};
    let dir_path: path::PathBuf = [env!("CARGO_MANIFEST_DIR"), "tests", "tnt"]
        .iter()
        .collect();
    match fs::read_dir(&dir_path) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                // Check if the file has a .tnt extension
                if path.extension().and_then(|s| s.to_str()) == Some("tnt") {
                    if is_known_limitation(&path) {
                        eprintln!("SKIP (known limitation): {}", path.display());
                        continue;
                    }
                    tnt_test(&path)?;
                }
            }
        }
        Err(_) => panic!("Could not read test dir: {:?}", dir_path),
    }
    Ok(())
}

/// Every fixture with a JSON model file passes with what `ctadl migrate-models` makes of it in
/// its place, so the JSON file and its migration reach the same summaries through the real
/// index pipeline. `port_bare_portcullis.tnt` is the hand-written twin of one of these; this
/// covers the rest without a second copy of each.
#[test]
fn every_json_fixture_passes_as_its_migration() -> anyhow::Result<()> {
    let dir: std::path::PathBuf = [env!("CARGO_MANIFEST_DIR"), "tests", "tnt"]
        .iter()
        .collect();
    let out = tempfile::tempdir()?;
    let mut checked = 0;
    for entry in std::fs::read_dir(&dir)?.flatten() {
        let path = entry.path();
        let json = path.with_extension("models.jsonl");
        if path.extension().and_then(|s| s.to_str()) != Some("tnt")
            || is_known_limitation(&path)
            || !json.exists()
        {
            continue;
        }
        let (text, _) = ctadl_ascent::models::portcullis::migrate::migrate_file(&json, None)?;
        let migrated = out
            .path()
            .join(json.with_extension("ctadl").file_name().unwrap());
        std::fs::write(&migrated, text)?;
        tnt_test_with(&path, &[migrated])?;
        checked += 1;
    }
    assert!(checked > 0, "no fixture has a JSON model file");
    Ok(())
}

/// The ```` ```flowy ```` blocks of `docs/flowy.md`, each with the line it starts on.
fn doc_examples(doc: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut block: Option<(usize, String)> = None;
    for (i, line) in doc.lines().enumerate() {
        match &mut block {
            None if line.trim() == "```flowy" => block = Some((i + 1, String::new())),
            None => {}
            Some(_) if line.trim() == "```" => out.extend(block.take()),
            Some((_, text)) => {
                text.push_str(line);
                text.push('\n');
            }
        }
    }
    assert!(block.is_none(), "docs/flowy.md ends inside a flowy block");
    out
}

/// The examples of `docs/flowy.md` hold, as its F17 says.
#[test]
fn doc_examples_hold() -> anyhow::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let doc = std::fs::read_to_string(root.join("docs/flowy.md"))?;
    let examples = doc_examples(&doc);
    assert!(!examples.is_empty(), "docs/flowy.md has no flowy blocks");
    let out = tempfile::tempdir()?;
    let mut failed = Vec::new();
    for (line, text) in examples {
        let at = format!("docs/flowy.md:{line}");
        let Some(fixture) = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("// fixture:"))
        else {
            failed.push(format!("{at}: no `// fixture:` line"));
            continue;
        };
        let fixture = fixture.trim();
        let fixture = fixture.split_once(':').map_or(fixture, |(path, _)| path);
        if !root.join(fixture).exists() {
            failed.push(format!("{at}: the fixture {fixture} does not exist"));
        }
        if let Some(want) = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("// expect-error:"))
        {
            match ctadl_flowy::compile_program_contents(&at, &text) {
                Ok(_) => failed.push(format!("{at}: compiles, but should not")),
                Err(e) if !e.to_string().contains(want.trim()) => failed.push(format!(
                    "{at}: the error `{e}` does not say `{}`",
                    want.trim()
                )),
                Err(_) => {}
            }
            continue;
        }
        let file = out.path().join(format!("flowy_md_{line}.tnt"));
        std::fs::write(&file, &text)?;
        if !text.contains(ctadl_flowy::PROGRAM_SEPARATOR)
            && let Err(e) = tnt_test_with(&file, &[])
        {
            failed.push(format!("{at}: {e:#}"));
        }
        let reference = crate::common::reference_observable(&file);
        let engines = flowy::engine_observable(&file, IndexConfig::default())?;
        let on_own_source = crate::common::sinks_on_own_source(&file);
        for program in ctadl_flowy::compile_programs(&file)? {
            for sink in program.named_sinks() {
                let name = format!("{}: {}", sink.function, sink.name);
                let observation = format!("{name} <- {}", sink.endpoint.label);
                for (side, observable) in [("reference", &reference), ("engines", &engines)] {
                    if side == "reference" && on_own_source.contains(&name) {
                        continue;
                    }
                    if observable.contains(&observation) != sink.present {
                        failed.push(format!(
                            "{at}: on the {side}, {} {} reached",
                            sink.name,
                            if sink.present { "is not" } else { "is" }
                        ));
                    }
                }
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    Ok(())
}
