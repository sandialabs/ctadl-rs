//! The check of the test binaries that index `.tnt` programs of their own subdirectory of
//! `tests/tnt/`, which `all_flowy_tests` and the reference parity do not read.

use std::path::{Path, PathBuf};

use ctadl_ascent::codegen::flowy::engine_observable;
use ctadl_ascent::index_engine::{CondMode, IndexConfig};

/// The `.tnt` files of `tests/tnt/<dir>`, sorted; at least one.
pub fn tnt_files(dir: &str) -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/tnt")
        .join(dir);
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "tnt"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no programs in {}", dir.display());
    files
}

/// The failures of `file`, indexed in `cond_mode`: each `sink` must be reached and each `errsink`
/// must not. Prints how many of its checks passed and failed.
pub fn named_sink_failures(file: &Path, cond_mode: CondMode) -> Vec<String> {
    let config = IndexConfig {
        cond_mode,
        ..IndexConfig::default()
    };
    let observable = engine_observable(file, config).unwrap();
    let mut passed = 0;
    let mut failed = Vec::new();
    for program in ctadl_flowy::compile_programs(file).unwrap() {
        for sink in program.named_sinks() {
            let observation = format!(
                "{}: {} <- {}",
                sink.function, sink.name, sink.endpoint.label
            );
            if observable.contains(&observation) == sink.present {
                passed += 1;
            } else {
                failed.push(format!(
                    "{}: {observation} {} reached",
                    file.display(),
                    if sink.present { "is not" } else { "is" }
                ));
            }
        }
    }
    println!(
        "{}: {passed} checks passed, {} failed",
        file.display(),
        failed.len()
    );
    failed
}
