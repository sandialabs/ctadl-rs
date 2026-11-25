//! The label pairs a file's path results witness, as a sorted sequence without duplicates.
//!
//! A path result is one of a given rule and kind. It witnesses each pair `(a, b)` of an `a` in
//! its `taintLabels` and a `b` in its `sinkLabels`; `spec_wit` is the set of pairs some path
//! result witnesses. Being a set, it does not depend on the order of the results or of their
//! labels, or on repeats.
//!
//! The pairs are not built from the canonical form: one result yields many pairs, and the pairs
//! of all results are pooled as a set.

// The derived `Clone` is for unverified callers; Verus gives it no spec.
#![cfg_attr(verus_keep_ghost, verifier::allow(autoderive_clone_without_spec))]

use crate::prims::dedup_sorted;
use crate::sort::sort_by;
use crate::types::*;
use std::cmp::Ordering;
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
use crate::order::{equal_means_eq, lemma_strict_pair, ord_pair};
#[cfg(verus_keep_ghost)]
use crate::prims::lemma_push_contains;
#[cfg(verus_keep_ghost)]
use order_laws::{computes, lt, total_order};

verus! {

/// What is read of one result: its rule, its kind, and its two label lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelRow<A> {
    /// `ruleId`.
    pub rule: Option<A>,
    /// `kind`; the parser fills in `fail` when absent.
    pub kind: A,
    /// The `taintLabels` property, in file order.
    pub labels: Option<Vec<A>>,
    /// The `sinkLabels` property, in file order.
    pub sink_labels: Option<Vec<A>>,
}

pub struct LabelRowV<A> {
    pub rule: Option<A>,
    pub kind: A,
    pub labels: Option<Seq<A>>,
    pub sink_labels: Option<Seq<A>>,
}

impl<A> LabelRow<A> {
    pub open spec fn view(&self) -> LabelRowV<A> {
        LabelRowV {
            rule: self.rule,
            kind: self.kind,
            labels: opt_seq(self.labels),
            sink_labels: opt_seq(self.sink_labels),
        }
    }
}

/// `row` is a path result: of rule `rule` and kind `fail`.
pub open spec fn is_path_row<A>(rule: A, fail: A, row: LabelRowV<A>) -> bool {
    row.rule == Some(rule) && row.kind == fail
}

/// The pairs `(a, b)` some path row of `rows` witnesses: `a` is in its `labels` and `b` in its
/// `sink_labels`. An `ISet`, as `Set` holds only sets proved finite.
pub open spec fn spec_wit<A>(rule: A, fail: A, rows: Seq<LabelRowV<A>>) -> ISet<(A, A)> {
    ISet::new(
        |p: (A, A)|
            exists|i: int|
                0 <= i < rows.len() && #[trigger] is_path_row(rule, fail, rows[i])
                    && rows[i].labels is Some && rows[i].labels->Some_0.contains(p.0)
                    && rows[i].sink_labels is Some && rows[i].sink_labels->Some_0.contains(p.1),
    )
}

/// Some path row of `rows` lacks `labels` or `sink_labels`, so it does not say which pairs it
/// witnesses.
pub open spec fn spec_lacks_labels<A>(rule: A, fail: A, rows: Seq<LabelRowV<A>>) -> bool {
    exists|i: int|
        0 <= i < rows.len() && #[trigger] is_path_row(rule, fail, rows[i]) && (rows[i].labels is None
            || rows[i].sink_labels is None)
}

