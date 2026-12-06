//! Checks of the statements, proved from the `spec fn`s alone (no unproved lemma, no stub):
//! that each lemma's and theorem's `requires` can hold, that simple cases come out as they
//! should, and that statements too strong to be true are false.

use crate::canon::*;
use crate::label_pairs::*;
use crate::order::*;
use crate::prims::*;
use crate::theorems::*;
use crate::types::*;
use multiset_diff::sorted;
use order_laws::{lex, lt, total_order};
use std::cmp::Ordering;
use vstd::prelude::*;

verus! {

/// `u32`'s usual order, the atom order of these checks.
spec fn ou() -> spec_fn(u32, u32) -> Ordering {
    |x: u32, y: u32| crate::u32_ord(x, y)
}

// ---------------------------------------------------------------------------
// The requirements on the atom order can hold.

proof fn smoke_u32_order()
    ensures
        total_order(ou()),
        equal_means_eq(ou()),
{
}

// ---------------------------------------------------------------------------
// Primitives.

proof fn smoke_canon_bag_sorts()
    ensures
        spec_canon_bag(ou(), seq![2u32, 1]) == seq![1u32, 2],
        spec_canon_bag(ou(), seq![1u32, 1]) == seq![1u32, 1],
{
    reveal_with_fuel(spec_canon_bag, 3);
    reveal_with_fuel(insert_sorted, 3);
    assert(spec_canon_bag(ou(), seq![2u32, 1]) =~= seq![1u32, 2]);
    assert(spec_canon_bag(ou(), seq![1u32, 1]) =~= seq![1u32, 1]);
}

// ---------------------------------------------------------------------------
// Concrete runs. Atoms: 1 `fail`, 2 `warning`, 10 the rule, 20 and 21 function
// names, 30..=33 step kinds, 40 a URI, 40 and 41 step properties.

spec fn fail() -> u32 { 1 }

spec fn warning() -> u32 { 2 }

spec fn rule() -> u32 { 10 }

spec fn region(line: i64) -> Region {
    Region {
        start_line: Some(line),
        start_column: None,
        end_line: None,
        end_column: None,
        byte_offset: None,
        byte_length: None,
    }
}

spec fn physical(line: i64) -> Physical<u32> {
    Physical { base: None, uri: Some(40), region: region(line), address: None }
}

spec fn no_props() -> PropsV<u32> {
    PropsV {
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

/// A location at `line` naming entry `i` of the table.
spec fn location(line: i64, i: usize) -> RawLocationV<u32> {
    RawLocationV { physical: Some(physical(line)), logical: seq![RawLogicalRef::Index(i)] }
}

/// A step with `executionOrder` `order` and one kind.
spec fn step(order: i64, kind: u32) -> RawStepV<u32> {
    RawStepV {
        order: Some(order),
        kinds: seq![kind],
        location: None,
        vertex: None,
        callee: None,
        summarized: None,
    }
}

/// A C0001-like result: one location naming entry `i`, one code flow of one thread flow.
spec fn result(i: usize, steps: Seq<RawStepV<u32>>) -> RawResultV<u32> {
    RawResultV {
        rule: Some(rule()),
        kind: fail(),
        level: warning(),
        locations: seq![location(1, i)],
        code_flows: seq![RawCodeFlowV { thread_flows: seq![RawThreadFlowV { steps }] }],
        props: no_props(),
    }
}

spec fn table() -> Seq<RawLogical<u32>> {
    seq![RawLogical { fqn: 20u32 }, RawLogical { fqn: 21u32 }]
}

spec fn table_swapped() -> Seq<RawLogical<u32>> {
    seq![RawLogical { fqn: 21u32 }, RawLogical { fqn: 20u32 }]
}

spec fn run(results: Seq<RawResultV<u32>>) -> RawRunV<u32> {
    RawRunV { logical: table(), results }
}

proof fn calc_location(line: i64, i: usize, t: Seq<RawLogical<u32>>, name: u32)
    requires
        i < t.len(),
        t[i as int].fqn == name,
    ensures
        spec_canon_location(ou(), t, location(line, i)) == Ok::<CanonLocationV<u32>, Error>(
            CanonLocationV { physical: Some(physical(line)), logical: seq![name] },
        ),
{
    reveal_with_fuel(spec_canon_bag, 2);
    reveal_with_fuel(spec_all_ok, 2);
    let l = location(line, i);
    let s = spec_canon_seq(l.logical, |r: RawLogicalRef<u32>| spec_canon_ref(t, r));
    assert(s[0] == Ok::<u32, Error>(name));
    assert(s.drop_first().len() == 0);
    assert(spec_all_ok(s) == Ok::<Seq<u32>, Error>(seq![name] + Seq::empty()));
    assert(seq![name] + Seq::<u32>::empty() =~= seq![name]);
    assert(seq![name].drop_first() =~= Seq::<u32>::empty());
    assert(spec_canon_bag(ou(), seq![name]) =~= seq![name]);
}


// ---------------------------------------------------------------------------
// Calculations, each proved by unfolding the definitions.

proof fn calc_all_ok<V>(s: Seq<Result<V, Error>>, v: Seq<V>)
    requires
        s.len() == v.len(),
        forall|k: int| 0 <= k < s.len() ==> #[trigger] s[k] == Ok::<V, Error>(v[k]),
    ensures
        spec_all_ok(s) == Ok::<Seq<V>, Error>(v),
    decreases s.len(),
{
    if s.len() > 0 {
        calc_all_ok(s.drop_first(), v.drop_first());
        assert(seq![v[0]] + v.drop_first() =~= v);
    } else {
        assert(v =~= Seq::<V>::empty());
    }
}

proof fn calc_all_ok_err<V>(s: Seq<Result<V, Error>>, k: int, e: Error)
    requires
        0 <= k < s.len(),
        s[k] == Err::<V, Error>(e),
        forall|j: int| 0 <= j < k ==> (#[trigger] s[j]) is Ok,
    ensures
        spec_all_ok(s) == Err::<Seq<V>, Error>(e),
    decreases k,
{
    if k > 0 {
        calc_all_ok_err(s.drop_first(), k - 1, e);
    }
}

/// A sorted sequence is its own canonical bag.
proof fn calc_bag_sorted<T>(ord: spec_fn(T, T) -> Ordering, s: Seq<T>)
    requires
        sorted(ord, s),
    ensures
        spec_canon_bag(ord, s) == s,
    decreases s.len(),
{
    if s.len() == 0 {
        assert(s =~= Seq::<T>::empty());
    } else {
        let d = s.drop_first();
        assert(sorted(ord, d)) by {
            assert forall|p: int, q: int| 0 <= p < q < d.len() implies order_laws::le(
                ord,
                #[trigger] d[p],
                #[trigger] d[q],
            ) by {
                assert(d[p] == s[p + 1] && d[q] == s[q + 1]);
            }
        }
        calc_bag_sorted(ord, d);
        if d.len() > 0 {
            assert(d[0] == s[1]);
        }
        assert(seq![s[0]] + d =~= s);
    }
}

proof fn calc_bag_one<T>(ord: spec_fn(T, T) -> Ordering, x: T)
    ensures
        spec_canon_bag(ord, seq![x]) == seq![x],
{
    calc_bag_sorted(ord, seq![x]);
}

/// Two equal elements make one canonical bag, whatever the order says of them.
proof fn calc_bag_twice<T>(ord: spec_fn(T, T) -> Ordering, x: T)
    ensures
        spec_canon_bag(ord, seq![x, x]) == seq![x, x],
{
    reveal_with_fuel(insert_sorted, 2);
    calc_bag_one(ord, x);
    assert(seq![x, x].drop_first() =~= seq![x]);
    assert(seq![x].drop_first() =~= Seq::<T>::empty());
    assert(seq![x] + seq![x] =~= seq![x, x]);
}

spec fn canon_step(kind: u32) -> CanonStepV<u32> {
    CanonStepV { kinds: seq![kind], location: None, vertex: None, callee: None, summarized: None }
}

proof fn calc_step(t: Seq<RawLogical<u32>>, order: i64, kind: u32)
    ensures
        spec_canon_step(ou(), t, step(order, kind)) == Ok::<CanonStepV<u32>, Error>(canon_step(kind)),
{
    calc_bag_one(ou(), kind);
}

proof fn calc_flow(t: Seq<RawLogical<u32>>, steps: Seq<RawStepV<u32>>, kinds: Seq<u32>)
    requires
        steps.len() == kinds.len(),
        forall|k: int| 0 <= k < steps.len() ==> #[trigger] steps[k] == step((k + 1) as i64, kinds[k]),
        0 < steps.len() < 100,
    ensures
        spec_canon_thread_flow(ou(), t, RawThreadFlowV { steps }) == Ok::<
            CanonThreadFlowV<u32>,
            Error,
        >(CanonThreadFlowV::Steps(kinds.map_values(|k: u32| canon_step(k)))),
{
    let orders = steps.map_values(|s: RawStepV<u32>| step_order(s));
    assert forall|i: int, j: int|
        0 <= i < j < orders.len() && (#[trigger] orders[i]) is Some && (#[trigger] orders[j]) is Some
            implies orders[i]->Some_0 < orders[j]->Some_0 by {
        assert(steps[i] == step((i + 1) as i64, kinds[i]));
        assert(steps[j] == step((j + 1) as i64, kinds[j]));
    }
    let mapped = spec_canon_seq(steps, |s: RawStepV<u32>| spec_canon_step(ou(), t, s));
    let want = kinds.map_values(|k: u32| canon_step(k));
    assert forall|k: int| 0 <= k < mapped.len() implies #[trigger] mapped[k] == Ok::<
        CanonStepV<u32>,
        Error,
    >(want[k]) by {
        assert(steps[k] == step((k + 1) as i64, kinds[k]));
        calc_step(t, (k + 1) as i64, kinds[k]);
    }
    calc_all_ok(mapped, want);
}

proof fn calc_code_flow(t: Seq<RawLogical<u32>>, f: RawThreadFlowV<u32>, c: CanonThreadFlowV<u32>)
    requires
        spec_canon_thread_flow(ou(), t, f) == Ok::<CanonThreadFlowV<u32>, Error>(c),
    ensures
        spec_canon_code_flow(ou(), t, RawCodeFlowV { thread_flows: seq![f] }) == Ok::<
            CanonCodeFlowV<u32>,
            Error,
        >(CanonCodeFlowV { thread_flows: seq![c] }),
{
    let mapped = spec_canon_seq(
        seq![f],
        |x: RawThreadFlowV<u32>| spec_canon_thread_flow(ou(), t, x),
    );
    calc_all_ok(mapped, seq![c]);
    calc_bag_one(ord_thread_flow(ou()), c);
}

/// The full canonical form of `result(i, steps)`, steps numbered from 1 with these kinds.
spec fn canon_result(name: u32, kinds: Seq<u32>) -> CanonResultV<u32> {
    CanonResultV {
        rule: Some(rule()),
        kind: fail(),
        level: warning(),
        locations: seq![CanonLocationV { physical: Some(physical(1)), logical: seq![name] }],
        code_flows: seq![
            CanonCodeFlowV {
                thread_flows: seq![CanonThreadFlowV::Steps(kinds.map_values(|k: u32| canon_step(k)))],
            },
        ],
        props: no_props(),
    }
}

proof fn calc_result_full(t: Seq<RawLogical<u32>>, i: usize, name: u32, steps: Seq<RawStepV<u32>>, kinds: Seq<u32>)
    requires
        i < t.len(),
        t[i as int].fqn == name,
        steps.len() == kinds.len(),
        forall|k: int| 0 <= k < steps.len() ==> #[trigger] steps[k] == step((k + 1) as i64, kinds[k]),
        0 < steps.len() < 100,
    ensures
        spec_canon_result_full(ou(), t, result(i, steps)) == Ok::<CanonResultV<u32>, Error>(
            canon_result(name, kinds),
        ),
{
    let r = result(i, steps);
    let cl = CanonLocationV { physical: Some(physical(1)), logical: seq![name] };
    calc_location(1, i, t, name);
    let locs = spec_canon_seq(r.locations, |l: RawLocationV<u32>| spec_canon_location(ou(), t, l));
    calc_all_ok(locs, seq![cl]);
    calc_bag_one(ord_location(ou()), cl);
    let f = RawThreadFlowV { steps };
    let cf = CanonCodeFlowV {
        thread_flows: seq![CanonThreadFlowV::Steps(kinds.map_values(|k: u32| canon_step(k)))],
    };
    calc_flow(t, steps, kinds);
    calc_code_flow(t, f, CanonThreadFlowV::Steps(kinds.map_values(|k: u32| canon_step(k))));
    let cfs = spec_canon_seq(r.code_flows, |c: RawCodeFlowV<u32>| spec_canon_code_flow(ou(), t, c));
    calc_all_ok(cfs, seq![cf]);
    calc_bag_one(ord_code_flow(ou()), cf);
    assert(spec_canon_props(ou(), no_props()) == no_props());
}


/// The canonical results of a run whose results' canonical forms are known.
proof fn calc_run(
    t: Seq<RawLogical<u32>>,
    results: Seq<RawResultV<u32>>,
    canon: Seq<CanonResultV<u32>>,
)
    requires
        results.len() == canon.len(),
        forall|k: int|
            0 <= k < results.len() ==> spec_canon_result(ou(), t, #[trigger] results[k])
                == Ok::<CanonResultV<u32>, Error>(canon[k]),
    ensures
        spec_canon_run(ou(), RawRunV { logical: t, results }) == Ok::<
            Seq<CanonResultV<u32>>,
            Error,
        >(spec_canon_bag(ord_result(ou()), canon)),
{
    reveal_with_fuel(spec_pool, 2);
    let run = RawRunV { logical: t, results };
    let mapped = spec_canon_seq(
        results,
        |r: RawResultV<u32>| spec_canon_result(ou(), t, r),
    );
    calc_all_ok(mapped, canon);
    assert(seq![run].drop_first() =~= Seq::<RawRunV<u32>>::empty());
    assert(canon + Seq::<CanonResultV<u32>>::empty() =~= canon);
}

/// Steps numbered 1, 2, 3 with these kinds.
spec fn steps_of(a: u32, m: u32, b: u32) -> Seq<RawStepV<u32>> {
    seq![step(1, a), step(2, m), step(3, b)]
}

proof fn calc_steps_of(a: u32, m: u32, b: u32)
    ensures
        forall|k: int| 0 <= k < 3 ==> #[trigger] steps_of(a, m, b)[k] == step((k + 1) as i64, seq![a, m, b][k]),
{
}

/// `result(0, steps_of(a, m, b))` in `table()`.
proof fn calc_example(a: u32, m: u32, b: u32)
    ensures
        spec_canon_result(ou(), table(), result(0, steps_of(a, m, b))) == Ok::<
            CanonResultV<u32>,
            Error,
        >(canon_result(20, seq![a, m, b])),
{
    calc_steps_of(a, m, b);
    calc_result_full(table(), 0, 20, steps_of(a, m, b), seq![a, m, b]);
}

// ---------------------------------------------------------------------------
// Passes.

/// A run with one well-formed result has a canonical form.
proof fn smoke_one_result_defined()
    ensures
        spec_canon_run(ou(), run(seq![result(0, steps_of(30, 31, 33))])) == Ok::<
            Seq<CanonResultV<u32>>,
            Error,
        >(seq![canon_result(20, seq![30u32, 31, 33])]),
{
    calc_example(30, 31, 33);
    calc_run(table(), seq![result(0, steps_of(30, 31, 33))], seq![canon_result(20, seq![30u32, 31, 33])]);
    calc_bag_one(ord_result(ou()), canon_result(20, seq![30u32, 31, 33]));
}

/// Swapping the table's two entries, and the reference to match, leaves the result as it was.
proof fn smoke_renumbered_result_same()
    ensures
        spec_canon_result(ou(), table(), result(0, steps_of(30, 31, 33))) == spec_canon_result(
            ou(),
            table_swapped(),
            result(1, steps_of(30, 31, 33)),
        ),
{
    calc_steps_of(30, 31, 33);
    calc_result_full(table(), 0, 20, steps_of(30, 31, 33), seq![30u32, 31, 33]);
    calc_result_full(table_swapped(), 1, 20, steps_of(30, 31, 33), seq![30u32, 31, 33]);
}

// ---------------------------------------------------------------------------
// Errors.

proof fn smoke_out_of_range_errs()
    ensures
        spec_canon_run(ou(), run(seq![result(2, steps_of(30, 31, 33))])) == Err::<
            Seq<CanonResultV<u32>>,
            Error,
        >(Error::OutOfRange),
{
    reveal_with_fuel(spec_pool, 2);
    let r = result(2, steps_of(30, 31, 33));
    let l = location(1, 2);
    let refs = spec_canon_seq(l.logical, |x: RawLogicalRef<u32>| spec_canon_ref(table(), x));
    calc_all_ok_err(refs, 0, Error::OutOfRange);
    let locs = spec_canon_seq(r.locations, |x: RawLocationV<u32>| spec_canon_location(ou(), table(), x));
    calc_all_ok_err(locs, 0, Error::OutOfRange);
    let rs = spec_canon_seq(seq![r], |x: RawResultV<u32>| spec_canon_result(ou(), table(), x));
    calc_all_ok_err(rs, 0, Error::OutOfRange);
}

proof fn smoke_not_increasing_errs()
    ensures
        spec_canon_result(
            ou(),
            table(),
            result(0, seq![step(2, 30), step(2, 31), step(3, 33)]),
        ) == Err::<CanonResultV<u32>, Error>(Error::NotIncreasing),
        !spec_increasing(seq![Some(2i64), Some(2)]),
        spec_increasing(seq![Some(1i64), None, Some(2)]),
        spec_increasing(Seq::<Option<i64>>::empty()),
{
    let steps = seq![step(2, 30), step(2, 31), step(3, 33)];
    let r = result(0, steps);
    let f = RawThreadFlowV { steps };
    let orders = steps.map_values(|s: RawStepV<u32>| step_order(s));
    assert(orders[0] == Some(2i64) && orders[1] == Some(2i64));
    assert(spec_canon_thread_flow(ou(), table(), f) == Err::<CanonThreadFlowV<u32>, Error>(Error::NotIncreasing));
    let flows = spec_canon_seq(seq![f], |x: RawThreadFlowV<u32>| spec_canon_thread_flow(ou(), table(), x));
    calc_all_ok_err(flows, 0, Error::NotIncreasing);
    let cfs = spec_canon_seq(r.code_flows, |c: RawCodeFlowV<u32>| spec_canon_code_flow(ou(), table(), c));
    calc_all_ok_err(cfs, 0, Error::NotIncreasing);
    calc_location(1, 0, table(), 20);
    let locs = spec_canon_seq(r.locations, |x: RawLocationV<u32>| spec_canon_location(ou(), table(), x));
    calc_all_ok(locs, seq![CanonLocationV { physical: Some(physical(1)), logical: seq![20u32] }]);
    let o = seq![Some(2i64), Some(2)];
    assert(o[0] is Some && o[1] is Some && !(o[0]->Some_0 < o[1]->Some_0));
}

/// A thread flow with no steps is not SARIF: an error.
proof fn smoke_empty_flow_errs()
    ensures
        spec_canon_result(ou(), table(), result(0, Seq::empty())) == Err::<
            CanonResultV<u32>,
            Error,
        >(Error::EmptyFlow),
{
    let steps = Seq::<RawStepV<u32>>::empty();
    let r = result(0, steps);
    let f = RawThreadFlowV { steps };
    assert(spec_canon_thread_flow(ou(), table(), f) == Err::<CanonThreadFlowV<u32>, Error>(Error::EmptyFlow));
    let flows = spec_canon_seq(seq![f], |x: RawThreadFlowV<u32>| spec_canon_thread_flow(ou(), table(), x));
    calc_all_ok_err(flows, 0, Error::EmptyFlow);
    let cfs = spec_canon_seq(r.code_flows, |c: RawCodeFlowV<u32>| spec_canon_code_flow(ou(), table(), c));
    calc_all_ok_err(cfs, 0, Error::EmptyFlow);
    calc_location(1, 0, table(), 20);
    let locs = spec_canon_seq(r.locations, |x: RawLocationV<u32>| spec_canon_location(ou(), table(), x));
    calc_all_ok(locs, seq![CanonLocationV { physical: Some(physical(1)), logical: seq![20u32] }]);
}


// ---------------------------------------------------------------------------
// Fails: statements too strong to be true are false.

spec fn id() -> spec_fn(u32) -> u32 {
    |x: u32| x
}

/// A sequence is not invariant under swapping two elements `f` tells apart.
proof fn smoke_seq_not_swap_invariant()
    ensures
        !(forall|xs: Seq<u32>, j: int, k: int|
            0 <= j < k < xs.len() ==> #[trigger] spec_canon_seq(xs.update(j, xs[k]).update(k, xs[j]), id())
                == #[trigger] spec_canon_seq(xs, id())),
{
    let xs = seq![1u32, 2];
    let ys = xs.update(0, xs[1]).update(1, xs[0]);
    assert(spec_canon_seq(ys, id())[0] == 2);
    assert(spec_canon_seq(xs, id())[0] == 1);
}

/// The canonical results of a run of one example result, in full.
proof fn calc_run_one(a: u32, m: u32, b: u32)
    ensures
        spec_canon_run(ou(), run(seq![result(0, steps_of(a, m, b))])) == Ok::<
            Seq<CanonResultV<u32>>,
            Error,
        >(seq![canon_result(20, seq![a, m, b])]),
{
    calc_example(a, m, b);
    let x = canon_result(20, seq![a, m, b]);
    calc_run(table(), seq![result(0, steps_of(a, m, b))], seq![x]);
    calc_bag_one(ord_result(ou()), x);
}

/// Swapping two differing steps of a thread flow changes the result.
proof fn smoke_swapped_steps_differ()
    ensures
        spec_canon_run(ou(), run(seq![result(0, steps_of(30, 31, 33))])) != spec_canon_run(
            ou(),
            run(seq![result(0, steps_of(31, 30, 33))]),
        ),
{
    hide(spec_canon_run);
    hide(spec_canon_result);
    calc_run_one(30, 31, 33);
    calc_run_one(31, 30, 33);
    let x = canon_result(20, seq![30u32, 31, 33]);
    let y = canon_result(20, seq![31u32, 30, 33]);
    let sx = seq![30u32, 31, 33].map_values(|k: u32| canon_step(k));
    let sy = seq![31u32, 30, 33].map_values(|k: u32| canon_step(k));
    assert(sx[0].kinds[0] != sy[0].kinds[0]);
    assert(x.code_flows[0].thread_flows[0] != y.code_flows[0].thread_flows[0]);
    assert(seq![x][0] != seq![y][0]);
}

/// The canonical results of a run of the same example result twice.
proof fn calc_run_twice(c: CanonResultV<u32>)
    requires
        spec_canon_result(ou(), table(), result(0, steps_of(30, 31, 33))) == Ok::<
            CanonResultV<u32>,
            Error,
        >(c),
    ensures
        spec_canon_run(
            ou(),
            run(seq![result(0, steps_of(30, 31, 33)), result(0, steps_of(30, 31, 33))]),
        ) == Ok::<Seq<CanonResultV<u32>>, Error>(seq![c, c]),
        spec_canon_run(ou(), run(seq![result(0, steps_of(30, 31, 33))])) == Ok::<
            Seq<CanonResultV<u32>>,
            Error,
        >(seq![c]),
{
    hide(spec_canon_result);
    hide(spec_canon_result_full);
    let r = result(0, steps_of(30, 31, 33));
    calc_run(table(), seq![r, r], seq![c, c]);
    calc_run(table(), seq![r], seq![c]);
    calc_bag_twice(ord_result(ou()), c);
    calc_bag_one(ord_result(ou()), c);
}

/// Deleting one of two equal results changes the canonical results.
proof fn smoke_deleted_duplicate_differs()
    ensures
        spec_canon_run(
            ou(),
            run(seq![result(0, steps_of(30, 31, 33)), result(0, steps_of(30, 31, 33))]),
        ) != spec_canon_run(ou(), run(seq![result(0, steps_of(30, 31, 33))])),
{
    hide(spec_canon_run);
    hide(spec_canon_result);
    calc_example(30, 31, 33);
    let c = canon_result(20, seq![30u32, 31, 33]);
    calc_run_twice(c);
    assert(seq![c, c].len() != seq![c].len());
}

/// Two results that differ only in one region's start line are not `Equal`.
proof fn smoke_region_line_not_equal()
    ensures
        ord_result(ou())(
            canon_result(20, seq![30u32, 31, 33]),
            CanonResultV {
                locations: seq![CanonLocationV { physical: Some(physical(2)), logical: seq![20u32] }],
                ..canon_result(20, seq![30u32, 31, 33])
            },
        ) != Ordering::Equal,
{
    let x = canon_result(20, seq![30u32, 31, 33]);
    let lx = x.locations[0];
    let ly = CanonLocationV { physical: Some(physical(2)), logical: seq![20u32] };
    assert(ord_region()(region(1), region(2)) == Ordering::Less);
    assert(ord_physical(ou())(physical(1), physical(2)) == Ordering::Less);
    assert(ord_location(ou())(lx, ly) == Ordering::Less);
    assert(lex(ord_location(ou()), x.locations, seq![ly]) == Ordering::Less);
}

// ---------------------------------------------------------------------------
// Each lemma's and theorem's `requires` can hold. (`u32`'s order covers the requirements on an
// atom order: `smoke_u32_order`.)

proof fn smoke_permutation_requires()
    ensures
        renumbered_table(table(), table_swapped(), seq![1int, 0]),
        is_permutation(seq![1int, 0], 2),
        sorted(ou(), seq![1u32, 2]),
        seq![1u32, 2].to_multiset() == seq![2u32, 1].to_multiset(),
        seq![2u32, 1][seq![1int, 0][0]] == seq![1u32, 2][0],
        seq![2u32, 1][seq![1int, 0][1]] == seq![1u32, 2][1],
        id()(seq![1u32, 2][0]) != id()(seq![1u32, 2][1]),
{
    broadcast use vstd::seq_lib::group_to_multiset_ensures;

    assert(seq![1u32, 2].to_multiset() =~= seq![2u32, 1].to_multiset()) by {
        assert(seq![1u32, 2] =~= seq![1u32].push(2));
        assert(seq![2u32, 1] =~= seq![2u32].push(1));
        assert(seq![1u32] =~= Seq::<u32>::empty().push(1));
        assert(seq![2u32] =~= Seq::<u32>::empty().push(2));
    }
}

/// `theorem_diff_empty_iff_equal`'s sortedness: sequences of up to one result are sorted.
proof fn smoke_diff_requires(a: &[CanonResult<u32>])
    requires
        a@.len() <= 1,
    ensures
        sorted(ord_result_exec(ou()), a@),
{
}

/// Identity permutations of a one-element sequence.
proof fn calc_bag_rel_one<T>(x: T, y: T, rel: spec_fn(T, T) -> bool)
    requires
        rel(x, y),
    ensures
        bag_rel(seq![x], seq![y], rel),
{
    let pi = seq![0int];
    let (xs, ys) = (seq![x], seq![y]);
    assert(is_permutation(pi, xs.len()));
    assert forall|k: int| 0 <= k < xs.len() implies rel(xs[k], ys[#[trigger] pi[k]]) by {
        assert(xs[k] == x && pi[k] == 0 && ys[0] == y);
    }
    assert(is_permutation(pi, xs.len()) && ys.len() == xs.len() && forall|k: int|
        0 <= k < xs.len() ==> rel(xs[k], ys[#[trigger] pi[k]]));
}

/// The swap of a two-element sequence.
proof fn calc_bag_rel_swap<T>(x: T, y: T, rel: spec_fn(T, T) -> bool)
    requires
        rel(x, x),
        rel(y, y),
    ensures
        bag_rel(seq![x, y], seq![y, x], rel),
{
    let pi = seq![1int, 0];
    let (xs, ys) = (seq![x, y], seq![y, x]);
    assert(is_permutation(pi, xs.len()));
    assert forall|k: int| 0 <= k < xs.len() implies rel(xs[k], ys[#[trigger] pi[k]]) by {
        if k == 0 {
            assert(xs[k] == x && pi[k] == 1 && ys[1] == x);
        } else {
            assert(xs[k] == y && pi[k] == 0 && ys[0] == y);
        }
    }
    assert(is_permutation(pi, xs.len()) && ys.len() == xs.len() && forall|k: int|
        0 <= k < xs.len() ==> rel(xs[k], ys[#[trigger] pi[k]]));
}

proof fn calc_result_permuted_self(r: RawResultV<u32>)
    requires
        r == result(0, steps_of(30, 31, 33)) || r == result(0, steps_of(30, 32, 33)),
    ensures
        result_permuted(r, r),
{
    let l = r.locations[0];
    calc_bag_rel_one(l.logical[0], l.logical[0], same());
    calc_bag_rel_one(l, l, |a: RawLocationV<u32>, b: RawLocationV<u32>| location_permuted(a, b));
    let f = r.code_flows[0].thread_flows[0];
    assert forall|k: int| 0 <= k < f.steps.len() implies step_permuted(
        #[trigger] f.steps[k],
        f.steps[k],
    ) by {
        let s = f.steps[k];
        assert(s.kinds.len() == 1);
        assert(s.kinds =~= seq![s.kinds[0]]);
        calc_bag_rel_one(s.kinds[0], s.kinds[0], same());
    }
    calc_bag_rel_one(f, f, |a: RawThreadFlowV<u32>, b: RawThreadFlowV<u32>| thread_flow_permuted(a, b));
    let c = r.code_flows[0];
    calc_bag_rel_one(c, c, |a: RawCodeFlowV<u32>, b: RawCodeFlowV<u32>| code_flow_permuted(a, b));
}

/// A run with two results, and the same run with its results reversed.
proof fn smoke_permuted_bags_holds()
    ensures
        permuted_bags(
            seq![run(seq![result(0, steps_of(30, 31, 33)), result(0, steps_of(30, 32, 33))])],
            seq![run(seq![result(0, steps_of(30, 32, 33)), result(0, steps_of(30, 31, 33))])],
        ),
{
    let r1 = result(0, steps_of(30, 31, 33));
    let r2 = result(0, steps_of(30, 32, 33));
    calc_result_permuted_self(r1);
    calc_result_permuted_self(r2);
    let x = run(seq![r1, r2]);
    let y = run(seq![r2, r1]);
    calc_bag_rel_swap(r1, r2, |a: RawResultV<u32>, b: RawResultV<u32>| result_permuted(a, b));
    calc_bag_rel_one(x, y, |a: RawRunV<u32>, b: RawRunV<u32>| run_permuted(a, b));
}

/// A run with its two-entry table swapped and its reference rewritten to match.
proof fn smoke_renumbered_holds()
    ensures
        renumbered(
            run(seq![result(0, steps_of(30, 31, 33))]),
            RawRunV { logical: table_swapped(), results: seq![result(1, steps_of(30, 31, 33))] },
        ),
{
    let pi = seq![1int, 0];
    let x = run(seq![result(0, steps_of(30, 31, 33))]);
    let y = RawRunV { logical: table_swapped(), results: seq![result(1, steps_of(30, 31, 33))] };
    let (rx, ry) = (x.results[0], y.results[0]);
    let f = rx.code_flows[0].thread_flows[0];
    assert forall|k: int| 0 <= k < f.steps.len() implies step_renumbered(
        pi,
        2,
        #[trigger] f.steps[k],
        ry.code_flows[0].thread_flows[0].steps[k],
    ) by {}
    assert(thread_flow_renumbered(pi, 2, f, ry.code_flows[0].thread_flows[0]));
    assert(code_flow_renumbered(pi, 2, rx.code_flows[0], ry.code_flows[0]));
    assert(location_renumbered(pi, 2, rx.locations[0], ry.locations[0]));
    assert(result_renumbered(pi, 2, rx, ry));
    assert(run_renumbered(pi, x, y));
}

/// `theorem_canon_invariant`'s requirement holds of a renumbering followed by a permutation.
proof fn smoke_rewritten_holds()
    ensures
        rewritten(
            seq![run(seq![result(0, steps_of(30, 31, 33)), result(0, steps_of(30, 32, 33))])],
            seq![run(seq![result(0, steps_of(30, 32, 33)), result(0, steps_of(30, 31, 33))])],
        ),
        rewritten(
            seq![run(seq![result(0, steps_of(30, 31, 33))])],
            seq![RawRunV { logical: table_swapped(), results: seq![result(1, steps_of(30, 31, 33))] }],
        ),
{
    let xs = seq![run(seq![result(0, steps_of(30, 31, 33)), result(0, steps_of(30, 32, 33))])];
    let ys = seq![run(seq![result(0, steps_of(30, 32, 33)), result(0, steps_of(30, 31, 33))])];
    smoke_permuted_bags_holds();
    let chain = seq![xs, ys];
    assert(one_step(chain[0], chain[1]));
    assert(is_chain(chain));
    let us = seq![run(seq![result(0, steps_of(30, 31, 33))])];
    let vs = seq![RawRunV { logical: table_swapped(), results: seq![result(1, steps_of(30, 31, 33))] }];
    smoke_renumbered_holds();
    assert(renumbered_runs(us, vs));
    let chain2 = seq![us, vs];
    assert(one_step(chain2[0], chain2[1]));
    assert(is_chain(chain2));
}

// ---------------------------------------------------------------------------
// Step properties: a step's `taintVertex`, `callee` and `summarized` are part of what it is
// compared by.

/// A step with `executionOrder` `order`, one kind, and these properties.
spec fn step_props(
    order: i64,
    kind: u32,
    vertex: Option<u32>,
    callee: Option<u32>,
    summarized: Option<bool>,
) -> RawStepV<u32> {
    RawStepV { order: Some(order), kinds: seq![kind], location: None, vertex, callee, summarized }
}

spec fn canon_step_props(
    kind: u32,
    vertex: Option<u32>,
    callee: Option<u32>,
    summarized: Option<bool>,
) -> CanonStepV<u32> {
    CanonStepV { kinds: seq![kind], location: None, vertex, callee, summarized }
}

/// Steps numbered 1, 2, 3 with kinds 30, 31, 33, step `k` with `taintVertex` `v[k]`, `callee`
/// `c[k]` and `summarized` `s[k]`.
spec fn prop_steps(v: Seq<Option<u32>>, c: Seq<Option<u32>>, s: Seq<Option<bool>>) -> Seq<RawStepV<u32>> {
    seq![step_props(1, 30, v[0], c[0], s[0]), step_props(2, 31, v[1], c[1], s[1]), step_props(3, 33, v[2], c[2], s[2])]
}

spec fn canon_prop_steps(v: Seq<Option<u32>>, c: Seq<Option<u32>>, s: Seq<Option<bool>>) -> Seq<CanonStepV<u32>> {
    seq![canon_step_props(30, v[0], c[0], s[0]), canon_step_props(31, v[1], c[1], s[1]), canon_step_props(33, v[2], c[2], s[2])]
}

spec fn none3<T>() -> Seq<Option<T>> {
    seq![None, None, None]
}

/// `canon_result` with these canonical steps.
spec fn canon_result_of(name: u32, steps: Seq<CanonStepV<u32>>) -> CanonResultV<u32> {
    CanonResultV {
        rule: Some(rule()),
        kind: fail(),
        level: warning(),
        locations: seq![CanonLocationV { physical: Some(physical(1)), logical: seq![name] }],
        code_flows: seq![CanonCodeFlowV { thread_flows: seq![CanonThreadFlowV::Steps(steps)] }],
        props: no_props(),
    }
}

proof fn calc_step_props(
    t: Seq<RawLogical<u32>>,
    order: i64,
    kind: u32,
    vertex: Option<u32>,
    callee: Option<u32>,
    summarized: Option<bool>,
)
    ensures
        spec_canon_step(ou(), t, step_props(order, kind, vertex, callee, summarized)) == Ok::<CanonStepV<u32>, Error>(
            canon_step_props(kind, vertex, callee, summarized),
        ),
{
    calc_bag_one(ou(), kind);
}

/// `calc_flow` for steps with any properties.
proof fn calc_flow_of(t: Seq<RawLogical<u32>>, steps: Seq<RawStepV<u32>>, canon: Seq<CanonStepV<u32>>)
    requires
        steps.len() == canon.len(),
        forall|k: int|
            0 <= k < steps.len() ==> (#[trigger] steps[k]).order == Some((k + 1) as i64)
                && spec_canon_step(ou(), t, steps[k]) == Ok::<CanonStepV<u32>, Error>(canon[k]),
        0 < steps.len() < 100,
    ensures
        spec_canon_thread_flow(ou(), t, RawThreadFlowV { steps }) == Ok::<
            CanonThreadFlowV<u32>,
            Error,
        >(CanonThreadFlowV::Steps(canon)),
{
    let orders = steps.map_values(|s: RawStepV<u32>| step_order(s));
    assert forall|i: int, j: int|
        0 <= i < j < orders.len() && (#[trigger] orders[i]) is Some && (#[trigger] orders[j]) is Some
            implies orders[i]->Some_0 < orders[j]->Some_0 by {
        assert(steps[i].order == Some((i + 1) as i64));
        assert(steps[j].order == Some((j + 1) as i64));
    }
    let mapped = spec_canon_seq(steps, |s: RawStepV<u32>| spec_canon_step(ou(), t, s));
    assert forall|k: int| 0 <= k < mapped.len() implies #[trigger] mapped[k] == Ok::<
        CanonStepV<u32>,
        Error,
    >(canon[k]) by {
        assert(steps[k].order == Some((k + 1) as i64));
    }
    calc_all_ok(mapped, canon);
}

/// `calc_result_full` for steps with any properties.
proof fn calc_result_full_of(
    t: Seq<RawLogical<u32>>,
    i: usize,
    name: u32,
    steps: Seq<RawStepV<u32>>,
    canon: Seq<CanonStepV<u32>>,
)
    requires
        i < t.len(),
        t[i as int].fqn == name,
        spec_canon_thread_flow(ou(), t, RawThreadFlowV { steps }) == Ok::<
            CanonThreadFlowV<u32>,
            Error,
        >(CanonThreadFlowV::Steps(canon)),
    ensures
        spec_canon_result_full(ou(), t, result(i, steps)) == Ok::<CanonResultV<u32>, Error>(
            canon_result_of(name, canon),
        ),
{
    let r = result(i, steps);
    let cl = CanonLocationV { physical: Some(physical(1)), logical: seq![name] };
    calc_location(1, i, t, name);
    let locs = spec_canon_seq(r.locations, |l: RawLocationV<u32>| spec_canon_location(ou(), t, l));
    calc_all_ok(locs, seq![cl]);
    calc_bag_one(ord_location(ou()), cl);
    let f = RawThreadFlowV { steps };
    let cf = CanonCodeFlowV { thread_flows: seq![CanonThreadFlowV::Steps(canon)] };
    calc_code_flow(t, f, CanonThreadFlowV::Steps(canon));
    let cfs = spec_canon_seq(r.code_flows, |c: RawCodeFlowV<u32>| spec_canon_code_flow(ou(), t, c));
    calc_all_ok(cfs, seq![cf]);
    calc_bag_one(ord_code_flow(ou()), cf);
    assert(spec_canon_props(ou(), no_props()) == no_props());
}

/// `result(0, prop_steps(v, c, s))` in `table()`.
proof fn calc_prop_example(v: Seq<Option<u32>>, c: Seq<Option<u32>>, s: Seq<Option<bool>>)
    requires
        v.len() == 3,
        c.len() == 3,
        s.len() == 3,
    ensures
        spec_canon_result(ou(), table(), result(0, prop_steps(v, c, s))) == Ok::<
            CanonResultV<u32>,
            Error,
        >(canon_result_of(20, canon_prop_steps(v, c, s))),
{
    let steps = prop_steps(v, c, s);
    let canon = canon_prop_steps(v, c, s);
    calc_step_props(table(), 1, 30, v[0], c[0], s[0]);
    calc_step_props(table(), 2, 31, v[1], c[1], s[1]);
    calc_step_props(table(), 3, 33, v[2], c[2], s[2]);
    assert forall|k: int| 0 <= k < steps.len() implies (#[trigger] steps[k]).order == Some((k + 1) as i64)
        && spec_canon_step(ou(), table(), steps[k]) == Ok::<CanonStepV<u32>, Error>(canon[k]) by {
        if k == 0 {
        } else if k == 1 {
        } else {
            assert(k == 2);
        }
    }
    calc_flow_of(table(), steps, canon);
    calc_result_full_of(table(), 0, 20, steps, canon);
}

/// The canonical results of a run of `result(0, prop_steps(v, c, s))`, in full.
proof fn calc_prop_run_one(v: Seq<Option<u32>>, c: Seq<Option<u32>>, s: Seq<Option<bool>>)
    requires
        v.len() == 3,
        c.len() == 3,
        s.len() == 3,
    ensures
        spec_canon_run(ou(), run(seq![result(0, prop_steps(v, c, s))])) == Ok::<
            Seq<CanonResultV<u32>>,
            Error,
        >(seq![canon_result_of(20, canon_prop_steps(v, c, s))]),
{
    calc_prop_example(v, c, s);
    let x = canon_result_of(20, canon_prop_steps(v, c, s));
    calc_run(table(), seq![result(0, prop_steps(v, c, s))], seq![x]);
    calc_bag_one(ord_result(ou()), x);
}

/// Passes: a canonical step keeps the raw step's properties, with and without a location.
proof fn smoke_step_props_kept()
    ensures
        spec_canon_step(ou(), table(), step_props(1, 30, Some(40), Some(41), None)) == Ok::<
            CanonStepV<u32>,
            Error,
        >(
            CanonStepV {
                kinds: seq![30u32],
                location: None,
                vertex: Some(40u32),
                callee: Some(41u32),
                summarized: None,
            },
        ),
        spec_canon_step(
            ou(),
            table(),
            RawStepV { location: Some(location(1, 0)), ..step_props(1, 30, Some(40), Some(41), None) },
        ) == Ok::<CanonStepV<u32>, Error>(
            CanonStepV {
                kinds: seq![30u32],
                location: Some(CanonLocationV { physical: Some(physical(1)), logical: seq![20u32] }),
                vertex: Some(40u32),
                callee: Some(41u32),
                summarized: None,
            },
        ),
{
    calc_step_props(table(), 1, 30, Some(40), Some(41), None);
    calc_location(1, 0, table(), 20);
}

/// Passes: a canonical step keeps the raw step's `summarized` as it is, whether `true`,
/// `false` or absent.
proof fn smoke_step_summarized_kept()
    ensures
        spec_canon_step(ou(), table(), step_props(1, 30, None, None, Some(true))) == Ok::<
            CanonStepV<u32>,
            Error,
        >(canon_step_props(30, None, None, Some(true))),
        spec_canon_step(ou(), table(), step_props(1, 30, None, None, Some(false))) == Ok::<
            CanonStepV<u32>,
            Error,
        >(canon_step_props(30, None, None, Some(false))),
        spec_canon_step(ou(), table(), step_props(1, 30, None, None, None)) == Ok::<
            CanonStepV<u32>,
            Error,
        >(canon_step_props(30, None, None, None)),
{
    calc_step_props(table(), 1, 30, None, None, Some(true));
    calc_step_props(table(), 1, 30, None, None, Some(false));
    calc_step_props(table(), 1, 30, None, None, None);
}

/// Passes: steps are ordered by `summarized` after their other properties: absent, then
/// `false`, then `true`.
proof fn smoke_step_summarized_ordered()
    ensures
        ord_step(ou())(canon_step_props(30, None, None, None), canon_step_props(30, None, None, Some(false)))
            == Ordering::Less,
        ord_step(ou())(canon_step_props(30, None, None, Some(false)), canon_step_props(30, None, None, Some(true)))
            == Ordering::Less,
        ord_step(ou())(canon_step_props(30, None, None, Some(true)), canon_step_props(30, None, None, None))
            == Ordering::Greater,
        ord_step(ou())(canon_step_props(30, None, Some(40), Some(true)), canon_step_props(30, None, Some(41), None))
            == Ordering::Less,
{
    reveal_with_fuel(lex, 2);
    assert(seq![30u32].drop_first() =~= Seq::<u32>::empty());
    assert(lex(ou(), seq![30u32], seq![30u32]) == Ordering::Equal);
}

/// Passes: steps are ordered by their properties after their kinds.
proof fn smoke_step_props_ordered()
    ensures
        ord_step(ou())(canon_step_props(30, Some(40), None, None), canon_step_props(30, Some(41), None, None))
            == Ordering::Less,
        ord_step(ou())(canon_step_props(30, None, None, None), canon_step_props(30, Some(40), None, None))
            != Ordering::Equal,
        ord_step(ou())(canon_step_props(30, None, Some(40), None), canon_step_props(30, None, Some(41), None))
            != Ordering::Equal,
        ord_step(ou())(canon_step_props(30, Some(41), None, None), canon_step_props(31, Some(40), None, None))
            == Ordering::Less,
{
    reveal_with_fuel(lex, 2);
    assert(seq![30u32].drop_first() =~= Seq::<u32>::empty());
    assert(lex(ou(), seq![30u32], seq![30u32]) == Ordering::Equal);
    assert(lex(ou(), seq![30u32], seq![31u32]) == Ordering::Less);
}

/// Passes: an interior step's properties are compared.
proof fn smoke_interior_props_compared()
    ensures
        spec_canon_result(ou(), table(), result(0, prop_steps(seq![None, Some(40u32), None], none3(), none3())))
            != spec_canon_result(
            ou(),
            table(),
            result(0, prop_steps(seq![None, Some(41u32), None], none3(), none3())),
        ),
{
    hide(spec_canon_result);
    let (v, w) = (seq![None, Some(40u32), None], seq![None, Some(41u32), None]);
    calc_prop_example(v, none3(), none3());
    calc_prop_example(w, none3(), none3());
    let (a, b) = (canon_result_of(20, canon_prop_steps(v, none3(), none3())), canon_result_of(20, canon_prop_steps(w, none3(), none3())));
    let (sa, sb) = (canon_prop_steps(v, none3(), none3()), canon_prop_steps(w, none3(), none3()));
    assert(sa[1] != sb[1]);
    assert(CanonThreadFlowV::Steps(sa) != CanonThreadFlowV::Steps(sb));
    assert(a.code_flows[0].thread_flows[0] != b.code_flows[0].thread_flows[0]);
}

/// Fails: the step relations hold only of steps with equal properties, and the canonical
/// results tell apart two runs that differ only in a step's `callee`, so no rewrite that the
/// invariance theorem allows may change a property.
proof fn smoke_step_relations_need_props()
    ensures
        !step_permuted(step_props(1, 30, Some(40), None, None), step_props(1, 30, Some(41), None, None)),
        !step_renumbered(seq![0int, 1], 2, step_props(1, 30, Some(40), None, None), step_props(1, 30, Some(41), None, None)),
        spec_canon_run(ou(), run(seq![result(0, prop_steps(none3(), seq![None, Some(40u32), None], none3()))]))
            != spec_canon_run(
            ou(),
            run(seq![result(0, prop_steps(none3(), seq![None, Some(41u32), None], none3()))]),
        ),
{
    hide(spec_canon_run);
    hide(spec_canon_result);
    let (c, d) = (seq![None, Some(40u32), None], seq![None, Some(41u32), None]);
    calc_prop_run_one(none3(), c, none3());
    calc_prop_run_one(none3(), d, none3());
    let (x, y) = (canon_result_of(20, canon_prop_steps(none3(), c, none3())), canon_result_of(20, canon_prop_steps(none3(), d, none3())));
    let (sx, sy) = (canon_prop_steps(none3(), c, none3()), canon_prop_steps(none3(), d, none3()));
    assert(sx[1] != sy[1]);
    assert(CanonThreadFlowV::Steps(sx) != CanonThreadFlowV::Steps(sy));
    assert(x.code_flows[0].thread_flows[0] != y.code_flows[0].thread_flows[0]);
    assert(seq![x][0] != seq![y][0]);
}

/// Fails: the step relations hold only of steps with equal `summarized`, and the canonical
/// results tell apart two runs that differ only in a step's `summarized`, `true` against
/// absent and `true` against `false`, so no rewrite that the invariance theorem allows may
/// add, drop or flip it.
proof fn smoke_step_relations_need_summarized()
    ensures
        !step_permuted(step_props(1, 30, None, None, Some(true)), step_props(1, 30, None, None, None)),
        !step_permuted(step_props(1, 30, None, None, Some(true)), step_props(1, 30, None, None, Some(false))),
        !step_renumbered(seq![0int, 1], 2, step_props(1, 30, None, None, Some(true)), step_props(1, 30, None, None, None)),
        !step_renumbered(
            seq![0int, 1],
            2,
            step_props(1, 30, None, None, Some(true)),
            step_props(1, 30, None, None, Some(false)),
        ),
        spec_canon_run(ou(), run(seq![result(0, prop_steps(none3(), none3(), seq![None, Some(true), None]))]))
            != spec_canon_run(ou(), run(seq![result(0, prop_steps(none3(), none3(), none3()))])),
        spec_canon_run(ou(), run(seq![result(0, prop_steps(none3(), none3(), seq![None, Some(true), None]))]))
            != spec_canon_run(
            ou(),
            run(seq![result(0, prop_steps(none3(), none3(), seq![None, Some(false), None]))]),
        ),
{
    hide(spec_canon_run);
    hide(spec_canon_result);
    let (t, n, f) = (seq![None, Some(true), None], none3::<bool>(), seq![None, Some(false), None]);
    calc_prop_run_one(none3(), none3(), t);
    calc_prop_run_one(none3(), none3(), n);
    calc_prop_run_one(none3(), none3(), f);
    let (st, sn, sf) = (
        canon_prop_steps(none3(), none3(), t),
        canon_prop_steps(none3(), none3(), n),
        canon_prop_steps(none3(), none3(), f),
    );
    let (xt, xn, xf) = (canon_result_of(20, st), canon_result_of(20, sn), canon_result_of(20, sf));
    assert(st[1] != sn[1]);
    assert(st[1] != sf[1]);
    assert(CanonThreadFlowV::Steps(st) != CanonThreadFlowV::Steps(sn));
    assert(CanonThreadFlowV::Steps(st) != CanonThreadFlowV::Steps(sf));
    assert(xt.code_flows[0].thread_flows[0] != xn.code_flows[0].thread_flows[0]);
    assert(xt.code_flows[0].thread_flows[0] != xf.code_flows[0].thread_flows[0]);
    assert(seq![xt][0] != seq![xn][0]);
    assert(seq![xt][0] != seq![xf][0]);
}

/// A result of one-kind steps with no location is a permutation of itself.
proof fn calc_result_permuted_self_of(steps: Seq<RawStepV<u32>>)
    requires
        forall|k: int| 0 <= k < steps.len() ==> (#[trigger] steps[k]).kinds.len() == 1 && steps[k].location is None,
    ensures
        result_permuted(result(0, steps), result(0, steps)),
{
    let r = result(0, steps);
    let l = r.locations[0];
    calc_bag_rel_one(l.logical[0], l.logical[0], same());
    calc_bag_rel_one(l, l, |a: RawLocationV<u32>, b: RawLocationV<u32>| location_permuted(a, b));
    let f = r.code_flows[0].thread_flows[0];
    assert forall|k: int| 0 <= k < f.steps.len() implies step_permuted(
        #[trigger] f.steps[k],
        f.steps[k],
    ) by {
        let s = f.steps[k];
        assert(s.kinds.len() == 1);
        assert(s.kinds =~= seq![s.kinds[0]]);
        calc_bag_rel_one(s.kinds[0], s.kinds[0], same());
    }
    calc_bag_rel_one(f, f, |a: RawThreadFlowV<u32>, b: RawThreadFlowV<u32>| thread_flow_permuted(a, b));
    let c = r.code_flows[0];
    calc_bag_rel_one(c, c, |a: RawCodeFlowV<u32>, b: RawCodeFlowV<u32>| code_flow_permuted(a, b));
}

/// Not vacuous: `smoke_permuted_bags_holds` with a `taintVertex`, a `callee` and a `summarized`
/// on the steps.
proof fn smoke_permuted_bags_holds_props()
    ensures
        permuted_bags(
            seq![run(seq![
                result(0, prop_steps(seq![Some(40u32), Some(41), Some(40)], seq![Some(41u32), None, Some(40)], seq![None, Some(true), None])),
                result(0, prop_steps(seq![Some(41u32), Some(40), None], seq![Some(40u32), Some(41), Some(41)], seq![Some(false), None, None])),
            ])],
            seq![run(seq![
                result(0, prop_steps(seq![Some(41u32), Some(40), None], seq![Some(40u32), Some(41), Some(41)], seq![Some(false), None, None])),
                result(0, prop_steps(seq![Some(40u32), Some(41), Some(40)], seq![Some(41u32), None, Some(40)], seq![None, Some(true), None])),
            ])],
        ),
{
    let s1 = prop_steps(seq![Some(40u32), Some(41), Some(40)], seq![Some(41u32), None, Some(40)], seq![None, Some(true), None]);
    let s2 = prop_steps(seq![Some(41u32), Some(40), None], seq![Some(40u32), Some(41), Some(41)], seq![Some(false), None, None]);
    let (r1, r2) = (result(0, s1), result(0, s2));
    calc_result_permuted_self_of(s1);
    calc_result_permuted_self_of(s2);
    let x = run(seq![r1, r2]);
    let y = run(seq![r2, r1]);
    calc_bag_rel_swap(r1, r2, |a: RawResultV<u32>, b: RawResultV<u32>| result_permuted(a, b));
    calc_bag_rel_one(x, y, |a: RawRunV<u32>, b: RawRunV<u32>| run_permuted(a, b));
}

/// Not vacuous: `smoke_renumbered_holds` with a `taintVertex`, a `callee` and a `summarized` on
/// the steps.
proof fn smoke_renumbered_holds_props()
    ensures
        renumbered(
            run(seq![result(0, prop_steps(seq![Some(40u32), Some(41), Some(40)], seq![Some(41u32), None, Some(40)], seq![None, Some(true), None]))]),
            RawRunV {
                logical: table_swapped(),
                results: seq![
                    result(1, prop_steps(seq![Some(40u32), Some(41), Some(40)], seq![Some(41u32), None, Some(40)], seq![None, Some(true), None])),
                ],
            },
        ),
{
    let pi = seq![1int, 0];
    let steps = prop_steps(seq![Some(40u32), Some(41), Some(40)], seq![Some(41u32), None, Some(40)], seq![None, Some(true), None]);
    let x = run(seq![result(0, steps)]);
    let y = RawRunV { logical: table_swapped(), results: seq![result(1, steps)] };
    let (rx, ry) = (x.results[0], y.results[0]);
    let f = rx.code_flows[0].thread_flows[0];
    assert forall|k: int| 0 <= k < f.steps.len() implies step_renumbered(
        pi,
        2,
        #[trigger] f.steps[k],
        ry.code_flows[0].thread_flows[0].steps[k],
    ) by {}
    assert(thread_flow_renumbered(pi, 2, f, ry.code_flows[0].thread_flows[0]));
    assert(code_flow_renumbered(pi, 2, rx.code_flows[0], ry.code_flows[0]));
    assert(location_renumbered(pi, 2, rx.locations[0], ry.locations[0]));
    assert(result_renumbered(pi, 2, rx, ry));
    assert(run_renumbered(pi, x, y));
}

// ---------------------------------------------------------------------------
// Sink labels and vertices: `sinkLabels` and `taintVertices` are bags of atoms, compared as
// `taintLabels` is.

/// `no_props()` with these `taintLabels` and `sinkLabels`.
spec fn label_props(labels: Option<Seq<u32>>, sink_labels: Option<Seq<u32>>) -> PropsV<u32> {
    PropsV { labels, sink_labels, ..no_props() }
}

/// Not vacuous: `lemma_props_permuted`'s requirement holds of props whose `sinkLabels` are
/// permutations of each other.
proof fn smoke_sink_labels_permuted_holds()
    ensures
        props_permuted(label_props(None, Some(seq![1u32, 2])), label_props(None, Some(seq![2u32, 1]))),
{
    calc_bag_rel_swap(1u32, 2u32, same());
}

/// `no_props()` with these `taintVertices`.
spec fn vertex_props(vertices: Option<Seq<u32>>) -> PropsV<u32> {
    PropsV { vertices, ..no_props() }
}

/// Passes: props whose `taintVertices` are permutations of each other are permuted.
proof fn smoke_vertices_permuted_holds()
    ensures
        props_permuted(vertex_props(Some(seq![1u32, 2])), vertex_props(Some(seq![2u32, 1]))),
{
    calc_bag_rel_swap(1u32, 2u32, same());
}

/// Fails: `taintVertices` is a bag, not a set. A repeated vertex is not the vertex once, in the
/// canonical form or as a permutation, so the parser's dedup is what makes it a set.
proof fn smoke_vertices_bag_not_set()
    ensures
        spec_canon_props(ou(), vertex_props(Some(seq![1u32, 1]))) != spec_canon_props(
            ou(),
            vertex_props(Some(seq![1u32])),
        ),
        !props_permuted(vertex_props(Some(seq![1u32, 1])), vertex_props(Some(seq![1u32]))),
{
    calc_bag_twice(ou(), 1u32);
    calc_bag_one(ou(), 1u32);
    assert(seq![1u32, 1].len() != seq![1u32].len());
}

/// Passes: the canonical form sorts `sinkLabels`.
proof fn smoke_sink_labels_sorted()
    ensures
        spec_canon_props(ou(), label_props(None, Some(seq![12u32, 11])))
            == label_props(None, Some(seq![11u32, 12])),
{
    reveal_with_fuel(insert_sorted, 2);
    calc_bag_one(ou(), 11u32);
    assert(seq![12u32, 11].drop_first() =~= seq![11u32]);
    assert(seq![11u32].drop_first() =~= Seq::<u32>::empty());
    assert(seq![11u32] + seq![12u32] =~= seq![11u32, 12]);
}

/// Passes: props that differ only in `sinkLabels` are not `Equal`, and absent `sinkLabels` come
/// before empty ones.
proof fn smoke_sink_labels_ordered()
    ensures
        ord_props(ou())(label_props(None, Some(seq![1u32])), label_props(None, Some(seq![2u32])))
            != Ordering::Equal,
        ord_props(ou())(label_props(None, None), label_props(None, Some(Seq::<u32>::empty())))
            == Ordering::Less,
{
    assert(lex(ou(), seq![1u32], seq![2u32]) == Ordering::Less);
}

/// Fails: props whose `sinkLabels` are different bags, or absent against empty, are not
/// permutations of each other.
proof fn smoke_sink_labels_permuted_needs_same_bag()
    ensures
        !props_permuted(label_props(None, Some(seq![1u32])), label_props(None, Some(seq![2u32]))),
        !props_permuted(label_props(None, None), label_props(None, Some(Seq::<u32>::empty()))),
{
    let (x, y) = (seq![1u32], seq![2u32]);
    if atoms_permuted(x, y) {
        let pi = choose|pi: Seq<int>|
            #[trigger] is_permutation(pi, x.len()) && y.len() == x.len() && forall|k: int|
                0 <= k < x.len() ==> same()(x[k], y[#[trigger] pi[k]]);
        assert(pi[0] == 0);
        assert(same()(x[0], y[pi[0]]));
    }
}

/// Fails: the canonical form keeps `taintLabels` and `sinkLabels` apart, so moving a label from
/// one to the other changes it.
proof fn smoke_sink_labels_apart()
    ensures
        spec_canon_props(ou(), label_props(Some(seq![1u32]), Some(seq![2u32])))
            != spec_canon_props(ou(), label_props(Some(seq![2u32]), Some(seq![1u32]))),
{
    calc_bag_one(ou(), 1u32);
    calc_bag_one(ou(), 2u32);
    assert(seq![1u32] != seq![2u32]) by {
        assert(seq![1u32][0] != seq![2u32][0]);
    }
}


// ---------------------------------------------------------------------------
// Ends: a path result's `source` and `sink`, each a vertex, an owner, a bag of physical
// locations and a saturating flag; and a source result's `saturating`. Atoms as above, 70 and
// 71 vertices.

/// An end with vertex `v`, owner `o`, physical locations at `lines` and saturating flag `sat`.
spec fn end(v: u32, o: u32, lines: Seq<i64>, sat: Option<bool>) -> EndV<u32> {
    EndV { vertex: v, owner: o, caller: None, physical: lines.map_values(|l: i64| physical(l)), saturating: sat }
}

/// `no_props()` with this `source` and `sink`.
spec fn end_props(source: Option<EndV<u32>>, sink: Option<EndV<u32>>) -> PropsV<u32> {
    PropsV { source, sink, ..no_props() }
}

/// Not vacuous: `lemma_props_permuted`'s requirement holds of props whose `source` differs only
/// by the order of its physical locations.
proof fn smoke_end_permuted_holds()
    ensures
        props_permuted(
            end_props(Some(end(70, 20, seq![1i64, 2], Some(false))), None),
            end_props(Some(end(70, 20, seq![2i64, 1], Some(false))), None),
        ),
{
    assert(end(70, 20, seq![1i64, 2], Some(false)).physical =~= seq![physical(1), physical(2)]);
    assert(end(70, 20, seq![2i64, 1], Some(false)).physical =~= seq![physical(2), physical(1)]);
    calc_bag_rel_swap(physical(1), physical(2), same());
}

/// Passes: the canonical form sorts an end's physical locations.
proof fn smoke_end_physical_sorted()
    ensures
        spec_canon_props(ou(), end_props(Some(end(70, 20, seq![2i64, 1], None)), None))
            == end_props(Some(end(70, 20, seq![1i64, 2], None)), None),
{
    let (p1, p2) = (physical(1), physical(2));
    assert(end(70, 20, seq![2i64, 1], None).physical =~= seq![p2, p1]);
    assert(end(70, 20, seq![1i64, 2], None).physical =~= seq![p1, p2]);
    assert(ord_region()(region(1), region(2)) == Ordering::Less);
    assert(ord_physical(ou())(p1, p2) == Ordering::Less);
    reveal_with_fuel(insert_sorted, 2);
    calc_bag_one(ord_physical(ou()), p1);
    assert(seq![p2, p1].drop_first() =~= seq![p1]);
    assert(seq![p1].drop_first() =~= Seq::<Physical<u32>>::empty());
    assert(seq![p1] + seq![p2] =~= seq![p1, p2]);
}

/// Passes: props that differ only in their `source`'s vertex, owner, saturating flag or a
/// physical location are not `Equal`, and an absent `source` comes before a present one.
proof fn smoke_end_ordered()
    ensures
        ord_props(ou())(
            end_props(Some(end(70, 20, seq![1i64], None)), None),
            end_props(Some(end(71, 20, seq![1i64], None)), None),
        ) != Ordering::Equal,
        ord_props(ou())(
            end_props(Some(end(70, 20, seq![1i64], None)), None),
            end_props(Some(end(70, 21, seq![1i64], None)), None),
        ) != Ordering::Equal,
        ord_props(ou())(
            end_props(Some(end(70, 20, seq![1i64], Some(false))), None),
            end_props(Some(end(70, 20, seq![1i64], Some(true))), None),
        ) != Ordering::Equal,
        ord_props(ou())(
            end_props(Some(end(70, 20, seq![1i64], None)), None),
            end_props(Some(end(70, 20, seq![2i64], None)), None),
        ) != Ordering::Equal,
        ord_props(ou())(end_props(None, None), end_props(Some(end(70, 20, seq![1i64], None)), None))
            == Ordering::Less,
{
    let (p1, p2) = (physical(1), physical(2));
    assert(end(70, 20, seq![1i64], None).physical =~= seq![p1]);
    assert(end(70, 20, seq![2i64], None).physical =~= seq![p2]);
    assert(ord_physical(ou())(p1, p1) == Ordering::Equal);
    assert(lex(ord_physical(ou()), seq![p1], seq![p1]) == Ordering::Equal) by {
        reveal_with_fuel(lex, 2);
        assert(seq![p1].drop_first() =~= Seq::<Physical<u32>>::empty());
    }
    assert(ord_region()(region(1), region(2)) == Ordering::Less);
    assert(ord_physical(ou())(p1, p2) == Ordering::Less);
    assert(lex(ord_physical(ou()), seq![p1], seq![p2]) == Ordering::Less);
}

/// Passes: props that differ only in the result's `saturating` are not `Equal`.
proof fn smoke_saturating_ordered()
    ensures
        ord_props(ou())(
            PropsV { saturating: Some(false), ..no_props() },
            PropsV { saturating: Some(true), ..no_props() },
        ) != Ordering::Equal,
{
}

/// Fails: props whose `source`s have different owners, or physical bags of different sizes,
/// are not permutations of each other.
proof fn smoke_end_permuted_needs_same_end()
    ensures
        !props_permuted(
            end_props(Some(end(70, 20, seq![1i64], None)), None),
            end_props(Some(end(70, 21, seq![1i64], None)), None),
        ),
        !props_permuted(
            end_props(Some(end(70, 20, seq![1i64, 1], None)), None),
            end_props(Some(end(70, 20, seq![1i64], None)), None),
        ),
{
    assert(end(70, 20, seq![1i64, 1], None).physical.len() == 2);
    assert(end(70, 20, seq![1i64], None).physical.len() == 1);
}

/// Fails: the canonical form keeps `source` and `sink` apart, so swapping them changes it.
proof fn smoke_ends_apart()
    ensures
        spec_canon_props(
            ou(),
            end_props(Some(end(70, 20, Seq::empty(), None)), Some(end(71, 21, Seq::empty(), None))),
        ) != spec_canon_props(
            ou(),
            end_props(Some(end(71, 21, Seq::empty(), None)), Some(end(70, 20, Seq::empty(), None))),
        ),
{
}

// ---------------------------------------------------------------------------
// The absorbed end: an absorbing result's `absorbed`, an end as `source` and `sink` are, with
// its call's callee and argument position; and the result's `callSitesReached` and
// `flowPathLength`. Atoms as above, 80 and 81 callees, 82 and 83 argument positions, 84 and 85
// counts, 86 and 87 lengths.

/// `no_props()` with this `absorbed` end, its callee `c` and argument `k`, and
/// `callSitesReached` `n`.
spec fn absorbed_props(
    absorbed: Option<EndV<u32>>,
    c: Option<u32>,
    k: Option<u32>,
    n: Option<u32>,
) -> PropsV<u32> {
    PropsV {
        absorbed,
        absorbed_callee: c,
        absorbed_argument: k,
        call_sites_reached: n,
        ..no_props()
    }
}

/// The props of an absorbing result: a `source` at line 3, and an `absorbed` end in function
/// 21 at line 9, at argument 82 of a call to 80, reaching 84 call sites.
spec fn absorbing_props() -> PropsV<u32> {
    PropsV {
        source: Some(end(70, 20, seq![3i64], Some(false))),
        ..absorbed_props(Some(end(71, 21, seq![9i64], None)), Some(80), Some(82), Some(84))
    }
}

/// `result(i, steps_of(30, 31, 33))` with `absorbing_props()`.
spec fn absorbing_result(i: usize) -> RawResultV<u32> {
    RawResultV { props: absorbing_props(), ..result(i, steps_of(30, 31, 33)) }
}

/// Not vacuous: `lemma_props_permuted`'s requirement holds of props whose `absorbed` end
/// differs only by the order of its physical locations.
proof fn smoke_absorbed_permuted_holds()
    ensures
        props_permuted(
            absorbed_props(Some(end(71, 21, seq![1i64, 2], None)), Some(80), Some(82), Some(84)),
            absorbed_props(Some(end(71, 21, seq![2i64, 1], None)), Some(80), Some(82), Some(84)),
        ),
{
    assert(end(71, 21, seq![1i64, 2], None).physical =~= seq![physical(1), physical(2)]);
    assert(end(71, 21, seq![2i64, 1], None).physical =~= seq![physical(2), physical(1)]);
    calc_bag_rel_swap(physical(1), physical(2), same());
}

/// An absorbing result is a permutation of itself.
proof fn calc_absorbing_permuted_self()
    ensures
        result_permuted(absorbing_result(0), absorbing_result(0)),
{
    let base = result(0, steps_of(30, 31, 33));
    calc_result_permuted_self(base);
    let p = absorbing_props();
    assert(p.source->Some_0.physical =~= seq![physical(3)]);
    assert(p.absorbed->Some_0.physical =~= seq![physical(9)]);
    calc_bag_rel_one(physical(3), physical(3), same());
    calc_bag_rel_one(physical(9), physical(9), same());
    assert(props_permuted(p, p));
}

/// Not vacuous: `smoke_permuted_bags_holds` with an absorbing result.
proof fn smoke_permuted_bags_holds_absorbed()
    ensures
        permuted_bags(
            seq![run(seq![absorbing_result(0), result(0, steps_of(30, 32, 33))])],
            seq![run(seq![result(0, steps_of(30, 32, 33)), absorbing_result(0)])],
        ),
{
    let (r1, r2) = (absorbing_result(0), result(0, steps_of(30, 32, 33)));
    calc_absorbing_permuted_self();
    calc_result_permuted_self(r2);
    let x = run(seq![r1, r2]);
    let y = run(seq![r2, r1]);
    calc_bag_rel_swap(r1, r2, |a: RawResultV<u32>, b: RawResultV<u32>| result_permuted(a, b));
    calc_bag_rel_one(x, y, |a: RawRunV<u32>, b: RawRunV<u32>| run_permuted(a, b));
}

/// Not vacuous: `smoke_renumbered_holds` with an absorbing result.
proof fn smoke_renumbered_holds_absorbed()
    ensures
        renumbered(
            run(seq![absorbing_result(0)]),
            RawRunV { logical: table_swapped(), results: seq![absorbing_result(1)] },
        ),
{
    let pi = seq![1int, 0];
    let x = run(seq![absorbing_result(0)]);
    let y = RawRunV { logical: table_swapped(), results: seq![absorbing_result(1)] };
    let (rx, ry) = (x.results[0], y.results[0]);
    let f = rx.code_flows[0].thread_flows[0];
    assert forall|k: int| 0 <= k < f.steps.len() implies step_renumbered(
        pi,
        2,
        #[trigger] f.steps[k],
        ry.code_flows[0].thread_flows[0].steps[k],
    ) by {}
    assert(thread_flow_renumbered(pi, 2, f, ry.code_flows[0].thread_flows[0]));
    assert(code_flow_renumbered(pi, 2, rx.code_flows[0], ry.code_flows[0]));
    assert(location_renumbered(pi, 2, rx.locations[0], ry.locations[0]));
    assert(result_renumbered(pi, 2, rx, ry));
    assert(run_renumbered(pi, x, y));
}

/// Not vacuous: `theorem_canon_invariant`'s requirement holds of runs with an absorbing result.
proof fn smoke_rewritten_holds_absorbed()
    ensures
        rewritten(
            seq![run(seq![absorbing_result(0), result(0, steps_of(30, 32, 33))])],
            seq![run(seq![result(0, steps_of(30, 32, 33)), absorbing_result(0)])],
        ),
        rewritten(
            seq![run(seq![absorbing_result(0)])],
            seq![RawRunV { logical: table_swapped(), results: seq![absorbing_result(1)] }],
        ),
{
    let xs = seq![run(seq![absorbing_result(0), result(0, steps_of(30, 32, 33))])];
    let ys = seq![run(seq![result(0, steps_of(30, 32, 33)), absorbing_result(0)])];
    smoke_permuted_bags_holds_absorbed();
    let chain = seq![xs, ys];
    assert(one_step(chain[0], chain[1]));
    assert(is_chain(chain));
    let us = seq![run(seq![absorbing_result(0)])];
    let vs = seq![RawRunV { logical: table_swapped(), results: seq![absorbing_result(1)] }];
    smoke_renumbered_holds_absorbed();
    assert(renumbered_runs(us, vs));
    let chain2 = seq![us, vs];
    assert(one_step(chain2[0], chain2[1]));
    assert(is_chain(chain2));
}

/// An absorbed end with no physical location, at function 21.
spec fn absorbed_end() -> EndV<u32> {
    end(71, 21, Seq::empty(), None)
}

/// `absorbed_props` of an absorbed end with no physical location, at argument 82 of a call to
/// 80 reaching 84 call sites, with `flowPathLength` `l`.
spec fn length_props(l: u32) -> PropsV<u32> {
    PropsV {
        flow_path_length: Some(l),
        ..absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(84))
    }
}

/// Passes: props that differ only in the absorbed end's callee, only in its argument, only in
/// `callSitesReached` or only in `flowPathLength` are ordered, and their canonical forms differ.
proof fn smoke_absorbed_fields_ordered()
    ensures
        ord_props(ou())(
            absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(84)),
            absorbed_props(Some(absorbed_end()), Some(81), Some(82), Some(84)),
        ) == Ordering::Less,
        ord_props(ou())(
            absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(84)),
            absorbed_props(Some(absorbed_end()), Some(80), Some(83), Some(84)),
        ) == Ordering::Less,
        ord_props(ou())(
            absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(84)),
            absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(85)),
        ) == Ordering::Less,
        spec_canon_props(ou(), absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(84)))
            != spec_canon_props(ou(), absorbed_props(Some(absorbed_end()), Some(81), Some(82), Some(84))),
        spec_canon_props(ou(), absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(84)))
            != spec_canon_props(ou(), absorbed_props(Some(absorbed_end()), Some(80), Some(83), Some(84))),
        spec_canon_props(ou(), absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(84)))
            != spec_canon_props(ou(), absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(85))),
        ord_props(ou())(length_props(86), length_props(87)) == Ordering::Less,
        spec_canon_props(ou(), length_props(86)) != spec_canon_props(ou(), length_props(87)),
{
    assert(lex(ord_physical(ou()), Seq::<Physical<u32>>::empty(), Seq::<Physical<u32>>::empty())
        == Ordering::Equal);
    assert(ord_end(ou())(absorbed_end(), absorbed_end()) == Ordering::Equal);
}


/// Passes: an absorbed end is not a sink. Props with the same end as `absorbed` and as `sink`
/// are not `Equal`, their canonical forms differ, and they are not permutations of each other.
proof fn smoke_absorbed_not_sink()
    ensures
        ord_props(ou())(
            absorbed_props(Some(absorbed_end()), None, None, None),
            end_props(None, Some(absorbed_end())),
        ) != Ordering::Equal,
        spec_canon_props(ou(), absorbed_props(Some(absorbed_end()), None, None, None))
            != spec_canon_props(ou(), end_props(None, Some(absorbed_end()))),
        !props_permuted(
            absorbed_props(Some(absorbed_end()), None, None, None),
            end_props(None, Some(absorbed_end())),
        ),
{
}

/// Passes: the canonical form keeps the absorbed end, its physical locations sorted, with its
/// callee, argument and `callSitesReached`.
proof fn smoke_absorbed_kept()
    ensures
        spec_canon_props(
            ou(),
            absorbed_props(Some(end(71, 21, seq![2i64, 1], None)), Some(80), Some(82), Some(84)),
        ) == absorbed_props(Some(end(71, 21, seq![1i64, 2], None)), Some(80), Some(82), Some(84)),
{
    let (p1, p2) = (physical(1), physical(2));
    assert(end(71, 21, seq![2i64, 1], None).physical =~= seq![p2, p1]);
    assert(end(71, 21, seq![1i64, 2], None).physical =~= seq![p1, p2]);
    assert(ord_region()(region(1), region(2)) == Ordering::Less);
    assert(ord_physical(ou())(p1, p2) == Ordering::Less);
    reveal_with_fuel(insert_sorted, 2);
    calc_bag_one(ord_physical(ou()), p1);
    assert(seq![p2, p1].drop_first() =~= seq![p1]);
    assert(seq![p1].drop_first() =~= Seq::<Physical<u32>>::empty());
    assert(seq![p1] + seq![p2] =~= seq![p1, p2]);
}

/// Fails: "props equal in everything but `absorbed` are equal" is false. Props whose absorbed
/// ends differ in their vertex, or of which only one has an absorbed end, are not `Equal`,
/// have different canonical forms, and are not permutations of each other.
proof fn smoke_absorbed_compared()
    ensures
        ord_props(ou())(
            absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(84)),
            absorbed_props(Some(end(70, 21, Seq::empty(), None)), Some(80), Some(82), Some(84)),
        ) != Ordering::Equal,
        spec_canon_props(ou(), absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(84)))
            != spec_canon_props(
            ou(),
            absorbed_props(Some(end(70, 21, Seq::empty(), None)), Some(80), Some(82), Some(84)),
        ),
        !props_permuted(
            absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(84)),
            absorbed_props(Some(end(70, 21, Seq::empty(), None)), Some(80), Some(82), Some(84)),
        ),
        ord_props(ou())(
            absorbed_props(None, Some(80), Some(82), Some(84)),
            absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(84)),
        ) == Ordering::Less,
        spec_canon_props(ou(), absorbed_props(None, Some(80), Some(82), Some(84)))
            != spec_canon_props(ou(), absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(84))),
        !props_permuted(
            absorbed_props(None, Some(80), Some(82), Some(84)),
            absorbed_props(Some(absorbed_end()), Some(80), Some(82), Some(84)),
        ),
{
}

// ---------------------------------------------------------------------------
// Label pairs. Atoms as above, 3 `open`, 11 another rule; labels 50 `a`, 51 `b`, 60 `x`,
// 61 `y`. `None` is "no label".

/// A path row with these bags as its sides.
spec fn prow(labels: Seq<Option<u32>>, sink_labels: Seq<Option<u32>>) -> LabelRowV<u32> {
    LabelRowV { rule: Some(rule()), kind: fail(), labels, sink_labels }
}

/// A path row whose sides are the lists `labels` and `sink_labels` as `spec_side` reads them,
/// absent or present.
spec fn lrow(labels: Option<Seq<u32>>, sink_labels: Option<Seq<u32>>) -> LabelRowV<u32> {
    prow(spec_side(labels), spec_side(sink_labels))
}

spec fn wit(rows: Seq<LabelRowV<u32>>) -> ISet<(Option<u32>, Option<u32>)> {
    spec_wit(rule(), fail(), rows)
}

spec fn op() -> spec_fn((Option<u32>, Option<u32>), (Option<u32>, Option<u32>)) -> Ordering {
    ord_pair(ord_opt(ou()), ord_opt(ou()))
}

/// What one or two elements a sequence contains.
proof fn calc_contains<T>(x: T, y: T)
    ensures
        ({
            let one = seq![x];
            let two = seq![x, y];
            &&& forall|z: T| #[trigger] one.contains(z) <==> z == x
            &&& forall|z: T| #[trigger] two.contains(z) <==> z == x || z == y
            &&& forall|z: T| !(#[trigger] Seq::<T>::empty().contains(z))
        }),
{
    assert(seq![x][0] == x);
    assert(seq![x, y][0] == x);
    assert(seq![x, y][1] == y);
}

/// Not vacuous: the requirements of `label_pairs`, `dedup_sorted` and `theorem_label_pairs_diff`
/// hold of `u32`'s order and of four distinct pairs in order, two of them with no label on a
/// side.
proof fn smoke_label_pairs_requires()
    ensures
        strict(ou()),
        strict(op()),
        sorted(
            op(),
            seq![
                (None, Some(60u32)),
                (Some(50u32), Some(60u32)),
                (Some(50u32), Some(61u32)),
                (Some(51u32), None),
            ],
        ),
        strictly_sorted(
            op(),
            seq![
                (None, Some(60u32)),
                (Some(50u32), Some(60u32)),
                (Some(50u32), Some(61u32)),
                (Some(51u32), None),
            ],
        ),
{
    lemma_strict_opt(ou());
    lemma_strict_pair(ord_opt(ou()), ord_opt(ou()));
    let s = seq![
        (None, Some(60u32)),
        (Some(50u32), Some(60u32)),
        (Some(50u32), Some(61u32)),
        (Some(51u32), None),
    ];
    assert(lt(op(), s[0], s[1]));
    assert(lt(op(), s[0], s[2]));
    assert(lt(op(), s[0], s[3]));
    assert(lt(op(), s[1], s[2]));
    assert(lt(op(), s[1], s[3]));
    assert(lt(op(), s[2], s[3]));
}

/// Passes: one row `{a}×{x,y}` witnesses what the rows `{a}×{x}` and `{a}×{y}` do,
/// `{(a,x), (a,y)}`.
proof fn smoke_wit_split_row_same()
    ensures
        wit(seq![prow(seq![Some(50u32)], seq![Some(60u32), Some(61)])]) == iset![
            (Some(50u32), Some(60u32)),
            (Some(50u32), Some(61u32)),
        ],
        wit(
            seq![prow(seq![Some(50u32)], seq![Some(60u32)]), prow(seq![Some(50u32)], seq![Some(61u32)])],
        ) == iset![(Some(50u32), Some(60u32)), (Some(50u32), Some(61u32))],
{
    calc_contains(Some(50u32), Some(51u32));
    calc_contains(Some(60u32), Some(61u32));
    calc_contains(Some(61u32), Some(60u32));
    let one = seq![prow(seq![Some(50u32)], seq![Some(60u32), Some(61)])];
    let two = seq![
        prow(seq![Some(50u32)], seq![Some(60u32)]),
        prow(seq![Some(50u32)], seq![Some(61u32)]),
    ];
    assert(is_path_row(rule(), fail(), one[0]));
    assert(is_path_row(rule(), fail(), two[0]));
    assert(is_path_row(rule(), fail(), two[1]));
    assert(wit(one) =~= iset![(Some(50u32), Some(60u32)), (Some(50u32), Some(61u32))]);
    assert(wit(two) =~= iset![(Some(50u32), Some(60u32)), (Some(50u32), Some(61u32))]);
}

/// Passes: a row twice, or a label twice in a row, witnesses what it does once.
proof fn smoke_wit_repeats_same()
    ensures
        wit(
            seq![prow(seq![Some(50u32)], seq![Some(60u32)]), prow(seq![Some(50u32)], seq![Some(60u32)])],
        ) == wit(seq![prow(seq![Some(50u32)], seq![Some(60u32)])]),
        wit(seq![prow(seq![Some(50u32), Some(50)], seq![Some(60u32)])]) == wit(
            seq![prow(seq![Some(50u32)], seq![Some(60u32)])],
        ),
{
    calc_contains(Some(50u32), Some(50u32));
    calc_contains(Some(60u32), Some(60u32));
    let r = prow(seq![Some(50u32)], seq![Some(60u32)]);
    let twice = seq![r, r];
    let once = seq![r];
    let rep = seq![prow(seq![Some(50u32), Some(50)], seq![Some(60u32)])];
    assert(is_path_row(rule(), fail(), twice[0]));
    assert(is_path_row(rule(), fail(), once[0]));
    assert(is_path_row(rule(), fail(), rep[0]));
    assert(wit(twice) =~= iset![(Some(50u32), Some(60u32))]);
    assert(wit(once) =~= iset![(Some(50u32), Some(60u32))]);
    assert(wit(rep) =~= iset![(Some(50u32), Some(60u32))]);
}

/// Passes: a row of another rule or of kind `open`, a row with an empty bag on a side, and no
/// rows at all witness nothing. Fails: an empty bag does not witness "no label", so that an
/// empty side pairs as `None` holds only through `spec_side`.
proof fn smoke_wit_other_rows_add_nothing()
    ensures
        wit(seq![LabelRowV { rule: Some(11u32), ..prow(seq![Some(50u32)], seq![Some(60u32)]) }])
            == ISet::<(Option<u32>, Option<u32>)>::empty(),
        wit(seq![LabelRowV { kind: 3u32, ..prow(seq![Some(50u32)], seq![Some(60u32)]) }])
            == ISet::<(Option<u32>, Option<u32>)>::empty(),
        wit(seq![prow(Seq::empty(), seq![Some(60u32)])]) == ISet::<
            (Option<u32>, Option<u32>),
        >::empty(),
        wit(seq![prow(seq![Some(50u32)], Seq::empty())]) == ISet::<
            (Option<u32>, Option<u32>),
        >::empty(),
        wit(Seq::empty()) == ISet::<(Option<u32>, Option<u32>)>::empty(),
        !wit(seq![prow(Seq::empty(), seq![Some(60u32)])]).contains((None, Some(60u32))),
{
    calc_contains(Some(50u32), Some(60u32));
    let e = ISet::<(Option<u32>, Option<u32>)>::empty();
    assert(wit(seq![LabelRowV { rule: Some(11u32), ..prow(seq![Some(50u32)], seq![Some(60u32)]) }])
        =~= e);
    assert(wit(seq![LabelRowV { kind: 3u32, ..prow(seq![Some(50u32)], seq![Some(60u32)]) }])
        =~= e);
    assert(wit(seq![prow(Seq::empty(), seq![Some(60u32)])]) =~= e);
    assert(wit(seq![prow(seq![Some(50u32)], Seq::empty())]) =~= e);
    assert(wit(Seq::empty()) =~= e);
}

/// Passes: an absent list and an empty one are both the one element "no label", a non-empty
/// list is its labels; and a path result with no source label and sink label `x` witnesses
/// exactly `(no label, x)`.
proof fn smoke_side()
    ensures
        spec_side(None::<Seq<u32>>) == seq![None::<u32>],
        spec_side(Some(Seq::<u32>::empty())) == seq![None::<u32>],
        spec_side(Some(seq![50u32])) == seq![Some(50u32)],
        wit(seq![lrow(None, Some(seq![60u32]))]) == iset![(None, Some(60u32))],
{
    assert(seq![50u32].map_values(|a: u32| Some(a)) =~= seq![Some(50u32)]);
    assert(seq![60u32].map_values(|a: u32| Some(a)) =~= seq![Some(60u32)]);
    calc_contains(None::<u32>, None);
    calc_contains(Some(60u32), Some(60u32));
    let rows = seq![lrow(None, Some(seq![60u32]))];
    assert(rows[0] == prow(seq![None], seq![Some(60u32)]));
    assert(is_path_row(rule(), fail(), rows[0]));
    assert(wit(rows) =~= iset![(None, Some(60u32))]);
}

/// Fails: the pairs are not cut per result. One row `{a,b}×{x,y}` witnesses `(a,y)`, which the
/// rows `{a}×{x}` and `{b}×{y}` do not.
proof fn smoke_wit_not_per_result()
    ensures
        wit(seq![prow(seq![Some(50u32), Some(51)], seq![Some(60u32), Some(61)])]).contains(
            (Some(50u32), Some(61u32)),
        ),
        !wit(
            seq![prow(seq![Some(50u32)], seq![Some(60u32)]), prow(seq![Some(51u32)], seq![Some(61u32)])],
        ).contains((Some(50u32), Some(61u32))),
        wit(seq![prow(seq![Some(50u32), Some(51)], seq![Some(60u32), Some(61)])]) != wit(
            seq![prow(seq![Some(50u32)], seq![Some(60u32)]), prow(seq![Some(51u32)], seq![Some(61u32)])],
        ),
{
    calc_contains(Some(50u32), Some(51u32));
    calc_contains(Some(60u32), Some(61u32));
    calc_contains(Some(51u32), Some(61u32));
    assert(is_path_row(
        rule(),
        fail(),
        seq![prow(seq![Some(50u32), Some(51)], seq![Some(60u32), Some(61)])][0],
    ));
}

/// Fails: a repeated pair is sorted but not strictly sorted, so `dedup_sorted` cannot keep the
/// multiset, only the set. Passes: a pair with no source label is below one with a source
/// label; fails: so the two in the other order are not strictly sorted.
proof fn smoke_repeat_not_strictly_sorted()
    ensures
        sorted(op(), seq![(Some(50u32), Some(60u32)), (Some(50u32), Some(60u32))]),
        !strictly_sorted(op(), seq![(Some(50u32), Some(60u32)), (Some(50u32), Some(60u32))]),
        lt(op(), (None, Some(60u32)), (Some(50u32), Some(60u32))),
        !strictly_sorted(op(), seq![(Some(50u32), Some(60u32)), (None, Some(60u32))]),
{
    let s = seq![(Some(50u32), Some(60u32)), (Some(50u32), Some(60u32))];
    assert(!lt(op(), s[0], s[1]));
    let t = seq![(Some(50u32), Some(60u32)), (None, Some(60u32))];
    assert(!lt(op(), t[0], t[1]));
}

/// Fails: changing a sink label changes the pairs.
proof fn smoke_changed_label_differs()
    ensures
        wit(seq![prow(seq![Some(50u32)], seq![Some(60u32)])]) != wit(
            seq![prow(seq![Some(50u32)], seq![Some(61u32)])],
        ),
{
    calc_contains(Some(50u32), Some(50u32));
    calc_contains(Some(60u32), Some(60u32));
    calc_contains(Some(61u32), Some(61u32));
    assert(is_path_row(rule(), fail(), seq![prow(seq![Some(50u32)], seq![Some(60u32)])][0]));
    assert(wit(seq![prow(seq![Some(50u32)], seq![Some(60u32)])]).contains((Some(50u32), Some(60u32))));
}

} // verus!
