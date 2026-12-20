//! The old-vs-new check: the live [`crate::cond`] against [`frozen`], a copy of it from before
//! any optimization, on random operation sequences.
//!
//! Each thread runs its own program, a sequence of calls of the conditions' public API (the
//! operations of [`Side`]) over two register files, one per implementation. After every step
//! the result of each side is turned into plain values ([`Plain`]: each guard its kind and
//! printed path and its outcomes' printed names, no interner ids) and they must be equal,
//! exactly: the same members in the same normal form, so an antichain with a redundant member
//! or a non-canonical conjunction fails even when both sides imply each other. A new [`Conds`]
//! or [`Cond`] is also compared with `==` to every register of its file, on both sides, so a
//! value interned twice under different handles fails too.
//!
//! The threads run at once and draw from the same small pools, so they meet in the interners
//! and the `and` memo. Each mode runs in a process of its own, with both implementations' mode
//! set to it.
//!
//! When the live API changes shape (say `guards()` stops returning a slice), only `impl Side
//! for New` changes; the programs, the plain values and the frozen side stay as they are.
//!
//! `CTADL_PBT_SCALE` multiplies the case counts; a long soak is
//! `CTADL_PBT_SCALE=100 cargo test --profile pbt -p ctadl-index-simple --lib cond_oracle`.
//!
//! [`Conds`]: crate::cond::Conds
//! [`Cond`]: crate::cond::Cond

#[allow(dead_code)]
mod frozen;

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fmt;
use std::panic::Location;

use ascent::Lattice;
use ctadl_index::facts::{CallTargetObject, FunctionId, Str};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::subsequence;
use proptest::test_runner::{TestCaseError, TestCaseResult, TestRunner};

use crate::access_path::{AccessPath, Cx, Show};
use crate::cond::{self as new, CondMode};
use crate::lat::LatTop;
use crate::names;
use crate::testing::{Renaming, config, in_own_process, key_path, renaming, with_mode};

// -- Plain values ------------------------------------------------------------------------------

/// A guard as plain values: its key (kind and printed path) and its outcomes' names, empty for
/// an allocation guard.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PGuard {
    key: String,
    outs: BTreeSet<String>,
}

impl fmt::Debug for PGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.key)?;
        if !self.outs.is_empty() {
            write!(f, " {:?}", self.outs)?;
        }
        Ok(())
    }
}

/// A conjunction: its guards, sorted, duplicates kept.
pub type PCond = Vec<PGuard>;

/// An antichain: its members, sorted, duplicates kept.
pub type PConds = Vec<PCond>;

/// Printing in the procedure [`holder`].
fn cx() -> Cx<'static> {
    names::cx(holder())
}

fn p_guard(path: &AccessPath, classes: &[CallTargetObject], consts: &[Str], alloc: bool) -> PGuard {
    let cx = cx();
    let path = path.show(cx).to_string();
    let (kind, outs): (_, BTreeSet<String>) = if alloc {
        ("alloc", BTreeSet::new())
    } else if !classes.is_empty() {
        ("class", classes.iter().map(|&t| cx.names.object(t).into_owned()).collect())
    } else {
        ("const", consts.iter().map(|s| s.as_str().to_owned()).collect())
    };
    PGuard {
        key: format!("{kind} {path}"),
        outs,
    }
}

fn sorted<T: Ord>(mut v: Vec<T>) -> Vec<T> {
    v.sort();
    v
}

// -- The two implementations -------------------------------------------------------------------

/// The procedure whose row holds every condition here.
fn holder() -> FunctionId {
    FunctionId::new(0)
}

/// Another procedure, for `first_open` and `is_closed_in` against a callee.
fn other() -> FunctionId {
    FunctionId::new(1)
}

/// The public API of guards, conditions and antichains, and their plain values.
pub trait Side {
    type Guard: Clone;
    type Cond: Clone + Eq;
    type Conds: LatTop + Eq;

    fn set_mode(m: CondMode);

