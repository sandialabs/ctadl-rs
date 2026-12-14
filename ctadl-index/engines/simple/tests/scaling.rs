//! Complexity regression guards for the conditional design.
//!
//! `examples/scaling.rs` prints the full tables; this file pins the shapes a
//! rule edit must not change silently.

use std::collections::{BTreeMap, BTreeSet};

use ctadl_index_simple::access_path::Show;
use ctadl_index_simple::analysis::run_hybrid;
use ctadl_index_simple::families::*;
use ctadl_index_simple::ir::Program;
use ctadl_index_simple::names;

fn sizes(prog: &Program) -> BTreeMap<String, usize> {
    run_hybrid(prog)
        .relation_sizes_summary()
        .lines()
        .filter_map(|line| {
            let (name, rest) = line.split_once(" size: ")?;
            Some((name.trim().to_string(), rest.trim().parse().ok()?))
        })
        .collect()
}

const WATCHED: &[&str] = &[
    "edge", "points", "pub_edge", "raw", "resolve", "demand", "witness",
];

/// Every watched relation grows by the same amount per level: linear in `d`.
fn assert_linear(family: &str, rows: &[BTreeMap<String, usize>]) {
    for rel in WATCHED {
        let ys: Vec<usize> = rows.iter().map(|m| m[*rel]).collect();
        let steps: BTreeSet<isize> = ys
            .windows(2)
            .map(|w| w[1] as isize - w[0] as isize)
            .collect();
        assert!(steps.len() == 1, "{family}: {rel} is not linear: {ys:?}");
    }
}

/// The call-string design's `pending` was exactly `3·2^d − 1` here: every
/// level calls the one below from two callsites. Nothing is keyed on a call
/// string any more, so every relation grows by a constant per level, and with
/// no k-limit.
#[test]
#[ignore = "red: phase 13"]
fn branching_is_linear_in_depth() {
    let rows: Vec<_> = (1..=10).map(|d| sizes(&branching(d, 2))).collect();
    assert_linear("branching", &rows);
    assert!(rows.iter().all(|m| m["resolve"] == 1 && m["witness"] == 1));
}

/// Fifty implementations, one witnessed: only that one is ever decided,
/// at any depth, and nothing scales with the CHA width.
#[test]
#[ignore = "red: phase 13"]
fn fanout_materializes_only_the_witnessed_target() {
    let rows: Vec<_> = (1..=8).map(|d| sizes(&fanout(d, 50))).collect();
    assert_linear("fanout", &rows);
    for m in &rows {
        assert_eq!(m["resolve"], 1);
        assert_eq!(m["witness"], 1);
    }
    // And the CHA width does not show up anywhere but in the
    // implementations' own bodies.
    let narrow = sizes(&fanout(8, 2));
    let wide = sizes(&fanout(8, 50));
    for rel in ["pub_edge", "raw", "resolve", "demand", "witness"] {
        assert_eq!(narrow[rel], wide[rel], "{rel} depends on the CHA width");
    }
}

/// The answer is the precise one: `C0.poly` is the identity, so the entry's
/// result is exactly its own argument.
#[test]
#[ignore = "red: phase 13"]
fn fanout_and_branching_answer_precisely() {
    for prog in [fanout(6, 50), branching(6, 2)] {
        let h = run_hybrid(&prog);
        let res: BTreeSet<String> = h
            .points_to(&names::proc_("Entry"), "res")
            .iter()
            .map(|v| v.show(names::cx(names::proc_("Entry"))).to_string())
            .collect();
        assert_eq!(res, BTreeSet::from(["{lfirst}".to_string()]));
    }
}
