//! The programs of `tests/tnt/cartesian/`, indexed in [`CondMode::Cartesian`]: each `sink` must be
//! reached and each `errsink` must not.
//!
//! Its own test binary, with one test: the mode is process-wide, so a Cartesian run beside the DNF
//! runs of another test would change the mode under them. `all_flowy_tests` and the reference
//! parity read `tests/tnt/` without recursing, so they never run these programs in DNF.

use ctadl_ascent::codegen::flowy::engine_observable;
use ctadl_ascent::index_engine::{CondMode, IndexConfig};

#[test]
fn cartesian_programs_reach_their_sinks() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tnt/cartesian");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "tnt"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no programs in {}", dir.display());
    let mut failed = Vec::new();
    for file in &files {
        let config = IndexConfig {
            cond_mode: CondMode::Cartesian,
            ..IndexConfig::default()
        };
        let observable = engine_observable(file, config).unwrap();
        for program in ctadl_flowy::compile_programs(file).unwrap() {
            for sink in program.named_sinks() {
                let observation = format!(
                    "{}: {} <- {}",
                    sink.function, sink.name, sink.endpoint.label
                );
                if observable.contains(&observation) != sink.present {
                    failed.push(format!(
                        "{}: {observation} {} reached",
                        file.display(),
                        if sink.present { "is not" } else { "is" }
                    ));
                }
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
