//! The fixpoint interns nothing: every path a rule derives is found by lookup (the prefix
//! helpers) or is the member the path set returns, so the lookups that skip a key never
//! interned are exact.
//!
//! The interners are process-wide, so this is the only test in its binary.

use ctadl_index::index_engine::profile::MemoryProfile;
use ctadl_index_simple::analysis::HybridAnalysis;
use ctadl_index_simple::cond::{CondMode, set_mode};
use ctadl_index_simple::{families, figure1, figure5};

/// Runs `h`, and fails if the run interned a path, string, type or signature.
fn assert_run_interns_nothing(name: &str, mut h: HybridAnalysis) {
    let before = MemoryProfile::frozen_interner_entries();
    h.run();
    h.collect_lat_rows();
    let after = MemoryProfile::frozen_interner_entries();
    assert_eq!(before, after, "{name}: the fixpoint interned");
}

#[test]
fn the_fixpoint_interns_nothing() {
    set_mode(CondMode::Dnf);
    for (name, prog) in [
        ("figure1", figure1::program()),
        ("figure5", figure5::program()),
        ("chain", families::chain(4, 3)),
        ("fields_chain", families::fields_chain(4)),
    ] {
        assert_run_interns_nothing(name, HybridAnalysis::for_program(&prog));
    }
}
