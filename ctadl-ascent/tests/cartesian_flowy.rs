//! The programs of `tests/tnt/cartesian/`, indexed in [`CondMode::Cartesian`]: each `sink` must be
//! reached and each `errsink` must not.
//!
//! Its own test binary, of Cartesian runs only: the mode is process-wide, so a Cartesian run
//! beside the DNF runs of another test would change the mode under them. `all_flowy_tests` and the reference parity
//! read `tests/tnt/` without recursing, so they never run these programs in DNF.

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

/// The repro of a flow that holds only under the caller's choice of function pointer, and the
/// same choice made one call up, from `tests/tnt/conditional/`, in Cartesian mode: its coarser
/// conditions must still give every flow DNF mode finds. They move to `tests/tnt/cartesian/`
/// when the query honours the index's conditions, and this test goes.
#[test]
#[ignore = "red: phase 9"]
fn cartesian_conditional_programs() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tnt/conditional");
    let failed: Vec<String> = [
        "funcptr_callee_local_sink.tnt",
        "funcptr_callee_local_sink_one_up.tnt",
    ]
    .iter()
    .flat_map(|name| common::named_sink_failures(&dir.join(name), CondMode::Cartesian))
    .collect();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
