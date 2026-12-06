//! `canon_runs`, `cmp_result`, `label_pairs`, and the order and canonical form of an end, with
//! `u32` atoms under `u32`'s usual order, for unverified callers, which cannot supply the ghost
//! atom order the generic forms take.
//!
//! `canon_runs_u32`'s output is sorted by exactly the order `cmp_result_u32` computes, so a
//! caller that hands both to `multiset_diff` meets its precondition.

use std::cmp::Ordering;

use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
use multiset_diff::sorted;
#[cfg(verus_keep_ghost)]
use order_laws::{computes, total_order};

use crate::canon::{canon_end, canon_runs};
#[cfg(verus_keep_ghost)]
use crate::canon::{result_view, spec_canon_end, spec_canon_runs};
use crate::label_pairs::{LabelRow, cmp_pair, label_pairs};
#[cfg(verus_keep_ghost)]
use crate::label_pairs::{spec_wit, strictly_sorted};
use crate::order::{cmp_end, cmp_opt_atom, cmp_result};
#[cfg(verus_keep_ghost)]
use crate::order::{
    equal_means_eq, lemma_ord_result_exec, ord_end, ord_opt, ord_pair, ord_result_exec,
};
#[cfg(verus_keep_ghost)]
use crate::prims::lift_vec;
use crate::types::{CanonResult, End, Error, RawRun};

