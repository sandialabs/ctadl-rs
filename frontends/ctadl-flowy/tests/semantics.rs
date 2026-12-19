//! The rule-by-rule corpus of the IR's semantics (`docs/ir.md`), run on the reference
//! implementation, `ctadl_ir::semantics`.
//!
//! Each `tests/semantics/*.flowy` program pins one rule of `docs/ir.md`. Its `sink(x, L)` calls
//! assert that label `L` reaches `x`, its `errsink(x, L)` calls that it does not, and a trailing
//! block of `// expect: <function>: <sink> <- <label>` lines (or `// expect: none`) lists every
//! sink its own taint label reaches; another label at a sink is ruled out by an `errsink` of that
//! label, not listed. A sink is named by its
//! call as written, `sink(q, X)`, with `#k` after it when its function has several calls of that
//! text ([`ctadl_flowy::NamedSink::name`]). A program whose text has a
//! `// expect-error: <text>` line must instead fail to compile with an error that says `<text>`.
//! A file of several programs separated by `// --- program ---` lines is the programs of one
//! project, evaluated together.

mod common;

use common::{corpus, evaluate_flowy, expected, expected_error};
use ctadl_ir::semantics::Config;

#[test]
fn corpus_matches_the_semantics() {
    let mut failed = Vec::new();
    for file in corpus() {
        let text = std::fs::read_to_string(&file).unwrap();
        if let Some(want) = expected_error(&text) {
            match ctadl_flowy::compile_program_contents(&file.to_string_lossy(), &text) {
                Ok(_) => failed.push(format!("{}: compiles, but should not", file.display())),
                Err(e) if !e.to_string().contains(want) => failed.push(format!(
                    "{}: the error `{e}` does not say `{want}`",
                    file.display()
                )),
                Err(_) => {}
            }
            continue;
        }
        let run = evaluate_flowy(&file, &text, &Config::default());
        let mut failures = run.assertion_failures();
        if std::env::var_os("SEMANTICS_PRINT").is_some() {
            eprintln!("== {}", file.display());
            for line in run.rendered() {
                eprintln!("// expect: {line}");
            }
        }
        if let Some(want) = expected(&text) {
            let got = run.rendered();
            if got != want {
                failures.push(format!(
                    "observable differs from the expect block:\n  expected {want:#?}\n  got {got:#?}"
                ));
            }
        }
        if !run.outcome.truncated.is_empty() {
            let bounds: Vec<String> = run
                .outcome
                .truncated
                .iter()
                .map(|b| b.to_string())
                .collect();
            failures.push(format!("truncated by: {}", bounds.join(", ")));
        }
        if !failures.is_empty() {
            failed.push(format!("{}:\n  {}", file.display(), failures.join("\n  ")));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
