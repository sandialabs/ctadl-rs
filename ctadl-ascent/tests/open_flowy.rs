//! The programs of `tests/tnt/open/`, indexed in DNF mode: each `sink` must be reached and each
//! `errsink` must not.
//!
//! Each starts mid-program, a path whose conditions no caller meets: the query reports it while
//! the conditions stay open, and the reference interpreter, which runs only the contexts the
//! program has, does not. So these programs are outside the reference parity, which, like
//! `all_flowy_tests`, reads `tests/tnt/` without recursing; they get their own binary to say so.

mod common;

use ctadl_ascent::index_engine::CondMode;

#[test]
#[ignore = "red: phase 9"]
fn open_programs_reach_their_sinks() {
    let failed: Vec<String> = common::tnt_files("open")
        .iter()
        .flat_map(|file| common::named_sink_failures(file, CondMode::Dnf))
        .collect();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
