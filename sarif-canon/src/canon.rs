//! The canonical form of a run's results.
//!
//! `spec_canon_runs` defines it, element by element: references resolve to the `fqn` of the
//! table entry they name; bags (results, locations, code flows, thread flows, logical
//! locations, kinds and the set- and map-valued properties) are sorted; a thread flow's steps
//! keep their order, after a check that their `executionOrder` values increase.
//!
//! The errors, the first in the order the form is built (results in order; within a result,
//! its locations, then its code flows; within a thread flow, the empty check, the
//! `executionOrder` check, then its steps): a reference past the end of the table
//! (`OutOfRange`); a thread flow with no steps (`EmptyFlow`); and `executionOrder` values that
//! do not increase (`NotIncreasing`).

use crate::types::*;
use std::cmp::Ordering;
use vstd::prelude::*;

use crate::order::*;
use crate::prims::*;
#[cfg(verus_keep_ghost)]
use multiset_diff::sorted;
#[cfg(verus_keep_ghost)]
use order_laws::{computes, le, total_order};

verus! {

// ---------------------------------------------------------------------------
// The full canonical form of each element, `t` the run's `logicalLocations` table.

/// A logical location: the `fqn` of the entry an index names, or an inline entry's name.
pub open spec fn spec_canon_ref<A>(t: Seq<RawLogical<A>>, r: RawLogicalRef<A>) -> Result<A, Error> {
    match r {
        RawLogicalRef::Index(i) => match spec_resolve(t, i as int) {
            Ok(l) => Ok(l.fqn),
            Err(e) => Err(e),
        },
        RawLogicalRef::Inline(a) => Ok(a),
    }
}

pub open spec fn spec_canon_location<A>(
    oa: spec_fn(A, A) -> Ordering,
    t: Seq<RawLogical<A>>,
    l: RawLocationV<A>,
) -> Result<CanonLocationV<A>, Error> {
    match spec_all_ok(spec_canon_seq(l.logical, |r: RawLogicalRef<A>| spec_canon_ref(t, r))) {
        Ok(names) => Ok(CanonLocationV { physical: l.physical, logical: spec_canon_bag(oa, names) }),
        Err(e) => Err(e),
    }
}

pub open spec fn spec_canon_step<A>(
    oa: spec_fn(A, A) -> Ordering,
    t: Seq<RawLogical<A>>,
    s: RawStepV<A>,
) -> Result<CanonStepV<A>, Error> {
    match s.location {
        None => Ok(
            CanonStepV {
                kinds: spec_canon_bag(oa, s.kinds),
                location: None,
                vertex: s.vertex,
                callee: s.callee,
                summarized: s.summarized,
            },
        ),
        Some(l) => match spec_canon_location(oa, t, l) {
            Ok(c) => Ok(
                CanonStepV {
                    kinds: spec_canon_bag(oa, s.kinds),
                    location: Some(c),
                    vertex: s.vertex,
                    callee: s.callee,
                    summarized: s.summarized,
                },
            ),
            Err(e) => Err(e),
        },
    }
}

pub open spec fn spec_canon_thread_flow<A>(
    oa: spec_fn(A, A) -> Ordering,
    t: Seq<RawLogical<A>>,
    f: RawThreadFlowV<A>,
) -> Result<CanonThreadFlowV<A>, Error> {
    if f.steps.len() == 0 {
        Err(Error::EmptyFlow)
    } else if !spec_increasing(f.steps.map_values(|s: RawStepV<A>| step_order(s))) {
        Err(Error::NotIncreasing)
    } else {
        match spec_all_ok(spec_canon_seq(f.steps, |s: RawStepV<A>| spec_canon_step(oa, t, s))) {
            Ok(steps) => Ok(CanonThreadFlowV::Steps(steps)),
            Err(e) => Err(e),
        }
    }
}

pub open spec fn spec_canon_code_flow<A>(
    oa: spec_fn(A, A) -> Ordering,
    t: Seq<RawLogical<A>>,
    c: RawCodeFlowV<A>,
) -> Result<CanonCodeFlowV<A>, Error> {
    match spec_all_ok(
        spec_canon_seq(c.thread_flows, |f: RawThreadFlowV<A>| spec_canon_thread_flow(oa, t, f)),
    ) {
        Ok(flows) => Ok(CanonCodeFlowV { thread_flows: spec_canon_bag(ord_thread_flow(oa), flows) }),
        Err(e) => Err(e),
    }
}

pub open spec fn spec_canon_atoms<A>(oa: spec_fn(A, A) -> Ordering, s: Option<Seq<A>>) -> Option<
    Seq<A>,
> {
    match s {
        Some(s) => Some(spec_canon_bag(oa, s)),
        None => None,
    }
}

pub open spec fn spec_canon_keyed<A>(oa: spec_fn(A, A) -> Ordering, k: KeyedV<A>) -> KeyedV<A> {
    KeyedV { key: k.key, values: spec_canon_bag(oa, k.values) }
}

pub open spec fn spec_canon_keyeds<A>(
    oa: spec_fn(A, A) -> Ordering,
    s: Option<Seq<KeyedV<A>>>,
) -> Option<Seq<KeyedV<A>>> {
    match s {
        Some(s) => Some(
            spec_canon_bag(ord_keyed(oa), spec_canon_seq(s, |k: KeyedV<A>| spec_canon_keyed(oa, k))),
        ),
        None => None,
    }
}

/// An end with its physical locations sorted.
pub open spec fn spec_canon_end<A>(oa: spec_fn(A, A) -> Ordering, e: EndV<A>) -> EndV<A> {
    EndV {
        vertex: e.vertex,
        owner: e.owner,
        caller: e.caller,
        physical: spec_canon_bag(ord_physical(oa), e.physical),
        saturating: e.saturating,
    }
}

pub open spec fn spec_canon_props<A>(oa: spec_fn(A, A) -> Ordering, p: PropsV<A>) -> PropsV<A> {
    PropsV {
        labels: spec_canon_atoms(oa, p.labels),
        sink_labels: spec_canon_atoms(oa, p.sink_labels),
        vertex: p.vertex,
        vertices: spec_canon_atoms(oa, p.vertices),
        source_fns: spec_canon_atoms(oa, p.source_fns),
        sink_fns: spec_canon_atoms(oa, p.sink_fns),
        tainted_formals: spec_canon_keyeds(oa, p.tainted_formals),
        import: p.import,
        saturating: p.saturating,
        source: match p.source {
            Some(e) => Some(spec_canon_end(oa, e)),
            None => None,
        },
        sink: match p.sink {
            Some(e) => Some(spec_canon_end(oa, e)),
            None => None,
        },
        absorbed: match p.absorbed {
            Some(e) => Some(spec_canon_end(oa, e)),
            None => None,
        },
        absorbed_callee: p.absorbed_callee,
        absorbed_argument: p.absorbed_argument,
        call_sites_reached: p.call_sites_reached,
        flow_path_length: p.flow_path_length,
    }
}

/// A result's full canonical form, whatever its rule.
pub open spec fn spec_canon_result_full<A>(
    oa: spec_fn(A, A) -> Ordering,
    t: Seq<RawLogical<A>>,
    r: RawResultV<A>,
) -> Result<CanonResultV<A>, Error> {
    match spec_all_ok(spec_canon_seq(r.locations, |l: RawLocationV<A>| spec_canon_location(oa, t, l))) {
        Err(e) => Err(e),
        Ok(locations) => match spec_all_ok(
            spec_canon_seq(r.code_flows, |c: RawCodeFlowV<A>| spec_canon_code_flow(oa, t, c)),
        ) {
            Err(e) => Err(e),
            Ok(code_flows) => Ok(
                CanonResultV {
                    rule: r.rule,
                    kind: r.kind,
                    level: r.level,
                    locations: spec_canon_bag(ord_location(oa), locations),
                    code_flows: spec_canon_bag(ord_code_flow(oa), code_flows),
                    props: spec_canon_props(oa, r.props),
                },
            ),
        },
    }
}

// ---------------------------------------------------------------------------
// Results and runs.

/// A result's canonical form.
pub open spec fn spec_canon_result<A>(
    oa: spec_fn(A, A) -> Ordering,
    t: Seq<RawLogical<A>>,
    r: RawResultV<A>,
) -> Result<CanonResultV<A>, Error> {
    spec_canon_result_full(oa, t, r)
}

/// A run's canonical results in file order, each resolved against the run's own table.
pub open spec fn spec_run_results<A>(
    oa: spec_fn(A, A) -> Ordering,
    run: RawRunV<A>,
) -> Result<Seq<CanonResultV<A>>, Error> {
    spec_all_ok(
        spec_canon_seq(
            run.results,
            |r: RawResultV<A>| spec_canon_result(oa, run.logical, r),
        ),
    )
}

/// Every run's canonical results, run after run, or the first error.
pub open spec fn spec_pool<A>(
    oa: spec_fn(A, A) -> Ordering,
    runs: Seq<RawRunV<A>>,
) -> Result<Seq<CanonResultV<A>>, Error>
    decreases runs.len(),
{
    if runs.len() == 0 {
        Ok(Seq::empty())
    } else {
        match spec_run_results(oa, runs[0]) {
            Err(e) => Err(e),
            Ok(first) => match spec_pool(oa, runs.drop_first()) {
                Err(e) => Err(e),
                Ok(rest) => Ok(first + rest),
            },
        }
    }
}

/// The canonical results of a file's runs: all of them, as one bag.
pub open spec fn spec_canon_runs<A>(
    oa: spec_fn(A, A) -> Ordering,
    runs: Seq<RawRunV<A>>,
) -> Result<Seq<CanonResultV<A>>, Error> {
    match spec_pool(oa, runs) {
        Ok(results) => Ok(spec_canon_bag(ord_result(oa), results)),
        Err(e) => Err(e),
    }
}

pub open spec fn spec_canon_run<A>(
    oa: spec_fn(A, A) -> Ordering,
    run: RawRunV<A>,
) -> Result<Seq<CanonResultV<A>>, Error> {
    spec_canon_runs(oa, seq![run])
}

pub open spec fn result_view<A>() -> spec_fn(CanonResult<A>) -> CanonResultV<A> {
    |c: CanonResult<A>| c@
}

// ---------------------------------------------------------------------------
// The code. `cmp` computes the atom order `oa`.

/// One run's canonical results, sorted.
pub fn canon_run<A: Copy, F: Fn(&A, &A) -> Ordering>(
    run: &RawRun<A>,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Result<Vec<CanonResult<A>>, Error>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        lift_vec(result_view(), r) == spec_canon_run(oa, run@),
        r is Ok ==> sorted(ord_result_exec(oa), r->Ok_0@),
{
    proof {
        let runs = seq![run@];
        assert(runs.drop_first() =~= Seq::<RawRunV<A>>::empty());
        assert(spec_pool(oa, runs.drop_first()) == Ok::<
            Seq<CanonResultV<A>>,
            Error,
        >(Seq::empty()));
        if let Ok(first) = spec_run_results(oa, run@) {
            assert(first + Seq::<CanonResultV<A>>::empty() =~= first);
        }
    }
    let results = run_results(run, cmp, Ghost(oa))?;
    Ok(bag_results(results, cmp, Ghost(oa)))
}

/// The canonical results of all of `runs`, pooled and sorted.
pub fn canon_runs<A: Copy, F: Fn(&A, &A) -> Ordering>(
    runs: &[RawRun<A>],
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Result<Vec<CanonResult<A>>, Error>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        lift_vec(result_view(), r) == spec_canon_runs(
            oa,
            runs@.map_values(|x: RawRun<A>| x@),
        ),
        r is Ok ==> sorted(ord_result_exec(oa), r->Ok_0@),
{
    let ghost rv = runs@.map_values(|x: RawRun<A>| x@);
    let mut pool: Vec<CanonResult<A>> = Vec::new();
    let mut i: usize = 0;
    proof {
        assert(rv.skip(0) =~= rv);
        assert forall|s: Seq<CanonResultV<A>>| Seq::<CanonResultV<A>>::empty() + s == s by {
            assert(Seq::<CanonResultV<A>>::empty() + s =~= s);
        }
    }
    while i < runs.len()
        invariant
            i <= runs@.len(),
            rv == runs@.map_values(|x: RawRun<A>| x@),
            total_order(oa),
            equal_means_eq(oa),
            computes(*cmp, oa),
            spec_pool(oa, rv) == prepend(
                pool@.map_values(result_view()),
                spec_pool(oa, rv.skip(i as int)),
            ),
        decreases runs@.len() - i,
    {
        let ghost before = pool@.map_values(result_view());
        proof {
            assert(rv.skip(i as int)[0] == runs@[i as int]@);
            assert(rv.skip(i as int).drop_first() =~= rv.skip(i + 1));
        }
        let mut results = run_results(&runs[i], cmp, Ghost(oa))?;
        let ghost added = results@.map_values(result_view());
        pool.append(&mut results);
        proof {
            assert(pool@.map_values(result_view()) =~= before + added);
            lemma_prepend_assoc(before, added, spec_pool(oa, rv.skip(i + 1)));
        }
        i += 1;
    }
    proof {
        assert(rv.skip(i as int) =~= Seq::<RawRunV<A>>::empty());
        assert(pool@.map_values(result_view()) + Seq::<CanonResultV<A>>::empty()
            =~= pool@.map_values(result_view()));
    }
    Ok(bag_results(pool, cmp, Ghost(oa)))
}

// ---------------------------------------------------------------------------
// Helpers of the code.

/// `s` before the values of `r`, or `r`'s error.
spec fn prepend<V>(s: Seq<V>, r: Result<Seq<V>, Error>) -> Result<Seq<V>, Error> {
    match r {
        Ok(t) => Ok(s + t),
        Err(e) => Err(e),
    }
}

proof fn lemma_prepend_assoc<V>(s: Seq<V>, t: Seq<V>, r: Result<Seq<V>, Error>)
    ensures
        prepend(s, prepend(t, r)) == prepend(s + t, r),
{
    if let Ok(u) = r {
        assert(s + (t + u) =~= (s + t) + u);
    }
}

spec fn atom_view<A>() -> spec_fn(A) -> A {
    |a: A| a
}

spec fn keyed_view<A>() -> spec_fn(Keyed<A>) -> KeyedV<A> {
    |k: Keyed<A>| k@
}

spec fn location_view<A>() -> spec_fn(CanonLocation<A>) -> CanonLocationV<A> {
    |c: CanonLocation<A>| c@
}

spec fn step_view<A>() -> spec_fn(CanonStep<A>) -> CanonStepV<A> {
    |c: CanonStep<A>| c@
}

spec fn thread_flow_view<A>() -> spec_fn(CanonThreadFlow<A>) -> CanonThreadFlowV<A> {
    |c: CanonThreadFlow<A>| c@
}

spec fn code_flow_view<A>() -> spec_fn(CanonCodeFlow<A>) -> CanonCodeFlowV<A> {
    |c: CanonCodeFlow<A>| c@
}

/// A bag of atoms, sorted.
fn bag_atoms<A: Copy, F: Fn(&A, &A) -> Ordering>(
    v: Vec<A>,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Vec<A>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        r@ == spec_canon_bag(oa, v@),
{
    proof {
        assert(by_view(atom_view(), oa) =~= oa);
        assert(v@.map_values(atom_view()) =~= v@);
    }
    let r = canon_bag::<A, A, F>(v, cmp, Ghost(atom_view()), Ghost(oa));
    proof {
        assert(r@.map_values(atom_view()) =~= r@);
    }
    r
}

fn bag_keyeds<A: Copy, F: Fn(&A, &A) -> Ordering>(
    v: Vec<Keyed<A>>,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Vec<Keyed<A>>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        r@.map_values(keyed_view()) == spec_canon_bag(ord_keyed(oa), v@.map_values(keyed_view())),
{
    let goa = Ghost(oa);
    let c = |x: &Keyed<A>, y: &Keyed<A>| -> (o: Ordering)
        ensures
            o == by_view(keyed_view(), ord_keyed(goa@))(*x, *y),
        { cmp_keyed(x, y, cmp, goa) };
    proof {
        lemma_ord_keyed(oa);
    }
    canon_bag::<Keyed<A>, KeyedV<A>, _>(v, &c, Ghost(keyed_view()), Ghost(ord_keyed(oa)))
}

fn bag_locations<A: Copy, F: Fn(&A, &A) -> Ordering>(
    v: Vec<CanonLocation<A>>,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Vec<CanonLocation<A>>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        r@.map_values(location_view()) == spec_canon_bag(
            ord_location(oa),
            v@.map_values(location_view()),
        ),
{
    let goa = Ghost(oa);
    let c = |x: &CanonLocation<A>, y: &CanonLocation<A>| -> (o: Ordering)
        ensures
            o == by_view(location_view(), ord_location(goa@))(*x, *y),
        { cmp_location(x, y, cmp, goa) };
    proof {
        lemma_ord_location(oa);
    }
    canon_bag::<CanonLocation<A>, CanonLocationV<A>, _>(v, &c, Ghost(location_view()), Ghost(ord_location(oa)))
}

fn bag_thread_flows<A: Copy, F: Fn(&A, &A) -> Ordering>(
    v: Vec<CanonThreadFlow<A>>,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Vec<CanonThreadFlow<A>>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        r@.map_values(thread_flow_view()) == spec_canon_bag(
            ord_thread_flow(oa),
            v@.map_values(thread_flow_view()),
        ),
{
    let goa = Ghost(oa);
    let c = |x: &CanonThreadFlow<A>, y: &CanonThreadFlow<A>| -> (o: Ordering)
        ensures
            o == by_view(thread_flow_view(), ord_thread_flow(goa@))(*x, *y),
        { cmp_thread_flow(x, y, cmp, goa) };
    proof {
        lemma_ord_thread_flow(oa);
    }
    canon_bag::<CanonThreadFlow<A>, CanonThreadFlowV<A>, _>(v, &c, Ghost(thread_flow_view()), Ghost(ord_thread_flow(oa)))
}

fn bag_code_flows<A: Copy, F: Fn(&A, &A) -> Ordering>(
    v: Vec<CanonCodeFlow<A>>,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Vec<CanonCodeFlow<A>>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        r@.map_values(code_flow_view()) == spec_canon_bag(
            ord_code_flow(oa),
            v@.map_values(code_flow_view()),
        ),
{
    let goa = Ghost(oa);
    let c = |x: &CanonCodeFlow<A>, y: &CanonCodeFlow<A>| -> (o: Ordering)
        ensures
            o == by_view(code_flow_view(), ord_code_flow(goa@))(*x, *y),
        { cmp_code_flow(x, y, cmp, goa) };
    proof {
        lemma_ord_code_flow(oa);
    }
    canon_bag::<CanonCodeFlow<A>, CanonCodeFlowV<A>, _>(v, &c, Ghost(code_flow_view()), Ghost(ord_code_flow(oa)))
}

fn bag_results<A: Copy, F: Fn(&A, &A) -> Ordering>(
    v: Vec<CanonResult<A>>,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Vec<CanonResult<A>>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        r@.map_values(result_view()) == spec_canon_bag(ord_result(oa), v@.map_values(result_view())),
        sorted(ord_result_exec(oa), r@),
{
    let goa = Ghost(oa);
    let c = |x: &CanonResult<A>, y: &CanonResult<A>| -> (o: Ordering)
        ensures
            o == by_view(result_view(), ord_result(goa@))(*x, *y),
        { cmp_result(x, y, cmp, goa) };
    proof {
        lemma_ord_result(oa);
    }
    let r = canon_bag::<CanonResult<A>, CanonResultV<A>, _>(v, &c, Ghost(result_view()), Ghost(ord_result(oa)));
    proof {
        assert forall|p: int, q: int| 0 <= p < q < r@.len() implies le(
            ord_result_exec(oa),
            #[trigger] r@[p],
            #[trigger] r@[q],
        ) by {
            assert(le(by_view(result_view(), ord_result(oa)), r@[p], r@[q]));
        }
    }
    r
}

/// The name a logical reference resolves to.
fn canon_ref<A: Copy>(table: &[RawLogical<A>], r: &RawLogicalRef<A>) -> (o: Result<A, Error>)
    ensures
        o == spec_canon_ref(table@, *r),
{
    match r {
        RawLogicalRef::Index(i) => match resolve(table, *i) {
            Ok(l) => Ok(l.fqn),
            Err(e) => Err(e),
        },
        RawLogicalRef::Inline(a) => Ok(*a),
    }
}

fn canon_location<A: Copy, F: Fn(&A, &A) -> Ordering>(
    l: &RawLocation<A>,
    table: &[RawLogical<A>],
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Result<CanonLocation<A>, Error>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        lift(location_view(), r) == spec_canon_location(oa, table@, l@),
{
    let f = |x: &RawLogicalRef<A>| -> (o: Result<A, Error>)
        ensures
            lift(atom_view(), o) == spec_canon_ref(table@, *x),
        { canon_ref(table, x) };
    let names = canon_seq::<RawLogicalRef<A>, A, A, _>(
        &l.logical,
        &f,
        Ghost(atom_view()),
        Ghost(|x: RawLogicalRef<A>| spec_canon_ref(table@, x)),
    )?;
    proof {
        assert(names@.map_values(atom_view()) =~= names@);
    }
    let physical = match &l.physical {
        Some(p) => Some(copy_physical(p)),
        None => None,
    };
    Ok(CanonLocation { physical, logical: bag_atoms(names, cmp, Ghost(oa)) })
}

fn canon_step<A: Copy, F: Fn(&A, &A) -> Ordering>(
    s: &RawStep<A>,
    table: &[RawLogical<A>],
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Result<CanonStep<A>, Error>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        lift(step_view(), r) == spec_canon_step(oa, table@, s@),
{
    let location = match &s.location {
        None => None,
        Some(l) => Some(canon_location(l, table, cmp, Ghost(oa))?),
    };
    Ok(
        CanonStep {
            kinds: bag_atoms(copy_atoms(&s.kinds), cmp, Ghost(oa)),
            location,
            vertex: s.vertex,
            callee: s.callee,
            summarized: s.summarized,
        },
    )
}

fn canon_thread_flow<A: Copy, F: Fn(&A, &A) -> Ordering>(
    f: &RawThreadFlow<A>,
    table: &[RawLogical<A>],
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Result<CanonThreadFlow<A>, Error>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        lift(thread_flow_view(), r) == spec_canon_thread_flow(oa, table@, f@),
{
    if f.steps.is_empty() {
        return Err(Error::EmptyFlow);
    }
    proof {
        assert(f@.steps.map_values(|s: RawStepV<A>| step_order(s)) =~= f.steps@.map_values(
            |s: RawStep<A>| step_order(s@),
        ));
    }
    check_increasing(&f.steps)?;
    let goa = Ghost(oa);
    let g = |s: &RawStep<A>| -> (o: Result<CanonStep<A>, Error>)
        ensures
            lift(step_view(), o) == spec_canon_step(goa@, table@, s@),
        { canon_step(s, table, cmp, goa) };
    proof {
        assert(spec_canon_seq(f@.steps, |s: RawStepV<A>| spec_canon_step(oa, table@, s))
            =~= spec_canon_seq(f.steps@, |s: RawStep<A>| spec_canon_step(oa, table@, s@)));
    }
    let steps = canon_seq::<RawStep<A>, CanonStep<A>, CanonStepV<A>, _>(
        &f.steps,
        &g,
        Ghost(step_view()),
        Ghost(|s: RawStep<A>| spec_canon_step(oa, table@, s@)),
    )?;
    proof {
        assert(steps@.map_values(|x: CanonStep<A>| x@) =~= steps@.map_values(step_view()));
    }
    Ok(CanonThreadFlow::Steps(steps))
}

fn canon_code_flow<A: Copy, F: Fn(&A, &A) -> Ordering>(
    c: &RawCodeFlow<A>,
    table: &[RawLogical<A>],
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Result<CanonCodeFlow<A>, Error>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        lift(code_flow_view(), r) == spec_canon_code_flow(oa, table@, c@),
{
    let goa = Ghost(oa);
    let g = |f: &RawThreadFlow<A>| -> (o: Result<CanonThreadFlow<A>, Error>)
        ensures
            lift(thread_flow_view(), o) == spec_canon_thread_flow(goa@, table@, f@),
        { canon_thread_flow(f, table, cmp, goa) };
    proof {
        assert(spec_canon_seq(
            c@.thread_flows,
            |f: RawThreadFlowV<A>| spec_canon_thread_flow(oa, table@, f),
        ) =~= spec_canon_seq(
            c.thread_flows@,
            |f: RawThreadFlow<A>| spec_canon_thread_flow(oa, table@, f@),
        ));
    }
    let flows = canon_seq::<RawThreadFlow<A>, CanonThreadFlow<A>, CanonThreadFlowV<A>, _>(
        &c.thread_flows,
        &g,
        Ghost(thread_flow_view()),
        Ghost(|f: RawThreadFlow<A>| spec_canon_thread_flow(oa, table@, f@)),
    )?;
    let flows = bag_thread_flows(flows, cmp, Ghost(oa));
    proof {
        assert(flows@.map_values(|t: CanonThreadFlow<A>| t@) =~= flows@.map_values(
            thread_flow_view(),
        ));
    }
    Ok(CanonCodeFlow { thread_flows: flows })
}

/// A bag of atoms, if present, sorted.
fn canon_opt_atoms<A: Copy, F: Fn(&A, &A) -> Ordering>(
    v: &Option<Vec<A>>,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Option<Vec<A>>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        opt_seq(r) == spec_canon_atoms(oa, opt_seq(*v)),
{
    match v {
        Some(v) => Some(bag_atoms(copy_atoms(v), cmp, Ghost(oa))),
        None => None,
    }
}

/// A bag of keyed entries, if present, with each entry's values sorted, then the entries.
fn canon_opt_keyeds<A: Copy, F: Fn(&A, &A) -> Ordering>(
    v: &Option<Vec<Keyed<A>>>,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Option<Vec<Keyed<A>>>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        opt_keyed(r) == spec_canon_keyeds(oa, opt_keyed(*v)),
{
    match v {
        None => None,
        Some(v) => {
            let mut out: Vec<Keyed<A>> = Vec::new();
            let mut i: usize = 0;
            while i < v.len()
                invariant
                    i <= v@.len(),
                    out@.len() == i,
                    total_order(oa),
                    equal_means_eq(oa),
                    computes(*cmp, oa),
                    forall|k: int|
                        0 <= k < i ==> #[trigger] out@[k]@ == spec_canon_keyed(oa, v@[k]@),
                decreases v@.len() - i,
            {
                let values = bag_atoms(copy_atoms(&v[i].values), cmp, Ghost(oa));
                out.push(Keyed { key: v[i].key, values });
                i += 1;
            }
            proof {
                assert(out@.map_values(keyed_view()) =~= spec_canon_seq(
                    v@.map_values(|k: Keyed<A>| k@),
                    |k: KeyedV<A>| spec_canon_keyed(oa, k),
                ));
            }
            let r = bag_keyeds(out, cmp, Ghost(oa));
            proof {
                assert(r@.map_values(|k: Keyed<A>| k@) =~= r@.map_values(keyed_view()));
            }
            Some(r)
        },
    }
}

/// A copy of a bag of physical locations.
fn copy_physicals<A: Copy>(v: &[Physical<A>]) -> (r: Vec<Physical<A>>)
    ensures
        r@ == v@,
{
    let mut r: Vec<Physical<A>> = Vec::new();
    let mut i: usize = 0;
    while i < v.len()
        invariant
            i <= v@.len(),
            r@ == v@.subrange(0, i as int),
        decreases v@.len() - i,
    {
        r.push(copy_physical(&v[i]));
        i += 1;
        proof {
            assert(r@ =~= v@.subrange(0, i as int));
        }
    }
    proof {
        assert(r@ =~= v@);
    }
    r
}

/// An end with its physical locations sorted. It takes the end by value, so its bag is sorted
/// in place.
pub fn canon_end<A, F: Fn(&A, &A) -> Ordering>(
    e: End<A>,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: End<A>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        r@ == spec_canon_end(oa, e@),
{
    let goa = Ghost(oa);
    let c = |x: &Physical<A>, y: &Physical<A>| -> (o: Ordering)
        ensures
            o == by_view(atom_view(), ord_physical(goa@))(*x, *y),
        { cmp_physical(x, y, cmp, goa) };
    proof {
        lemma_ord_physical(oa);
        assert(e.physical@.map_values(atom_view()) =~= e.physical@);
    }
    let physical = canon_bag::<Physical<A>, Physical<A>, _>(
        e.physical,
        &c,
        Ghost(atom_view()),
        Ghost(ord_physical(oa)),
    );
    proof {
        assert(physical@.map_values(atom_view()) =~= physical@);
    }
    End { vertex: e.vertex, owner: e.owner, caller: e.caller, physical, saturating: e.saturating }
}

/// An end, if present, with its physical locations sorted.
fn canon_opt_end<A: Copy, F: Fn(&A, &A) -> Ordering>(
    e: &Option<End<A>>,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Option<End<A>>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        opt_end(r) == match opt_end(*e) {
            Some(e) => Some(spec_canon_end(oa, e)),
            None => None,
        },
{
    match e {
        None => None,
        Some(e) => {
            let copy = End {
                vertex: e.vertex,
                owner: e.owner,
                caller: e.caller,
                physical: copy_physicals(&e.physical),
                saturating: e.saturating,
            };
            Some(canon_end(copy, cmp, Ghost(oa)))
        },
    }
}

fn canon_props<A: Copy, F: Fn(&A, &A) -> Ordering>(
    p: &Props<A>,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Props<A>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        r@ == spec_canon_props(oa, p@),
{
    Props {
        labels: canon_opt_atoms(&p.labels, cmp, Ghost(oa)),
        sink_labels: canon_opt_atoms(&p.sink_labels, cmp, Ghost(oa)),
        vertex: p.vertex,
        vertices: canon_opt_atoms(&p.vertices, cmp, Ghost(oa)),
        source_fns: canon_opt_atoms(&p.source_fns, cmp, Ghost(oa)),
        sink_fns: canon_opt_atoms(&p.sink_fns, cmp, Ghost(oa)),
        tainted_formals: canon_opt_keyeds(&p.tainted_formals, cmp, Ghost(oa)),
        import: p.import,
        saturating: p.saturating,
        source: canon_opt_end(&p.source, cmp, Ghost(oa)),
        sink: canon_opt_end(&p.sink, cmp, Ghost(oa)),
        absorbed: canon_opt_end(&p.absorbed, cmp, Ghost(oa)),
        absorbed_callee: p.absorbed_callee,
        absorbed_argument: p.absorbed_argument,
        call_sites_reached: p.call_sites_reached,
        flow_path_length: p.flow_path_length,
    }
}

fn canon_result_full<A: Copy, F: Fn(&A, &A) -> Ordering>(
    r: &RawResult<A>,
    table: &[RawLogical<A>],
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (res: Result<CanonResult<A>, Error>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        lift(result_view(), res) == spec_canon_result_full(oa, table@, r@),
{
    let goa = Ghost(oa);
    proof {
        assert(spec_canon_seq(r@.locations, |l: RawLocationV<A>| spec_canon_location(oa, table@, l))
            =~= spec_canon_seq(
            r.locations@,
            |l: RawLocation<A>| spec_canon_location(oa, table@, l@),
        ));
        assert(spec_canon_seq(r@.code_flows, |c: RawCodeFlowV<A>| spec_canon_code_flow(oa, table@, c))
            =~= spec_canon_seq(
            r.code_flows@,
            |c: RawCodeFlow<A>| spec_canon_code_flow(oa, table@, c@),
        ));
    }
    let gl = |l: &RawLocation<A>| -> (o: Result<CanonLocation<A>, Error>)
        ensures
            lift(location_view(), o) == spec_canon_location(goa@, table@, l@),
        { canon_location(l, table, cmp, goa) };
    let locations = canon_seq::<RawLocation<A>, CanonLocation<A>, CanonLocationV<A>, _>(
        &r.locations,
        &gl,
        Ghost(location_view()),
        Ghost(|l: RawLocation<A>| spec_canon_location(oa, table@, l@)),
    )?;
    let gc = |c: &RawCodeFlow<A>| -> (o: Result<CanonCodeFlow<A>, Error>)
        ensures
            lift(code_flow_view(), o) == spec_canon_code_flow(goa@, table@, c@),
        { canon_code_flow(c, table, cmp, goa) };
    let code_flows = canon_seq::<RawCodeFlow<A>, CanonCodeFlow<A>, CanonCodeFlowV<A>, _>(
        &r.code_flows,
        &gc,
        Ghost(code_flow_view()),
        Ghost(|c: RawCodeFlow<A>| spec_canon_code_flow(oa, table@, c@)),
    )?;
    let locations = bag_locations(locations, cmp, Ghost(oa));
    let code_flows = bag_code_flows(code_flows, cmp, Ghost(oa));
    proof {
        assert(locations@.map_values(|l: CanonLocation<A>| l@) =~= locations@.map_values(
            location_view(),
        ));
        assert(code_flows@.map_values(|c: CanonCodeFlow<A>| c@) =~= code_flows@.map_values(
            code_flow_view(),
        ));
    }
    Ok(
        CanonResult {
            rule: r.rule,
            kind: r.kind,
            level: r.level,
            locations,
            code_flows,
            props: canon_props(&r.props, cmp, Ghost(oa)),
        },
    )
}

fn canon_result<A: Copy, F: Fn(&A, &A) -> Ordering>(
    r: &RawResult<A>,
    table: &[RawLogical<A>],
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (res: Result<CanonResult<A>, Error>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        lift(result_view(), res) == spec_canon_result(oa, table@, r@),
{
    canon_result_full(r, table, cmp, Ghost(oa))
}

/// A run's canonical results, in file order.
fn run_results<A: Copy, F: Fn(&A, &A) -> Ordering>(
    run: &RawRun<A>,
    cmp: &F,
    Ghost(oa): Ghost<spec_fn(A, A) -> Ordering>,
) -> (r: Result<Vec<CanonResult<A>>, Error>)
    requires
        total_order(oa),
        equal_means_eq(oa),
        computes(*cmp, oa),
    ensures
        lift_vec(result_view(), r) == spec_run_results(oa, run@),
{
    let table: &[RawLogical<A>] = &run.logical;
    let goa = Ghost(oa);
    let g = |x: &RawResult<A>| -> (o: Result<CanonResult<A>, Error>)
        ensures
            lift(result_view(), o) == spec_canon_result(goa@, table@, x@),
        { canon_result(x, table, cmp, goa) };
    proof {
        assert(spec_canon_seq(
            run@.results,
            |r: RawResultV<A>| spec_canon_result(oa, run@.logical, r),
        ) =~= spec_canon_seq(
            run.results@,
            |x: RawResult<A>| spec_canon_result(oa, table@, x@),
        ));
    }
    canon_seq::<RawResult<A>, CanonResult<A>, CanonResultV<A>, _>(
        &run.results,
        &g,
        Ghost(result_view()),
        Ghost(|x: RawResult<A>| spec_canon_result(oa, table@, x@)),
    )
}

} // verus!

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::ghost;

    const RULE: u32 = 100;

    fn by_value(a: &u32, b: &u32) -> Ordering {
        a.cmp(b)
    }

    fn canon(run: &RawRun<u32>) -> Result<Vec<CanonResult<u32>>, Error> {
        canon_run(run, &by_value, ghost())
    }

    fn no_props() -> Props<u32> {
        Props {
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
        }
    }

    /// A location on `line` naming the logical locations `logical`.
    fn location(line: i64, logical: Vec<RawLogicalRef<u32>>) -> RawLocation<u32> {
        RawLocation {
            physical: Some(Physical {
                base: Some(1),
                uri: Some(2),
                region: Region {
                    start_line: Some(line),
                    start_column: None,
                    end_line: None,
                    end_column: None,
                    byte_offset: None,
                    byte_length: None,
                },
                address: None,
            }),
            logical,
        }
    }

    fn result(
        rule: u32,
        locations: Vec<RawLocation<u32>>,
        flows: Vec<RawThreadFlow<u32>>,
    ) -> RawResult<u32> {
        RawResult {
            rule: Some(rule),
            kind: 3,
            level: 4,
            locations,
            code_flows: vec![RawCodeFlow {
                thread_flows: flows,
            }],
            props: Props {
                labels: Some(vec![12, 11]),
                sink_labels: Some(vec![22, 21]),
                vertex: Some(13),
                vertices: Some(vec![17, 16]),
                source_fns: Some(vec![19, 18]),
                sink_fns: Some(vec![20]),
                source: Some(end(23, &[2, 1], Some(false))),
                sink: Some(end(24, &[3], None)),
                absorbed: Some(end(26, &[5, 4], None)),
                absorbed_callee: Some(27),
                absorbed_argument: Some(28),
                call_sites_reached: Some(29),
                flow_path_length: Some(31),
                ..no_props()
            },
        }
    }

    /// An end with vertex `vertex`, physical locations on `lines` and saturating flag `sat`.
    fn end(vertex: u32, lines: &[i64], sat: Option<bool>) -> End<u32> {
        End {
            vertex,
            owner: 25,
            caller: None,
            physical: lines
                .iter()
                .map(|&l| location(l, vec![]).physical.unwrap())
                .collect(),
            saturating: sat,
        }
    }

    fn run(logical: &[u32], results: Vec<RawResult<u32>>) -> RawRun<u32> {
        RawRun {
            logical: logical.iter().map(|&fqn| RawLogical { fqn }).collect(),
            results,
        }
    }

    #[test]
    fn label_bags_sorted() {
        let r = run(&[], vec![result(RULE, vec![], vec![])]);
        let c = canon(&r).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].props.labels, Some(vec![11, 12]));
        assert_eq!(c[0].props.sink_labels, Some(vec![21, 22]));
        assert_eq!(c[0].props.source, Some(end(23, &[1, 2], Some(false))));
        assert_eq!(c[0].props.sink, Some(end(24, &[3], None)));
        assert_eq!(c[0].props.absorbed, Some(end(26, &[4, 5], None)));
        assert_eq!(
            (
                c[0].props.absorbed_callee,
                c[0].props.absorbed_argument,
                c[0].props.call_sites_reached,
                c[0].props.flow_path_length
            ),
            (Some(27), Some(28), Some(29), Some(31))
        );
    }

    #[test]
    fn runs_pooled() {
        use RawLogicalRef::Index;
        // Each run's references resolve against its own table.
        let a = run(
            &[30],
            vec![result(RULE, vec![location(1, vec![Index(0)])], vec![])],
        );
        let b = run(
            &[40],
            vec![result(RULE, vec![location(1, vec![Index(0)])], vec![])],
        );
        let both = canon_runs(&[a.clone(), b.clone()], &by_value, ghost()).unwrap();
        let mut want = canon(&a).unwrap();
        want.extend(canon(&b).unwrap());
        want.sort_by(|x, y| cmp_result(x, y, &by_value, ghost()));
        assert_eq!(both, want);
        assert_eq!(canon_runs(&[b, a], &by_value, ghost()).unwrap(), both);
        let bad = run(
            &[],
            vec![result(RULE, vec![location(1, vec![Index(0)])], vec![])],
        );
        assert_eq!(
            canon_runs(&[bad], &by_value, ghost()),
            Err(Error::OutOfRange)
        );
    }
}
