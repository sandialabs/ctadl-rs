//! The admissible path set bounds the paths the analysis composes.

use ctadl_index_simple::access_path::PtVal;
use ctadl_index_simple::analysis::{run_hybrid, run_hybrid_with_paths};
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names;
use ctadl_index_simple::path_set::{PathCheck, PathSet};
use ctadl_ir::cir::PathSegment;

fn p(x: &str) -> Proc {
    names::proc_(x)
}

/// `walk(a) { W1: x = a; W2: x = x.next; return x; }`: a list walk. Read
/// flow-insensitively, `x ⊇ x.next` composes with itself under suffix
/// congruence into `x.next.next`, `x.next.next.next`, and so on, without end.
fn list_walk() -> Program {
    let mut prog = Program::default();
    prog.procedure = vec![(p("walk"),)];
    prog.entry = vec![(p("walk"),)];
    prog.formal = vec![(p("walk"), 0, names::var("a"))];
    prog.ret = vec![(p("walk"), 0, names::var("x"))];
    prog.in_proc = vec![
        (names::stmt("W1"), p("walk"), 0),
        (names::stmt("W2"), p("walk"), 1),
    ];
    prog.push_assign(names::stmt("W1"), "x", fields(&[]), "a", fields(&[])); // x = a
    prog.push_assign(names::stmt("W2"), "x", fields(&[]), "x", fields(&["next"])); // x = x.next
    prog
}

fn next(n: usize) -> Path {
    Path::from_accesses(vec![PathSegment::Field("next".into()); n])
}

fn max_suffix(h: &ctadl_index_simple::analysis::HybridAnalysis) -> usize {
    h.points()
        .iter()
        .flat_map(|(_, a, v, _)| {
            let b = match v {
                PtVal::Path(b) => b.accessors.len(),
                _ => 0,
            };
            [a.accessors.len(), b]
        })
        .max()
        .unwrap_or(0)
}

#[test]
#[ignore = "red: phase 13"]
fn the_default_set_stops_a_list_walk_at_two_accessors() {
    let h = run_hybrid(&list_walk());
    assert_eq!(
        max_suffix(&h),
        2,
        "default: single accessors and their pairs"
    );
    assert!(h.paths_rejected() > 0, "the walk tried to go deeper");
}

#[test]
#[ignore = "red: phase 13"]
fn a_supplied_set_admits_deeper_paths_and_no_others() {
    let paths = PathSet::from_suffixes([next(1), next(2), next(3)]);
    let h = run_hybrid_with_paths(&list_walk(), paths);
    assert_eq!(max_suffix(&h), 3);
    assert!(h.paths().contains(&next(3)));
    assert!(!h.paths().contains(&next(4)));
}

#[test]
#[ignore = "red: phase 13"]
fn the_program_s_own_accessors_are_always_admitted() {
    // An empty supplied set still admits `.next`, which the program itself
    // mentions; only composed paths are cut.
    let h = run_hybrid_with_paths(&list_walk(), PathSet::default());
    assert_eq!(max_suffix(&h), 1);
    assert!(h.paths().contains(&next(1)));
}

// An `assign` may name a multi-segment path on either side, and the
// store and congruence rules build `w.rest` for every proper suffix `rest`
// of a destination or source path. So the syntactic set holds every
// non-empty suffix of every assign path, and checking one is not a miss.
#[test]
#[ignore = "red: phase 13"]
fn every_suffix_of_an_assign_path_is_admitted() {
    let mut prog = Program::default();
    prog.procedure = vec![(p("q"),)];
    prog.in_proc = vec![(names::stmt("A1"), p("q"), 0)];
    let src: Path = Path::from_accesses([
        PathSegment::Field("a".into()),
        PathSegment::Index("0".into()),
    ]);
    prog.push_assign(names::stmt("A1"), "y", fields(&["f", "g", "h"]), "x", src); // y.f.g.h = x.a[0]

    let ps = PathSet::syntactic(&prog);
    let f = |names: &[&str]| fields(names);
    let suffixes = [
        f(&["f", "g", "h"]),
        f(&["g", "h"]),
        f(&["h"]),
        Path::from_accesses([
            PathSegment::Field("a".into()),
            PathSegment::Index("0".into()),
        ]),
        Path::from_accesses([PathSegment::Index("0".into())]),
    ];
    for s in &suffixes {
        assert!(
            ps.admits(s, None, &Path::EMPTY).is_some(),
            "{s:?} not admitted"
        );
    }
    assert_eq!(ps.rejected(), 0);

    // The analysis's own set includes them, even with nothing supplied.
    let h = ctadl_index_simple::analysis::HybridAnalysis::for_program_with_paths(
        &prog,
        PathSet::default(),
    );
    for s in &suffixes {
        assert!(h.paths().contains(s), "{s:?} not in the analysis's set");
    }
}

/// Every check is counted against the rule that made it, so the per-rule
/// counts add up to the totals: the list walk's rejections come from suffix
/// congruence, and a store through an alias of a formal is checked by the
/// store rule.
#[test]
#[ignore = "red: phase 13"]
fn every_check_is_counted_against_its_rule() {
    let mut prog = list_walk();
    // st(p, v) { t = p; t.f = v; }
    prog.procedure.push((p("st"),));
    prog.formal.push((p("st"), 0, names::var("p")));
    prog.formal.push((p("st"), 1, names::var("v")));
    prog.in_proc.push((names::stmt("S1"), p("st"), 0));
    prog.in_proc.push((names::stmt("S2"), p("st"), 1));
    prog.push_assign(names::stmt("S1"), "t", fields(&[]), "p", fields(&[])); // t = p
    prog.push_assign(names::stmt("S2"), "t", fields(&["f"]), "v", fields(&[])); // t.f = v
    let h = run_hybrid(&prog);

    let by = |r| h.paths_checks_by(r);
    let (checked, rejected) = PathCheck::ALL
        .iter()
        .map(|&r| by(r))
        .fold((0, 0), |(c, r), (c2, r2)| (c + c2, r + r2));
    assert_eq!((checked, rejected), (h.paths_checked(), h.paths_rejected()));
    assert!(
        by(PathCheck::Store).0 > 0,
        "the store rule checked t.f's target"
    );
    let congr = by(PathCheck::CongruenceDst).1 + by(PathCheck::CongruenceSrc).1;
    assert!(congr > 0, "the walk's rejections are congruence's");
}
