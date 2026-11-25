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

use crate::types::*;
use std::cmp::Ordering;
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
use crate::order::{equal_means_eq, ord_pair};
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
#[verifier::external_body]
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
    let _ = (rows, rule, fail, cmp);
    unimplemented!()
}

} // verus!