    fn guard(spec: &GSpec) -> Self::Guard;
    fn plain_guard(g: &Self::Guard) -> PGuard;
    fn guards(c: &Self::Cond) -> Vec<Self::Guard>;
    fn members(x: &Self::Conds) -> Vec<Self::Cond>;

    fn from_guards(gs: Vec<Self::Guard>) -> Self::Cond;
    fn is_always(c: &Self::Cond) -> bool;
    fn map_roots(c: &Self::Cond, r: &Renaming) -> Option<Self::Cond>;
    fn discharge(c: &Self::Cond, g: &Self::Guard, by: &Option<Self::Guard>, extra: &Self::Cond)
    -> Self::Cond;
    fn first_open(c: &Self::Cond, holder: FunctionId, q: FunctionId) -> Option<Self::Guard>;
    fn is_closed_in(c: &Self::Cond, holder: FunctionId, q: FunctionId) -> bool;

    fn never() -> Self::Conds;
    fn always() -> Self::Conds;
    fn single(c: Self::Cond) -> Self::Conds;
    fn from_conds(cs: Vec<Self::Cond>) -> Self::Conds;
    fn from_conds_in(m: CondMode, cs: Vec<Self::Cond>) -> Self::Conds;
    fn holds_always(x: &Self::Conds) -> bool;
    fn covers(x: &Self::Conds, c: &Self::Cond) -> bool;
    fn and(x: &Self::Conds, y: &Self::Conds) -> Self::Conds;
    fn and_guard(x: &Self::Conds, g: Self::Guard) -> Self::Conds;

    fn plain_cond(c: &Self::Cond) -> PCond {
        sorted(Self::guards(c).iter().map(Self::plain_guard).collect())
    }

    fn plain_conds(x: &Self::Conds) -> PConds {
        sorted(Self::members(x).iter().map(Self::plain_cond).collect())
    }
}

/// Implements [`Side`] for the module `$m`, whose API is the live one's.
macro_rules! side {
    ($side:ident, $m:ident, $mode:expr) => {
        pub struct $side;

        impl Side for $side {
            type Guard = $m::Guard;
            type Cond = $m::Cond;
            type Conds = $m::Conds;

            fn set_mode(m: CondMode) {
                $m::set_mode($mode(m));
            }

            fn guard(spec: &GSpec) -> Self::Guard {
                use $m as c;
                match spec {
                    GSpec::ClassIs(p, t) => c::Guard::class_is(*p, *t),
                    GSpec::ClassIn(p, ts) => c::Guard::class_in(
                        *p,
                        c::class_set(ts.iter().map(|t| (t,))).next().expect("a set"),
                    ),
                    GSpec::ClassAny(p, ts) => c::Guard::class_any(*p, ts.iter().copied()),
                    GSpec::IndexIs(p, s) => c::Guard::index_is(*p, *s),
                    GSpec::IndexAny(p, ss) => c::Guard::index_any(*p, ss.iter().copied()),
                    GSpec::Alloc(p) => c::Guard::index_alloc(*p),
                }
            }

            fn plain_guard(g: &Self::Guard) -> PGuard {
                p_guard(g.path(), g.classes(), g.consts(), g.is_index_alloc())
            }

            fn guards(c: &Self::Cond) -> Vec<Self::Guard> {
                c.guards().to_vec()
            }

            fn members(x: &Self::Conds) -> Vec<Self::Cond> {
                x.iter().cloned().collect()
            }

            fn from_guards(gs: Vec<Self::Guard>) -> Self::Cond {
                $m::Cond::from_guards(gs)
            }

            fn is_always(c: &Self::Cond) -> bool {
                c.is_always()
            }

            fn map_roots(c: &Self::Cond, r: &Renaming) -> Option<Self::Cond> {
                c.map_roots(|root| r.apply(root))
            }

            fn discharge(
                c: &Self::Cond,
                g: &Self::Guard,
                by: &Option<Self::Guard>,
                extra: &Self::Cond,
            ) -> Self::Cond {
                c.discharge(g, by, extra)
            }

            fn first_open(c: &Self::Cond, holder: FunctionId, q: FunctionId) -> Option<Self::Guard> {
                c.first_open(holder, q)
            }

            fn is_closed_in(c: &Self::Cond, holder: FunctionId, q: FunctionId) -> bool {
                c.is_closed_in(holder, q)
            }

            fn never() -> Self::Conds {
                $m::Conds::default()
            }

            fn always() -> Self::Conds {
                $m::Conds::always()
            }

            fn single(c: Self::Cond) -> Self::Conds {
                $m::Conds::single(c)
            }

            fn from_conds(cs: Vec<Self::Cond>) -> Self::Conds {
                $m::Conds::from_conds(cs)
            }

            fn from_conds_in(m: CondMode, cs: Vec<Self::Cond>) -> Self::Conds {
                $m::Conds::from_conds_in($mode(m), cs)
            }

            fn holds_always(x: &Self::Conds) -> bool {
                x.holds_always()
            }

            fn covers(x: &Self::Conds, c: &Self::Cond) -> bool {
                x.covers(c)
            }

            fn and(x: &Self::Conds, y: &Self::Conds) -> Self::Conds {
                x.and(y)
            }

            fn and_guard(x: &Self::Conds, g: Self::Guard) -> Self::Conds {
                x.and_guard(g)
            }
        }
    };
}

