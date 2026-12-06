//! The IR does not depend on CPython's string-hash seed.
//!
//! CPython iterates a `frozenset` of strings in an order that depends on the
//! per-process hash seed, so a reader that kept that order would give different
//! IR on every run. The test imports the same program in child processes of this
//! test binary, each under its own `PYTHONHASHSEED`, and asserts that they all
//! print the same program.

use std::path::PathBuf;
use std::process::Command;

/// Set in a child: where to write the printed program.
const OUT_ENV: &str = "CTADL_TEST_HASH_SEED_OUT";

/// `x in {...}` with constant strings compiles to a `frozenset` constant, and so
/// does a set display of them (`BUILD_SET` then `SET_UPDATE`).
const PROGRAM: &str = "def check(x):
    if x in {'alpha', 'beta', 'gamma', 'delta', 'epsilon', 'zeta', 'eta', 'theta'}:
        return x
    return {'iota', 'kappa', 'lambda', 'mu', 'nu', 'xi', 'omicron', 'pi'}
";

#[test]
fn ir_does_not_depend_on_string_hash_seed() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("sets.py");
    std::fs::write(&source, PROGRAM).unwrap();

    if let Some(out) = std::env::var_os(OUT_ENV) {
        let info = ctadl_python::import_python(&source).unwrap();
        std::fs::write(out, info.program.to_string()).unwrap();
        return;
    }

    let programs: Vec<(u32, String)> = (0..8)
        .map(|seed| {
            let out: PathBuf = dir.path().join(format!("program-{seed}.txt"));
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "ir_does_not_depend_on_string_hash_seed"])
                .env("PYTHONHASHSEED", seed.to_string())
                .env(OUT_ENV, &out)
                .status()
                .unwrap();
            assert!(status.success(), "child with PYTHONHASHSEED={seed} failed");
            (seed, std::fs::read_to_string(&out).unwrap())
        })
        .collect();
    let (_, first) = &programs[0];
    assert!(first.contains("alpha"), "the set constant is missing:\n{first}");
    for (seed, program) in &programs[1..] {
        assert_eq!(program, first, "PYTHONHASHSEED={seed} gave a different program");
    }
}