/// Each element of `s` is below every later one: `s` is sorted and holds no two elements `ord`
/// calls `Equal`.
pub open spec fn strictly_sorted<T>(ord: spec_fn(T, T) -> Ordering, s: Seq<T>) -> bool {
    forall|i: int, j: int| 0 <= i < j < s.len() ==> lt(ord, #[trigger] s[i], #[trigger] s[j])
}

/// The pairs the path rows of `rows` witness, each once, sorted by `cmp` on the first label and
/// then on the second; or `NoLabels` if some path row lacks either list.
pub fn label_pairs<A: Copy, F: Fn(&A, &A) -> Ordering>(
    rows: &[LabelRow<A>],
    rule: A,
    fail: A,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Result<Vec<(A, A)>, Error>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        r is Err <==> spec_lacks_labels(rule, fail, rows@.map_values(|x: LabelRow<A>| x@)),
        r is Err ==> r->Err_0 == Error::NoLabels,
        r is Ok ==> strictly_sorted(ord_pair(oa, oa), r->Ok_0@),
        r is Ok ==> r->Ok_0@.to_iset() == spec_wit(
            rule,
            fail,
            rows@.map_values(|x: LabelRow<A>| x@),
        ),
{
    let ghost rv = rows@.map_values(|x: LabelRow<A>| x@);
    let mut out: Vec<(A, A)> = Vec::new();
    let mut i: usize = 0;
    while i < rows.len()
        invariant
            i <= rows@.len(),
            rv == rows@.map_values(|x: LabelRow<A>| x@),
            total_order(oa),
            equal_means_eq(oa),
            computes(*cmp, oa),
            forall|k: int|
                0 <= k < i && #[trigger] is_path_row(rule, fail, rv[k]) ==> rv[k].labels is Some
                    && rv[k].sink_labels is Some,
            forall|p: (A, A)| #[trigger]
                out@.contains(p) <==> exists|k: int|
                    0 <= k < i && #[trigger] witnesses(rule, fail, rv[k], p),
        decreases rows@.len() - i,
    {
        let row = &rows[i];
        let is_path = match row.rule {
            Some(r) => {
                matches!(cmp(&r, &rule), Ordering::Equal)
                    && matches!(cmp(&row.kind, &fail), Ordering::Equal)
            },
            None => false,
        };
        let ghost o0 = out@;
        proof {
            assert(rv[i as int] == row@);
            assert(is_path == is_path_row(rule, fail, rv[i as int]));
        }
        if is_path {
            match (&row.labels, &row.sink_labels) {
                (Some(xs), Some(ys)) => {
                    push_product(xs.as_slice(), ys.as_slice(), &mut out);
                },
                _ => {
                    proof {
                        assert(is_path_row(rule, fail, rv[i as int]));
                    }
                    return Err(Error::NoLabels);
                },
            }
        }
        proof {
            assert forall|p: (A, A)| #[trigger]
                out@.contains(p) <==> exists|k: int|
                    0 <= k < i + 1 && #[trigger] witnesses(rule, fail, rv[k], p) by {
                if exists|k: int| 0 <= k < i + 1 && #[trigger] witnesses(rule, fail, rv[k], p) {
                    let k = choose|k: int|
                        0 <= k < i + 1 && #[trigger] witnesses(rule, fail, rv[k], p);
                    if k < i {
                        assert(o0.contains(p));
                    }
                }
                if out@.contains(p) && !o0.contains(p) {
                    assert(witnesses(rule, fail, rv[i as int], p));
                }
            }
        }
        i += 1;
    }
    proof {
        assert(rv.len() == rows@.len());
        assert(!spec_lacks_labels(rule, fail, rv));
        lemma_strict_pair(oa, oa);
    }
    let goa = Ghost(oa);
    let pcmp = |x: &(A, A), y: &(A, A)| -> (o: Ordering)
        ensures
            o == ord_pair(goa@, goa@)(*x, *y),
        { cmp_pair(x, y, cmp, goa) };
    let ghost unsorted = out@;
    let sorted_pairs = sort_by(out, &pcmp, Ghost(ord_pair(oa, oa)));
    let r = dedup_sorted(sorted_pairs, &pcmp, Ghost(ord_pair(oa, oa)));
    proof {
        broadcast use Seq::to_set_ensures, vstd::seq_lib::group_to_multiset_ensures;

        assert forall|p: (A, A)| #[trigger]
            r@.to_iset().contains(p) == spec_wit(rule, fail, rv).contains(p) by {
            assert(r@.to_iset().contains(p) == r@.to_set().contains(p));
            assert(sorted_pairs@.to_set().contains(p) == sorted_pairs@.contains(p));
            assert(sorted_pairs@.contains(p) <==> sorted_pairs@.to_multiset().count(p) > 0);
            assert(unsorted.contains(p) <==> unsorted.to_multiset().count(p) > 0);
            if unsorted.contains(p) {
                let k = choose|k: int|
                    0 <= k < rv.len() && #[trigger] witnesses(rule, fail, rv[k], p);
                assert(is_path_row(rule, fail, rv[k]));
            }
            if spec_wit(rule, fail, rv).contains(p) {
                let k = choose|k: int|
                    0 <= k < rv.len() && #[trigger] is_path_row(rule, fail, rv[k])
                        && rv[k].labels is Some && rv[k].labels->Some_0.contains(p.0)
                        && rv[k].sink_labels is Some && rv[k].sink_labels->Some_0.contains(p.1);
                assert(witnesses(rule, fail, rv[k], p));
            }
        }
        assert(r@.to_iset() =~= spec_wit(rule, fail, rv));
    }
    Ok(r)
}

