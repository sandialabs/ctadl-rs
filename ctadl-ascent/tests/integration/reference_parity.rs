//! The engines measured against the reference implementation of the IR's semantics (`docs/ir.md`).
//!
//! For every program of the semantics corpus (`frontends/ctadl-flowy/tests/semantics`) and
//! every `.tnt` program, this computes the observable twice, once with the index and the query
//! and once with `ctadl_ir::semantics`, each sink restricted to its own label, and diffs them.
//! It diffs the flows of the `summaries` entries the same way, the index's summaries against the
//! reference's, whatever each entry requires; the reference leaves out deep entries and those
//! with a return source. Every difference must be a row of the approximations register
//! (`docs/limitations.md`), and the program that shows it says so on a line
//!
//! ```text
//! // parity: <row> <adds|loses>: <function>: <sink> <- <label>
//! // parity: <row> <adds|loses>: <function>: <dest> <- <source>
//! ```
//!
//! naming the row and the observation, a summary flow by its ports as the entry writes them. A difference with no such line is a bug in the engines
//! or the reference, and so is a line no difference matches. A `.tnt` program with a sibling
//! model file is not compared: models are applied by the engines and not by the reference. A sink
//! that a source of its own label is on is left out of both sides
//! ([`without_sinks_on_own_source`]).

use std::path::{Path, PathBuf};

use ctadl_ascent::codegen::flowy::{
    Direction, ROWS, engine_run, flowy_index_facts, reference_run,
    without_sinks_on_own_source,
};
use ctadl_ascent::index_engine::{IndexConfig, taint_index_with_config};

fn corpus() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for (dir, ext) in [
        (
            root.join("../frontends/ctadl-flowy/tests/semantics"),
            "flowy",
        ),
        (root.join("tests/tnt"), "tnt"),
    ] {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let p = entry.unwrap().path();
            if p.extension().is_some_and(|e| e == ext) {
                files.push(p);
            }
        }
    }
    files.sort();
    files
}

/// The `// parity:` lines of a program: `(row, direction, observation)`.
fn declared(text: &str) -> Vec<(String, Direction, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("// parity:") else {
            continue;
        };
        let (head, observation) = rest
            .split_once(": ")
            .unwrap_or_else(|| panic!("malformed parity line: {line}"));
        let head = head.trim();
        let (row, direction) = if let Some(row) = head.strip_suffix(" adds") {
            (row, Direction::Adds)
        } else if let Some(row) = head.strip_suffix(" loses") {
            (row, Direction::Loses)
        } else {
            panic!("a parity line says `adds` or `loses`: {line}")
        };
        out.push((row.to_string(), direction, observation.trim().to_string()));
    }
    out
}

/// What is wrong with one program, empty when nothing is: its index run must reach its fixpoint
/// with a non-empty admissible set, the one indexing its [`flowy_index_facts`] gives; and,
/// unless it has models, its differences from the reference must be the declared ones.
fn check(file: &Path, has_models: bool) -> Vec<String> {
    let text = std::fs::read_to_string(file).unwrap();
    // A program that must not compile has no observable.
    if text.contains("// expect-error:") {
        return Vec::new();
    }
    let programs = match ctadl_flowy::compile_programs(file) {
        Ok(p) => p,
        Err(e) => return vec![format!("does not compile: {e:#}")],
    };
    let run = match engine_run(file, IndexConfig::default()) {
        Ok(run) => run,
        Err(e) => return vec![format!("the engines failed: {e:#}")],
    };
    let mut out = Vec::new();
    if let Some(stop) = run.stop_reason {
        out.push(format!("the index stopped short of its fixpoint: {stop:?}"));
    }
    if run.admissible.is_empty() {
        out.push("the index ran with no admissible path".to_string());
    }
    let (facts, source_info) = flowy_index_facts(&programs);
    let mut indexed =
        taint_index_with_config(facts, IndexConfig::default(), Some(&source_info.sites)).paths;
    let mut admissible = run.admissible;
    indexed.sort();
    admissible.sort();
    if indexed != admissible {
        out.push(format!(
            "indexing flowy_index_facts gives the admissible set {indexed:?}, not {admissible:?}"
        ));
    }
    if has_models {
        return out;
    }
    let (reference, reference_summaries) = reference_run(&programs);
    let mut engine = without_sinks_on_own_source(&programs, &run.observable);
    engine.extend(run.summaries);
    let mut reference = without_sinks_on_own_source(&programs, &reference);
    reference.extend(reference_summaries);
    let mut diffs: Vec<(Direction, String)> = engine
        .difference(&reference)
        .map(|o| (Direction::Adds, o.clone()))
        .collect();
    diffs.extend(
        reference
            .difference(&engine)
            .map(|o| (Direction::Loses, o.clone())),
    );
    let declared = declared(&text);
    for (row, direction, _) in &declared {
        if !ROWS.contains(&(row.as_str(), *direction)) {
            out.push(format!(
                "`{row}` {direction:?} is not a row of the approximations register"
            ));
        }
    }
    for (direction, observation) in &diffs {
        if !declared
            .iter()
            .any(|(_, d, o)| d == direction && o == observation)
        {
            out.push(format!(
                "unexplained difference: the engines {} `{observation}`",
                match direction {
                    Direction::Adds => "add",
                    Direction::Loses => "lose",
                }
            ));
        }
    }
    for (row, direction, observation) in &declared {
        if !diffs
            .iter()
            .any(|(d, o)| d == direction && o == observation)
        {
            out.push(format!(
                "`{row}` is declared to explain `{observation}`, which is no difference"
            ));
        }
    }
    out
}

#[test]
fn engines_match_the_reference_up_to_the_register() {
    let mut failed = Vec::new();
    for file in corpus() {
        let has_models = ["models.jsonl", "models.ctadl"]
            .iter()
            .any(|ext| file.with_extension(ext).exists());
        let failures = check(&file, has_models);
        if !failures.is_empty() {
            failed.push(format!("{}:\n  {}", file.display(), failures.join("\n  ")));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// Every register row a differential pass (`ctadl_ir::ssa::differential_passes`) names is a row
/// of [`ROWS`].
#[test]
fn differential_pass_rows_are_register_rows() {
    for pass in ctadl_ir::ssa::differential_passes() {
        for row in pass.rows {
            assert!(
                ROWS.iter().any(|(name, _)| name == row),
                "{}: `{row}` is not a row of the register",
                pass.name
            );
        }
    }
}