verus! {

/// `u32`'s usual order, the atom order of this module.
pub open spec fn ord_u32() -> spec_fn(u32, u32) -> Ordering {
    |x: u32, y: u32|
        if x < y {
            Ordering::Less
        } else if x > y {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
}

/// The order on canonical results with `u32` atoms.
pub open spec fn ord_result_u32() -> spec_fn(CanonResult<u32>, CanonResult<u32>) -> Ordering {
    ord_result_exec(ord_u32())
}

/// `ord_u32` and `ord_result_u32` are total orders, and each is `Equal` exactly on equal
/// values (for results, equal views).
pub proof fn lemma_ord_u32()
    ensures
        total_order(ord_u32()),
        equal_means_eq(ord_u32()),
        total_order(ord_result_u32()),
        forall|x: CanonResult<u32>, y: CanonResult<u32>|
            #[trigger] ord_result_u32()(x, y) == Ordering::Equal <==> x@ == y@,
{
    lemma_ord_result_exec(ord_u32());
}

fn cmp_u32(x: &u32, y: &u32) -> (o: Ordering)
    ensures
        o == ord_u32()(*x, *y),
{
    if *x < *y {
        Ordering::Less
    } else if *x > *y {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

/// The canonical results of all of `runs`, pooled and sorted by `cmp_result_u32`.
pub fn canon_runs_u32(runs: &[RawRun<u32>]) -> (r: Result<
    Vec<CanonResult<u32>>,
    Error,
>)
    ensures
        lift_vec(result_view(), r) == spec_canon_runs(
            ord_u32(),
            runs@.map_values(|x: RawRun<u32>| x@),
        ),
        r is Ok ==> sorted(ord_result_u32(), r->Ok_0@),
{
    let cmp = |x: &u32, y: &u32| -> (o: Ordering)
        ensures
            o == ord_u32()(*x, *y),
        { cmp_u32(x, y) };
    proof {
        lemma_ord_u32();
        assert(computes(cmp, ord_u32()));
    }
    canon_runs(runs, &cmp, Ghost(ord_u32()))
}

/// The order `canon_runs_u32` sorts by.
pub fn cmp_result_u32(x: &CanonResult<u32>, y: &CanonResult<u32>) -> (o: Ordering)
    ensures
        o == ord_result_u32()(*x, *y),
{
    let cmp = |x: &u32, y: &u32| -> (o: Ordering)
        ensures
            o == ord_u32()(*x, *y),
        { cmp_u32(x, y) };
    proof {
        assert(computes(cmp, ord_u32()));
    }
    cmp_result(x, y, &cmp, Ghost(ord_u32()))
}

/// The order on ends with `u32` atoms.
pub fn cmp_end_u32(x: &End<u32>, y: &End<u32>) -> (o: Ordering)
    ensures
        o == ord_end(ord_u32())(x@, y@),
{
    let cmp = |x: &u32, y: &u32| -> (o: Ordering)
        ensures
            o == ord_u32()(*x, *y),
        { cmp_u32(x, y) };
    proof {
        assert(computes(cmp, ord_u32()));
    }
    cmp_end(x, y, &cmp, Ghost(ord_u32()))
}

/// The canonical form of an end with `u32` atoms: its physical locations sorted.
pub fn canon_end_u32(e: End<u32>) -> (r: End<u32>)
    ensures
        r@ == spec_canon_end(ord_u32(), e@),
{
    let cmp = |x: &u32, y: &u32| -> (o: Ordering)
        ensures
            o == ord_u32()(*x, *y),
        { cmp_u32(x, y) };
    proof {
        lemma_ord_u32();
        assert(computes(cmp, ord_u32()));
    }
    canon_end(e, &cmp, Ghost(ord_u32()))
}

/// The label pairs the path rows of `rows` witness, each once, sorted by `cmp_pair_u32`.
pub fn label_pairs_u32(rows: &[LabelRow<u32>], rule: u32, fail: u32) -> (r: Vec<
    (Option<u32>, Option<u32>),
>)
    ensures
        strictly_sorted(ord_pair(ord_opt(ord_u32()), ord_opt(ord_u32())), r@),
        r@.to_iset() == spec_wit(rule, fail, rows@.map_values(|x: LabelRow<u32>| x@)),
{
    let cmp = |x: &u32, y: &u32| -> (o: Ordering)
        ensures
            o == ord_u32()(*x, *y),
        { cmp_u32(x, y) };
    proof {
        lemma_ord_u32();
        assert(computes(cmp, ord_u32()));
    }
    label_pairs(rows, rule, fail, &cmp, Ghost(ord_u32()))
}

/// The order `label_pairs_u32` sorts by: `u32`'s usual order on the first label, then on the
/// second, `None` first.
pub fn cmp_pair_u32(x: &(Option<u32>, Option<u32>), y: &(Option<u32>, Option<u32>)) -> (o:
    Ordering)
    ensures
        o == ord_pair(ord_opt(ord_u32()), ord_opt(ord_u32()))(*x, *y),
{
    let cmp = |x: &u32, y: &u32| -> (o: Ordering)
        ensures
            o == ord_u32()(*x, *y),
        { cmp_u32(x, y) };
    proof {
        assert(computes(cmp, ord_u32()));
    }
    let ocmp = |x: &Option<u32>, y: &Option<u32>| -> (o: Ordering)
        ensures
            o == ord_opt(ord_u32())(*x, *y),
        { cmp_opt_atom(x, y, &cmp, Ghost(ord_u32())) };
    cmp_pair(x, y, &ocmp, Ghost(ord_opt(ord_u32())))
}

} // verus!
#[cfg(test)]
mod tests {
    use super::*;
    use crate::label_pairs::side;
    use crate::types::{Physical, Props, RawResult, Region};

    /// An end with vertex `vertex` and physical locations on `lines`.
    fn end(vertex: u32, lines: &[i64]) -> End<u32> {
        let physical = |line: i64| Physical {
            base: None,
            uri: Some(1),
            region: Region {
                start_line: Some(line),
                start_column: None,
                end_line: None,
                end_column: None,
                byte_offset: None,
                byte_length: None,
            },
            address: None,
        };
        End {
            vertex,
            owner: 2,
            caller: None,
            physical: lines.iter().map(|&l| physical(l)).collect(),
            saturating: Some(false),
        }
    }

    fn with_source(rule: u32, source: End<u32>) -> RawResult<u32> {
        let mut r = result(rule);
        r.props.source = Some(source);
        r
    }

    fn result(rule: u32) -> RawResult<u32> {
        RawResult {
            rule: Some(rule),
            kind: 1,
            level: 2,
            locations: Vec::new(),
            code_flows: Vec::new(),
            props: Props {
                labels: None,
                sink_labels: None,
                vertex: None,
                vertices: None,
                source_fns: None,
                sink_fns: None,
                tainted_formals: None,
                import: None,
                saturating: None,
                source: None,
                sink: None,
                absorbed: None,
                absorbed_callee: None,
                absorbed_argument: None,
                call_sites_reached: None,
                flow_path_length: None,
            },
        }
    }

    #[test]
    fn sorted_by_cmp_result_u32() {
        let run = RawRun {
            logical: Vec::new(),
            results: vec![result(3), result(1), result(2), result(1)],
        };
        let r = canon_runs_u32(&[run]).unwrap();
        let rules: Vec<_> = r.iter().map(|c| c.rule).collect();
        assert_eq!(rules, [Some(1), Some(1), Some(2), Some(3)]);
        assert!(r.windows(2).all(|w| cmp_result_u32(&w[0], &w[1]).is_le()));
        assert_eq!(cmp_result_u32(&r[0], &r[1]), Ordering::Equal);

        // Results that differ only in their source sort by it.
        let run = RawRun {
            logical: Vec::new(),
            results: vec![
                with_source(1, end(5, &[1])),
                with_source(1, end(4, &[2])),
                with_source(1, end(4, &[1, 2])),
            ],
        };
        let r = canon_runs_u32(&[run]).unwrap();
        let sources: Vec<_> = r.iter().map(|c| c.props.source.clone().unwrap()).collect();
        assert_eq!(sources, [end(4, &[1, 2]), end(4, &[2]), end(5, &[1])]);
        assert!(r.windows(2).all(|w| cmp_result_u32(&w[0], &w[1]).is_lt()));
    }

    #[test]
    fn canon_end_u32_sorts_physical_locations() {
        let (a, b) = (end(4, &[2, 1, 2]), end(4, &[1, 2, 2]));
        assert_ne!(cmp_end_u32(&a, &b), Ordering::Equal);
        let (a, b) = (canon_end_u32(a), canon_end_u32(b));
        assert_eq!(a, end(4, &[1, 2, 2]));
        assert_eq!(cmp_end_u32(&a, &b), Ordering::Equal);
        assert_eq!(cmp_end_u32(&end(4, &[1]), &end(5, &[1])), Ordering::Less);
    }

    #[test]
    fn label_pairs_sorted_by_cmp_pair_u32() {
        let row = |labels: Vec<u32>, sinks: Vec<u32>| LabelRow {
            rule: Some(10),
            kind: 1,
            labels: side(Some(labels)),
            sink_labels: side(Some(sinks)),
        };
        let rows = [
            row(vec![7, 3], vec![5, 2, 5]),
            row(vec![3], vec![9, 2]),
            row(vec![], vec![2]),
        ];
        let r = label_pairs_u32(&rows, 10, 1);
        let s = Some;
        assert_eq!(
            r,
            [
                (None, s(2)),
                (s(3), s(2)),
                (s(3), s(5)),
                (s(3), s(9)),
                (s(7), s(2)),
                (s(7), s(5))
            ]
        );
        assert!(
            r.windows(2)
                .all(|w| cmp_pair_u32(&w[0], &w[1]) == Ordering::Less)
        );
        assert_eq!(cmp_pair_u32(&(s(3), s(9)), &(s(3), s(9))), Ordering::Equal);
        assert_eq!(
            cmp_pair_u32(&(s(7), s(2)), &(s(3), s(9))),
            Ordering::Greater
        );
        assert_eq!(cmp_pair_u32(&(None, s(9)), &(s(3), s(2))), Ordering::Less);
        assert_eq!(cmp_pair_u32(&(s(3), None), &(s(3), s(2))), Ordering::Less);
    }
}