/// `row` is a path row with both lists, and `p` pairs a label of the first with one of the
/// second.
pub open spec fn witnesses<A>(rule: A, fail: A, row: LabelRowV<A>, p: (A, A)) -> bool {
    &&& is_path_row(rule, fail, row)
    &&& row.labels is Some
    &&& row.labels->Some_0.contains(p.0)
    &&& row.sink_labels is Some
    &&& row.sink_labels->Some_0.contains(p.1)
}

/// `ord_pair(oa, oa)`, computed with `cmp` on each component.
pub(crate) fn cmp_pair<A, F: Fn(&A, &A) -> Ordering>(
    x: &(A, A),
    y: &(A, A),
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (o: Ordering)
    requires
        computes(*cmp, oa),
    ensures
        o == ord_pair(oa, oa)(*x, *y),
{
    let c = cmp(&x.0, &y.0);
    if matches!(c, Ordering::Equal) {
        cmp(&x.1, &y.1)
    } else {
        c
    }
}

/// Appends to `out` each pair of an element of `xs` and one of `ys`.
fn push_product<A: Copy>(xs: &[A], ys: &[A], out: &mut Vec<(A, A)>)
    ensures
        forall|p: (A, A)| #[trigger]
            final(out)@.contains(p) <==> old(out)@.contains(p) || (xs@.contains(p.0)
                && ys@.contains(p.1)),
{
    let ghost o0 = out@;
    let mut j: usize = 0;
    while j < xs.len()
        invariant
            j <= xs@.len(),
            forall|p: (A, A)| #[trigger]
                out@.contains(p) <==> o0.contains(p) || (exists|a: int|
                    0 <= a < j && xs@[a] == p.0) && ys@.contains(p.1),
        decreases xs@.len() - j,
    {
        push_row(xs[j], ys, out);
        proof {
            assert forall|p: (A, A)| #[trigger]
                out@.contains(p) <==> o0.contains(p) || (exists|a: int|
                    0 <= a < j + 1 && xs@[a] == p.0) && ys@.contains(p.1) by {
                if p.0 == xs@[j as int] {
                    assert(xs@[j as int] == p.0);
                }
                if exists|a: int| 0 <= a < j + 1 && xs@[a] == p.0 {
                    let a = choose|a: int| 0 <= a < j + 1 && xs@[a] == p.0;
                    if a < j {
                        assert(exists|a: int| 0 <= a < j && xs@[a] == p.0);
                    }
                }
            }
        }
        j += 1;
    }
}

/// Appends to `out` each pair of `x` and an element of `ys`.
fn push_row<A: Copy>(x: A, ys: &[A], out: &mut Vec<(A, A)>)
    ensures
        forall|p: (A, A)| #[trigger]
            final(out)@.contains(p) <==> old(out)@.contains(p) || (p.0 == x && ys@.contains(p.1)),
{
    let ghost o0 = out@;
    let mut l: usize = 0;
    while l < ys.len()
        invariant
            l <= ys@.len(),
            forall|p: (A, A)| #[trigger]
                out@.contains(p) <==> o0.contains(p) || (p.0 == x && exists|b: int|
                    0 <= b < l && ys@[b] == p.1),
        decreases ys@.len() - l,
    {
        let ghost o1 = out@;
        out.push((x, ys[l]));
        proof {
            lemma_push_contains(o1, (x, ys@[l as int]));
            assert forall|p: (A, A)| #[trigger]
                out@.contains(p) <==> o0.contains(p) || (p.0 == x && exists|b: int|
                    0 <= b < l + 1 && ys@[b] == p.1) by {
                if p == (x, ys@[l as int]) {
                    assert(ys@[l as int] == p.1);
                }
                if p.0 == x && exists|b: int| 0 <= b < l + 1 && ys@[b] == p.1 {
                    let b = choose|b: int| 0 <= b < l + 1 && ys@[b] == p.1;
                    if b < l {
                        assert(exists|b: int| 0 <= b < l && ys@[b] == p.1);
                    } else {
                        assert(p == (x, ys@[l as int]));
                    }
                }
            }
        }
        l += 1;
    }
}

} // verus!

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::ghost;

    const RULE: u32 = 10;
    const FAIL: u32 = 1;

    fn row(rule: u32, kind: u32, labels: Option<&[u32]>, sinks: Option<&[u32]>) -> LabelRow<u32> {
        LabelRow {
            rule: Some(rule),
            kind,
            labels: labels.map(<[u32]>::to_vec),
            sink_labels: sinks.map(<[u32]>::to_vec),
        }
    }

    fn pairs(rows: &[LabelRow<u32>]) -> Result<Vec<(u32, u32)>, Error> {
        label_pairs(rows, RULE, FAIL, &|x: &u32, y: &u32| x.cmp(y), ghost())
    }

    #[test]
    fn product_sorted_deduped() {
        let rows = [
            row(RULE, FAIL, Some(&[2, 1]), Some(&[9, 8])),
            row(RULE, FAIL, Some(&[1]), Some(&[9])),
        ];
        assert_eq!(pairs(&rows), Ok(vec![(1, 8), (1, 9), (2, 8), (2, 9)]));
    }

    #[test]
    fn other_rows_skipped() {
        let rows = [
            row(RULE, FAIL, Some(&[1]), Some(&[8])),
            row(3, FAIL, Some(&[2]), Some(&[9])),
            row(RULE, 3, Some(&[2]), Some(&[9])),
            LabelRow {
                rule: None,
                kind: FAIL,
                labels: Some(vec![2]),
                sink_labels: Some(vec![9]),
            },
        ];
        assert_eq!(pairs(&rows), Ok(vec![(1, 8)]));
    }

    #[test]
    fn empty_list_no_pairs() {
        let rows = [
            row(RULE, FAIL, Some(&[]), Some(&[8])),
            row(RULE, FAIL, Some(&[1]), Some(&[])),
        ];
        assert_eq!(pairs(&rows), Ok(vec![]));
        assert_eq!(pairs(&[]), Ok(vec![]));
    }

    #[test]
    fn absent_list_refused() {
        let ok = row(RULE, FAIL, Some(&[1]), Some(&[8]));
        let no_labels = row(RULE, FAIL, None, Some(&[8]));
        let no_sinks = row(RULE, FAIL, Some(&[1]), None);
        assert_eq!(pairs(&[ok.clone(), no_labels]), Err(Error::NoLabels));
        assert_eq!(pairs(&[ok.clone(), no_sinks]), Err(Error::NoLabels));
        let other_rule = row(3, FAIL, None, None);
        let other_kind = row(RULE, 3, None, None);
        assert_eq!(pairs(&[ok, other_rule, other_kind]), Ok(vec![(1, 8)]));
    }
}