fn same_mode(m: CondMode) -> CondMode {
    m
}

fn old_mode(m: CondMode) -> frozen::CondMode {
    match m {
        CondMode::Dnf => frozen::CondMode::Dnf,
        CondMode::Cartesian => frozen::CondMode::Cartesian,
    }
}

side!(New, new, same_mode);
side!(Old, frozen, old_mode);

// -- Programs ----------------------------------------------------------------------------------

/// A guard, built by one of the constructors.
#[derive(Clone, Debug)]
pub enum GSpec {
    ClassIs(AccessPath, CallTargetObject),
    ClassIn(AccessPath, Vec<CallTargetObject>),
    ClassAny(AccessPath, Vec<CallTargetObject>),
    IndexIs(AccessPath, Str),
    IndexAny(AccessPath, Vec<Str>),
    Alloc(AccessPath),
}

/// The guard `discharge` removes: the `k`-th of the condition's guards in plain order, or one
/// the condition may not have.
#[derive(Clone, Debug)]
pub enum Pick {
    Of(usize),
    Fresh(GSpec),
}

/// One step. A register index is taken modulo the file's length. `Cond` results go to the
/// condition file and `Conds` results to the antichain file, unless they are larger than
/// [`MAX_MEMBERS`] members.
#[derive(Clone, Debug)]
pub enum Op {
    FromGuards(Vec<GSpec>),
    IsAlways(usize),
    MapRoots(usize, Renaming),
    Discharge(usize, Pick, Option<GSpec>, usize),
    /// `first_open(holder, holder)` or `(holder, other)`.
    FirstOpen(usize, bool),
    IsClosedIn(usize, bool),
    /// The `k`-th member of an antichain, in plain order, into the condition file.
    Member(usize, usize),

    Never,
    Always,
    Single(usize),
    FromConds(Vec<usize>),
    FromCondsIn(CondMode, Vec<usize>),
    HoldsAlways(usize),
    Covers(usize, usize),
    And(usize, usize),
    /// `and` of every pair of antichain registers, each in both orders: thousands of distinct
    /// pairs, so that two of them share a slot of the `and` memo.
    AndEvery,
    AndGuard(usize, GSpec),
    JoinMut(usize, usize),
    MeetMut(usize, usize),
    JoinAll(Vec<usize>),
    PartialCmp(usize, usize),
}

/// Antichains larger than this are compared but not kept, so products stay bounded.
const MAX_MEMBERS: usize = 48;

