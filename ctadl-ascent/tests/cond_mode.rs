//! `IndexConfig::cond_mode` reaches the simple engine's process-wide condition mode.
//!
//! Its own test binary: the mode is process-wide, and a Cartesian run among the other
//! integration tests would change the mode under their DNF runs.

use ctadl_ascent::index_engine::{CondMode, IndexConfig, IndexFacts, taint_index_with_config};
use ctadl_index_simple::cond;

#[test]
fn the_index_runs_in_the_mode_it_is_given() {
    for (m, want) in [
        (CondMode::Cartesian, cond::CondMode::Cartesian),
        (CondMode::Dnf, cond::CondMode::Dnf),
    ] {
        let config = IndexConfig {
            cond_mode: m,
            ..IndexConfig::default()
        };
        let result = taint_index_with_config(IndexFacts::default(), config, None);
        assert_eq!(cond::mode(), want);
        assert_eq!(result.stats.profile.conds, m);
    }
}
