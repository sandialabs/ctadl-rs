//! The label pairs a file's path results witness, as a sorted sequence without duplicates.
//!
//! A path result is one of a given rule and kind. Each of its sides, `taintLabels` and
//! `sinkLabels`, is read through `spec_side`: an absent or empty list is the one element `None`,
//! "no label", and a non-empty one is its labels in `Some`. The result witnesses each pair
//! `(a, b)` of an `a` on its source side and a `b` on its sink side; `spec_wit` is the set of
//! pairs some path result witnesses. Being a set, it does not depend on the order of the results
//! or of their labels, or on repeats.
//!
//! The pairs are not built from the canonical form: one result yields many pairs, and the pairs
//! of all results are pooled as a set.

// The derived `Clone` is for unverified callers; Verus gives it no spec.
#![cfg_attr(verus_keep_ghost, verifier::allow(autoderive_clone_without_spec))]

use crate::order::cmp_opt_atom;
use crate::prims::dedup_sorted;
use crate::sort::sort_by;
use std::cmp::Ordering;
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
use crate::order::{equal_means_eq, lemma_strict_opt, lemma_strict_pair, ord_opt, ord_pair};
#[cfg(verus_keep_ghost)]
use crate::prims::lemma_push_contains;
#[cfg(verus_keep_ghost)]
use crate::types::opt_seq;
#[cfg(verus_keep_ghost)]
use order_laws::{computes, lt, total_order};

verus! {

/// What is read of one result: its rule, its kind, and its two sides, each a bag of labels in
/// which `None` is "no label".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelRow<A> {
    /// `ruleId`.
    pub rule: Option<A>,
    /// `kind`; the parser fills in `fail` when absent.
    pub kind: A,
    /// The `taintLabels` property, as `side` gives it.
    pub labels: Vec<Option<A>>,
    /// The `sinkLabels` property, as `side` gives it.
    pub sink_labels: Vec<Option<A>>,
}

pub struct LabelRowV<A> {
    pub rule: Option<A>,
    pub kind: A,
    pub labels: Seq<Option<A>>,
    pub sink_labels: Seq<Option<A>>,
}

impl<A> LabelRow<A> {
    pub open spec fn view(&self) -> LabelRowV<A> {
        LabelRowV {
            rule: self.rule,
            kind: self.kind,
            labels: self.labels@,
            sink_labels: self.sink_labels@,
        }
    }
}

/// One side of a path result, `taintLabels` or `sinkLabels`, as a bag of labels: `None`, "no
/// label", alone when the list is absent or empty, and otherwise each label in `Some`.
pub open spec fn spec_side<A>(xs: Option<Seq<A>>) -> Seq<Option<A>> {
    match xs {
        Some(s) => if s.len() == 0 {
            seq![None]
        } else {
            s.map_values(|a: A| Some(a))
        },
        None => seq![None],
    }
}

/// `spec_side` of a list read from a file.
pub fn side<A: Copy>(xs: Option<Vec<A>>) -> (r: Vec<Option<A>>)
    ensures
        r@ == spec_side(opt_seq(xs)),
{
    let mut out: Vec<Option<A>> = Vec::new();
    match xs {
        Some(v) if !v.is_empty() => {
            let mut i: usize = 0;
            while i < v.len()
                invariant
                    i <= v@.len(),
                    out@.len() == i,
                    forall|k: int| 0 <= k < i ==> #[trigger] out@[k] == Some(v@[k]),
                decreases v@.len() - i,
            {
                out.push(Some(v[i]));
                i += 1;
            }
            proof {
                assert(out@ =~= v@.map_values(|a: A| Some(a)));
            }
        },
        _ => {
            out.push(None);
            proof {
                assert(out@ =~= seq![None]);
            }
        },
    }
    out
}

/// `row` is a path result: of rule `rule` and kind `fail`.
pub open spec fn is_path_row<A>(rule: A, fail: A, row: LabelRowV<A>) -> bool {
    row.rule == Some(rule) && row.kind == fail
}

/// The pairs `(a, b)` some path row of `rows` witnesses: `a` is in its `labels` and `b` in its
/// `sink_labels`. An `ISet`, as `Set` holds only sets proved finite.
pub open spec fn spec_wit<A>(rule: A, fail: A, rows: Seq<LabelRowV<A>>) -> ISet<
    (Option<A>, Option<A>),
> {
    ISet::new(
        |p: (Option<A>, Option<A>)|
            exists|i: int|
                0 <= i < rows.len() && #[trigger] is_path_row(rule, fail, rows[i])
                    && rows[i].labels.contains(p.0) && rows[i].sink_labels.contains(p.1),
    )
}