/// What a step returns, as plain values. `eq` is the new value's `==` against each register of
/// its file, before it is added.
#[derive(Debug, PartialEq)]
pub enum Out {
    Skip,
    Bool(bool),
    Order(Option<Ordering>),
    Guard(Option<PGuard>),
    Cond { value: Option<PCond>, eq: Vec<bool> },
    Conds { value: PConds, changed: Option<bool>, eq: Vec<bool> },
    Many(Vec<PConds>),
}

/// One implementation's registers.
struct State<S: Side> {
    cond: Vec<S::Cond>,
    conds: Vec<S::Conds>,
}

impl<S: Side> State<S> {
    fn new() -> Self {
        Self {
            cond: vec![S::from_guards(vec![])],
            conds: vec![S::never(), S::always()],
        }
    }

    fn c(&self, i: usize) -> &S::Cond {
        &self.cond[i % self.cond.len()]
    }

    fn x(&self, i: usize) -> &S::Conds {
        &self.conds[i % self.conds.len()]
    }

    fn put_cond(&mut self, c: Option<S::Cond>) -> Out {
        let Some(c) = c else {
            return Out::Cond { value: None, eq: vec![] };
        };
        let eq = self.cond.iter().map(|d| *d == c).collect();
        let value = Some(S::plain_cond(&c));
        self.cond.push(c);
        Out::Cond { value, eq }
    }

    fn put_conds(&mut self, x: S::Conds, changed: Option<bool>) -> Out {
        let eq = self.conds.iter().map(|y| *y == x).collect();
        let value = S::plain_conds(&x);
        if value.len() <= MAX_MEMBERS {
            self.conds.push(x);
        }
        Out::Conds { value, changed, eq }
    }

    /// The guard of `c` whose plain value is the `k`-th in plain order.
    fn pick(c: &S::Cond, k: usize) -> Option<S::Guard> {
        let mut gs: Vec<(PGuard, S::Guard)> =
            S::guards(c).into_iter().map(|g| (S::plain_guard(&g), g)).collect();
        gs.sort_by(|a, b| a.0.cmp(&b.0));
        (!gs.is_empty()).then(|| gs.swap_remove(k % gs.len()).1)
    }

