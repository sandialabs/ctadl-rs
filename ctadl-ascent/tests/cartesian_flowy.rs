//! The programs of `tests/tnt/cartesian/`, indexed in [`CondMode::Cartesian`]: each `sink` must be
//! reached and each `errsink` must not.
//!
//! Its own test binary, of Cartesian runs only: the mode is process-wide, so a Cartesian run
//! beside the DNF runs of another test would change the mode under them. `all_flowy_tests` and
//! the reference parity read `tests/tnt/` without recursing, so they never run these programs
//! in DNF.

mod common;

use ctadl_ascent::index_engine::CondMode;

#[test]
fn cartesian_programs_reach_their_sinks() {
    let failed: Vec<String> = common::tnt_files("cartesian")
        .iter()
        .flat_map(|file| common::named_sink_failures(file, CondMode::Cartesian))
        .collect();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