/// Each element of `s` is below every later one: `s` is sorted and holds no two elements `ord`
/// calls `Equal`.
pub open spec fn strictly_sorted<T>(ord: spec_fn(T, T) -> Ordering, s: Seq<T>) -> bool {
    forall|i: int, j: int| 0 <= i < j < s.len() ==> lt(ord, #[trigger] s[i], #[trigger] s[j])
}

/// The pairs the path rows of `rows` witness, each once, sorted by `cmp` on the first label and
/// then on the second, `None` first.
pub fn label_pairs<A: Copy, F: Fn(&A, &A) -> Ordering>(
    rows: &[LabelRow<A>],
    rule: A,
    fail: A,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Vec<(Option<A>, Option<A>)>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        strictly_sorted(ord_pair(ord_opt(oa), ord_opt(oa)), r@),
        r@.to_iset() == spec_wit(rule, fail, rows@.map_values(|x: LabelRow<A>| x@)),
{
    let ghost rv = rows@.map_values(|x: LabelRow<A>| x@);
    let mut out: Vec<(Option<A>, Option<A>)> = Vec::new();
    let mut i: usize = 0;
    while i < rows.len()
        invariant
            i <= rows@.len(),
            rv == rows@.map_values(|x: LabelRow<A>| x@),
            total_order(oa),
            equal_means_eq(oa),
            computes(*cmp, oa),
            forall|p: (Option<A>, Option<A>)| #[trigger]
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
            push_product(row.labels.as_slice(), row.sink_labels.as_slice(), &mut out);
        }
        proof {
            assert forall|p: (Option<A>, Option<A>)| #[trigger]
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
        lemma_strict_opt(oa);
        lemma_strict_pair(ord_opt(oa), ord_opt(oa));
    }
    let goa = Ghost(oa);
    let ocmp = |x: &Option<A>, y: &Option<A>| -> (o: Ordering)
        ensures
            o == ord_opt(goa@)(*x, *y),
        { cmp_opt_atom(x, y, cmp, goa) };
    proof {
        assert(computes(ocmp, ord_opt(oa)));
    }
    let pcmp = |x: &(Option<A>, Option<A>), y: &(Option<A>, Option<A>)| -> (o: Ordering)
        ensures
            o == ord_pair(ord_opt(goa@), ord_opt(goa@))(*x, *y),
        { cmp_pair(x, y, &ocmp, Ghost(ord_opt(goa@))) };
    let ghost unsorted = out@;
    let sorted_pairs = sort_by(out, &pcmp, Ghost(ord_pair(ord_opt(oa), ord_opt(oa))));
    let r = dedup_sorted(sorted_pairs, &pcmp, Ghost(ord_pair(ord_opt(oa), ord_opt(oa))));
    proof {
        broadcast use Seq::to_set_ensures, vstd::seq_lib::group_to_multiset_ensures;

        assert forall|p: (Option<A>, Option<A>)| #[trigger]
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
                        && rv[k].labels.contains(p.0) && rv[k].sink_labels.contains(p.1);
                assert(witnesses(rule, fail, rv[k], p));
            }
        }
        assert(r@.to_iset() =~= spec_wit(rule, fail, rv));
    }
    r
}

/// `row` is a path row and `p` pairs a label of its first side with one of its second.
pub open spec fn witnesses<A>(rule: A, fail: A, row: LabelRowV<A>, p: (Option<A>, Option<A>)) -> bool {
    &&& is_path_row(rule, fail, row)
    &&& row.labels.contains(p.0)
    &&& row.sink_labels.contains(p.1)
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

    /// A row whose sides are the lists `labels` and `sinks` as `side` reads them.
    fn row(rule: u32, kind: u32, labels: Option<&[u32]>, sinks: Option<&[u32]>) -> LabelRow<u32> {
        LabelRow {
            rule: Some(rule),
            kind,
            labels: side(labels.map(<[u32]>::to_vec)),
            sink_labels: side(sinks.map(<[u32]>::to_vec)),
        }
    }

    fn pairs(rows: &[LabelRow<u32>]) -> Vec<(Option<u32>, Option<u32>)> {
        label_pairs(rows, RULE, FAIL, &|x: &u32, y: &u32| x.cmp(y), ghost())
    }

    #[test]
    fn product_sorted_deduped() {
        let rows = [
            row(RULE, FAIL, Some(&[2, 1]), Some(&[9, 8])),
            row(RULE, FAIL, Some(&[1]), Some(&[9])),
        ];
        assert_eq!(
            pairs(&rows),
            vec![
                (Some(1), Some(8)),
                (Some(1), Some(9)),
                (Some(2), Some(8)),
                (Some(2), Some(9))
            ]
        );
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
                labels: vec![Some(2)],
                sink_labels: vec![Some(9)],
            },
        ];
        assert_eq!(pairs(&rows), vec![(Some(1), Some(8))]);
    }

    /// An empty bag witnesses nothing; an absent or empty list, read by `side`, is "no label",
    /// which pairs like a label and sorts first.
    #[test]
    fn empty_list_no_pairs() {
        let bags = |labels: Vec<Option<u32>>, sinks: Vec<Option<u32>>| LabelRow {
            rule: Some(RULE),
            kind: FAIL,
            labels,
            sink_labels: sinks,
        };
        let rows = [bags(vec![], vec![Some(8)]), bags(vec![Some(1)], vec![])];
        assert_eq!(pairs(&rows), vec![]);
        assert_eq!(pairs(&[]), vec![]);

        assert_eq!(side::<u32>(None), vec![None]);
        assert_eq!(side::<u32>(Some(vec![])), vec![None]);
        assert_eq!(side(Some(vec![2, 1])), vec![Some(2), Some(1)]);

        let ok = row(RULE, FAIL, Some(&[1]), Some(&[8]));
        let no_labels = row(RULE, FAIL, None, Some(&[8]));
        let empty_sinks = row(RULE, FAIL, Some(&[1]), Some(&[]));
        assert_eq!(
            pairs(&[ok.clone(), no_labels, empty_sinks]),
            vec![(None, Some(8)), (Some(1), None), (Some(1), Some(8))]
        );
        assert_eq!(pairs(&[row(RULE, FAIL, None, None)]), vec![(None, None)]);
        let other_rule = row(3, FAIL, None, None);
        let other_kind = row(RULE, 3, None, None);
        assert_eq!(
            pairs(&[ok, other_rule, other_kind]),
            vec![(Some(1), Some(8))]
        );
    }
}