    fn step(&mut self, op: &Op) -> Out {
        let q = |o: bool| if o { other() } else { holder() };
        match op {
            Op::FromGuards(specs) => {
                let c = S::from_guards(specs.iter().map(S::guard).collect());
                self.put_cond(Some(c))
            }
            Op::IsAlways(c) => Out::Bool(S::is_always(self.c(*c))),
            Op::MapRoots(c, r) => {
                let d = S::map_roots(self.c(*c), r);
                self.put_cond(d)
            }
            Op::Discharge(c, pick, by, extra) => {
                let c0 = self.c(*c).clone();
                let g = match pick {
                    Pick::Of(k) => match Self::pick(&c0, *k) {
                        Some(g) => g,
                        None => return Out::Skip,
                    },
                    Pick::Fresh(spec) => S::guard(spec),
                };
                let by = by.as_ref().map(S::guard);
                let d = S::discharge(&c0, &g, &by, &self.c(*extra).clone());
                self.put_cond(Some(d))
            }
            Op::FirstOpen(c, other) => {
                Out::Guard(S::first_open(self.c(*c), holder(), q(*other)).as_ref().map(S::plain_guard))
            }
            Op::IsClosedIn(c, other) => Out::Bool(S::is_closed_in(self.c(*c), holder(), q(*other))),
            Op::Member(x, k) => {
                let mut ms: Vec<(PCond, S::Cond)> =
                    S::members(self.x(*x)).into_iter().map(|c| (S::plain_cond(&c), c)).collect();
                if ms.is_empty() {
                    return Out::Skip;
                }
                ms.sort_by(|a, b| a.0.cmp(&b.0));
                let c = ms.swap_remove(k % ms.len()).1;
                self.put_cond(Some(c))
            }

            Op::Never => self.put_conds(S::never(), None),
            Op::Always => self.put_conds(S::always(), None),
            Op::Single(c) => {
                let x = S::single(self.c(*c).clone());
                self.put_conds(x, None)
            }
            Op::FromConds(cs) => {
                let x = S::from_conds(cs.iter().map(|&c| self.c(c).clone()).collect());
                self.put_conds(x, None)
            }
            Op::FromCondsIn(m, cs) => {
                let x = S::from_conds_in(*m, cs.iter().map(|&c| self.c(c).clone()).collect());
                self.put_conds(x, None)
            }
            Op::HoldsAlways(x) => Out::Bool(S::holds_always(self.x(*x))),
            Op::Covers(x, c) => Out::Bool(S::covers(self.x(*x), self.c(*c))),
            Op::AndEvery => {
                let xs = &self.conds;
                Out::Many(
                    xs.iter()
                        .flat_map(|x| xs.iter().map(move |y| S::plain_conds(&S::and(x, y))))
                        .collect(),
                )
            }
            Op::And(x, y) => {
                let z = S::and(self.x(*x), self.x(*y));
                self.put_conds(z, None)
            }
            Op::AndGuard(x, g) => {
                let z = S::and_guard(self.x(*x), S::guard(g));
                self.put_conds(z, None)
            }
            Op::JoinMut(x, y) => {
                let mut z = self.x(*x).clone();
                let changed = z.join_mut(self.x(*y).clone());
                self.put_conds(z, Some(changed))
            }
            Op::MeetMut(x, y) => {
                let mut z = self.x(*x).clone();
                let changed = z.meet_mut(self.x(*y).clone());
                self.put_conds(z, Some(changed))
            }
            Op::JoinAll(xs) => {
                let z = S::Conds::join_all(xs.iter().map(|&x| self.x(x).clone()).collect());
                self.put_conds(z, None)
            }
            Op::PartialCmp(x, y) => Out::Order(self.x(*x).partial_cmp(self.x(*y))),
        }
    }
}

/// Runs `ops` on both implementations, comparing every step.
fn check_program(ops: &[Op]) -> Result<(), String> {
    let (mut new, mut old) = (State::<New>::new(), State::<Old>::new());
    for (i, op) in ops.iter().enumerate() {
        let (n, o) = (new.step(op), old.step(op));
        if n != o {
            return Err(format!("step {i}: {op:?}\n  new: {n:?}\n  old: {o:?}"));
        }
    }
    Ok(())
}

/// Runs each program on a thread of its own, all at once.
fn check_programs(programs: &[Vec<Op>]) -> TestCaseResult {
    let failures: Vec<String> = std::thread::scope(|s| {
        let threads: Vec<_> = programs
            .iter()
            .map(|ops| s.spawn(move || check_program(ops)))
            .collect();
        threads
            .into_iter()
            .enumerate()
            .filter_map(|(t, h)| match h.join() {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(format!("thread {t}, {e}")),
                Err(_) => Some(format!("thread {t} panicked")),
            })
            .collect()
    });
    if failures.is_empty() {
        Ok(())
    } else {
        Err(TestCaseError::fail(failures.join("\n")))
    }
}

// -- Strategies --------------------------------------------------------------------------------

const CLASSES: [&str; 4] = ["W", "X", "Y", "Z"];
const CONSTS: [&str; 4] = ["a", "b", "c", "d"];

fn classes() -> impl Strategy<Value = Vec<CallTargetObject>> {
    subsequence(CLASSES.map(names::ty).to_vec(), 1..=3)
}

fn consts() -> impl Strategy<Value = Vec<Str>> {
    subsequence(CONSTS.map(Str::from).to_vec(), 1..=3)
}

fn gspec() -> impl Strategy<Value = GSpec> {
    let class = prop::sample::select(CLASSES.map(names::ty).to_vec());
    let konst = prop::sample::select(CONSTS.map(Str::from).to_vec());
    prop_oneof![
        3 => (key_path(), class).prop_map(|(p, t)| GSpec::ClassIs(p, t)),
        1 => (key_path(), classes()).prop_map(|(p, ts)| GSpec::ClassIn(p, ts)),
        2 => (key_path(), classes()).prop_map(|(p, ts)| GSpec::ClassAny(p, ts)),
        2 => (key_path(), konst).prop_map(|(p, s)| GSpec::IndexIs(p, s)),
        1 => (key_path(), consts()).prop_map(|(p, ss)| GSpec::IndexAny(p, ss)),
        1 => key_path().prop_map(GSpec::Alloc),
    ]
}

fn reg() -> impl Strategy<Value = usize> {
    any::<u16>().prop_map(usize::from)
}

fn mode() -> impl Strategy<Value = CondMode> {
    prop_oneof![Just(CondMode::Dnf), Just(CondMode::Cartesian)]
}

fn op() -> impl Strategy<Value = Op> {
    let pick = prop_oneof![
        3 => reg().prop_map(Pick::Of),
        1 => gspec().prop_map(Pick::Fresh),
    ];
    prop_oneof![
        // Conditions.
        6 => vec(gspec(), 0..=4).prop_map(Op::FromGuards),
        1 => reg().prop_map(Op::IsAlways),
        2 => (reg(), renaming()).prop_map(|(c, r)| Op::MapRoots(c, r)),
        3 => (reg(), pick, prop::option::of(gspec()), reg())
            .prop_map(|(c, g, by, e)| Op::Discharge(c, g, by, e)),
        1 => (reg(), any::<bool>()).prop_map(|(c, o)| Op::FirstOpen(c, o)),
        1 => (reg(), any::<bool>()).prop_map(|(c, o)| Op::IsClosedIn(c, o)),
        2 => (reg(), reg()).prop_map(|(x, k)| Op::Member(x, k)),
        // Antichains.
        1 => Just(Op::Never),
        1 => Just(Op::Always),
        3 => reg().prop_map(Op::Single),
        2 => vec(reg(), 0..=5).prop_map(Op::FromConds),
        2 => (mode(), vec(reg(), 0..=5)).prop_map(|(m, cs)| Op::FromCondsIn(m, cs)),
        1 => reg().prop_map(Op::HoldsAlways),
        3 => (reg(), reg()).prop_map(|(x, c)| Op::Covers(x, c)),
        6 => (reg(), reg()).prop_map(|(x, y)| Op::And(x, y)),
        1 => Just(Op::AndEvery),
        3 => (reg(), gspec()).prop_map(|(x, g)| Op::AndGuard(x, g)),
        6 => (reg(), reg()).prop_map(|(x, y)| Op::JoinMut(x, y)),
        2 => (reg(), reg()).prop_map(|(x, y)| Op::MeetMut(x, y)),
        2 => vec(reg(), 1..=5).prop_map(Op::JoinAll),
        2 => (reg(), reg()).prop_map(|(x, y)| Op::PartialCmp(x, y)),
    ]
}

/// Programs for this many threads.
const THREADS: usize = 4;

fn programs() -> impl Strategy<Value = Vec<Vec<Op>>> {
    vec(vec(op(), 1..=150), THREADS)
}

#[track_caller]
fn run_old_vs_new(m: CondMode, quick: u32) {
    let mut config = config(quick);
    config.source_file = Some(Location::caller().file());
    let mut runner = TestRunner::new(config);
    with_mode(m, || {
        Old::set_mode(m);
        let result = runner.run(&programs(), |ps| check_programs(&ps));
        Old::set_mode(CondMode::Dnf);
        if let Err(e) = result {
            panic!("{e}\n{runner}");
        }
    });
}

#[test]
fn old_vs_new_dnf() {
    in_own_process("cond_oracle::old_vs_new_dnf", || {
        run_old_vs_new(CondMode::Dnf, 256)
    });
}

#[test]
fn old_vs_new_cartesian() {
    in_own_process("cond_oracle::old_vs_new_cartesian", || {
        run_old_vs_new(CondMode::Cartesian, 256)
    });
}
