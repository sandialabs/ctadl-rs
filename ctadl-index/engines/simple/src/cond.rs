//! Conditions on summary facts: the replacement for call strings.
//!
//! A procedure whose critical statement cannot be decided from its own body
//! does not defer the statement. It decides it *conditionally*, once per
//! candidate outcome, and publishes each consequence under a [`Guard`] that
//! names the outcome in terms of its own parameters: "if the object at
//! `par_1@foo` dispatches `poly(Obj)` to `Y.poly`, then `ret@foo ⊇
//! par_2@foo`". A caller instantiates the fact between the argument
//! vertices of its call, and the guard moves with it onto those vertices.
//! It is discharged by *presence* — an allocation of the right type, a
//! constant — in the points-to set of the renamed path, or renamed again
//! onto one of the caller's own parameters.
//!
//! A guard names a set of outcomes, `par_1@foo ⇝ {Y.poly, Z.poly}`, and is
//! met when the points-to set holds a witness of any one of them. The rules
//! build only one-outcome guards; sets come from merging alternatives in
//! [`CondMode::Cartesian`]. Since points-to sets are may-sets, two guards on
//! one path are two presence requirements, and `p ⇝ {Y, Z} ∧ p ⇝ {Z, W}` is
//! weaker than `p ⇝ Z`: guards are never intersected.
//!
//! A [`Cond`] is a conjunction of guards, kept as a sorted set: two guards
//! that came from different critical statements are simply both required,
//! and the order they were discharged in does not matter. The empty `Cond`
//! is `true`.
//!
//! A fact may hold under several conditions, and holding under `C` makes
//! holding under any stronger condition redundant. [`Conds`] is that set of
//! minimal conditions — an antichain under implication — and it is an Ascent
//! [`Lattice`], so a relation keyed on the fact keeps one tuple whose
//! value grows, instead of one tuple per (redundant) condition.
//!
//! Guards, conjunctions and antichains are sorted by ids ([`AccessPath`]'s handles, a callee's
//! [`FunctionId`]), a constant by its string. That order is canonical within a run but not
//! reproducible across runs, and it is not the order of names, so printing ([`Show`]) sorts by
//! name as the order of the names would.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{self, AtomicU8};

use ascent::Lattice;
use ctadl_index::facts::{CallDispatchKey, FlowVariable, FunctionId, Path, Root, Str};
use ctadl_ir::cir::{Offset, PathSegment};

use crate::access_path::{AccessPath, Base, BaseExt, Constraint, Cx, IdNames, Names, Show};

/// How [`Conds::from_conds`], and so every lattice join, normalizes the
/// alternatives under which a fact holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CondMode {
    /// Keep every minimal alternative: exact.
    Dnf,
    /// Merge the alternatives into at most one conjunction, keeping a key
    /// every alternative constrains, with the union of their outcomes: an
    /// over-approximation that loses correlations between keys.
    Cartesian,
}

static MODE: AtomicU8 = AtomicU8::new(CondMode::Dnf as u8);

/// Sets the process-wide [`CondMode`].
pub fn set_mode(m: CondMode) {
    MODE.store(m as u8, atomic::Ordering::Relaxed);
}

/// The process-wide [`CondMode`]; [`CondMode::Dnf`] unless set.
pub fn mode() -> CondMode {
    if MODE.load(atomic::Ordering::Relaxed) == CondMode::Cartesian as u8 {
        CondMode::Cartesian
    } else {
        CondMode::Dnf
    }
}

/// What a guard's outcome can be: a callee or a constant.
pub trait Outcome: Copy + Eq + Hash {
    /// The order of outcomes within a guard: a constant by its string, a callee by its id, which
    /// is all a [`FunctionId`] has without a [`Names`] table.
    fn outcome_cmp(&self, other: &Self) -> Ordering;

    /// The outcome's name, as printed.
    fn name<'a>(&self, names: &'a dyn Names) -> Cow<'a, str>;
}

impl Outcome for FunctionId {
    fn outcome_cmp(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }

    fn name<'a>(&self, names: &'a dyn Names) -> Cow<'a, str> {
        names.function(*self)
    }
}

impl Outcome for Str {
    fn outcome_cmp(&self, other: &Self) -> Ordering {
        self.content_cmp(other)
    }

    fn name<'a>(&self, _: &'a dyn Names) -> Cow<'a, str> {
        Cow::Borrowed(self.as_str())
    }
}

/// A sorted, non-empty set without duplicates. A single outcome, which is
/// every guard the rules build, is stored inline.
#[derive(Clone)]
pub struct Outcomes<T>(Repr<T>);

#[derive(Clone)]
enum Repr<T> {
    One(T),
    Many(Arc<[T]>),
}

impl<T: Outcome> Outcomes<T> {
    fn one(t: T) -> Self {
        Self(Repr::One(t))
    }

    /// Panics on an empty set: a guard with no outcome could never be met.
    fn collect(items: impl IntoIterator<Item = T>) -> Self {
        let mut v: Vec<T> = items.into_iter().collect();
        v.sort_by(T::outcome_cmp);
        v.dedup();
        Self::from_sorted(v)
    }

    fn from_sorted(mut v: Vec<T>) -> Self {
        match v.len() {
            0 => panic!("a guard needs at least one outcome"),
            1 => Self::one(v.pop().unwrap()),
            _ => Self(Repr::Many(v.into())),
        }
    }

    pub fn as_slice(&self) -> &[T] {
        match &self.0 {
            Repr::One(t) => std::slice::from_ref(t),
            Repr::Many(ts) => ts,
        }
    }

    /// `self ⊆ other`.
    fn is_subset(&self, other: &Self) -> bool {
        let mut it = other.as_slice().iter();
        self.as_slice()
            .iter()
            .all(|x| it.by_ref().find(|y| y.outcome_cmp(x) != Ordering::Less) == Some(x))
    }

    /// `self ∪ other`.
    fn union(&self, other: &Self) -> Self {
        if self.is_subset(other) {
            return other.clone();
        }
        if other.is_subset(self) {
            return self.clone();
        }
        let (a, b) = (self.as_slice(), other.as_slice());
        let mut v = Vec::with_capacity(a.len() + b.len());
        let (mut i, mut j) = (0, 0);
        while i < a.len() && j < b.len() {
            match a[i].outcome_cmp(&b[j]) {
                Ordering::Less => {
                    v.push(a[i]);
                    i += 1;
                }
                Ordering::Greater => {
                    v.push(b[j]);
                    j += 1;
                }
                Ordering::Equal => {
                    v.push(a[i]);
                    i += 1;
                    j += 1;
                }
            }
        }
        v.extend_from_slice(&a[i..]);
        v.extend_from_slice(&b[j..]);
        Self::from_sorted(v)
    }

    /// The outcomes' names, sorted: the order printing uses.
    fn names<'a>(&self, names: &'a dyn Names) -> Vec<Cow<'a, str>> {
        let mut v: Vec<_> = self.as_slice().iter().map(|t| t.name(names)).collect();
        v.sort();
        v
    }

    fn fmt_names(&self, names: &dyn Names, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.names(names).as_slice() {
            [one] => write!(f, "{one}"),
            many => {
                write!(f, "{{")?;
                for (i, t) in many.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{t}")?;
                }
                write!(f, "}}")
            }
        }
    }
}

impl<T: Outcome> PartialEq for Outcomes<T> {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<T: Outcome> Eq for Outcomes<T> {}

impl<T: Outcome> PartialOrd for Outcomes<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T: Outcome> Ord for Outcomes<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        let (a, b) = (self.as_slice(), other.as_slice());
        a.iter()
            .zip(b)
            .map(|(x, y)| x.outcome_cmp(y))
            .find(|o| o.is_ne())
            .unwrap_or_else(|| a.len().cmp(&b.len()))
    }
}

impl<T: Outcome> Hash for Outcomes<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_slice().hash(state)
    }
}

/// Sorted by name, as printing in S's notation needs.
impl<T: Outcome> Show for Outcomes<T> {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_names(cx.names, f)
    }
}

/// Ids, sorted by [`IdNames`]' names.
impl<T: Outcome> fmt::Debug for Outcomes<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_names(&IdNames, f)
    }
}

/// One requirement on the context a fact was derived in.
///
/// The derived order sorts by kind, then by key — the path, and for dispatch
/// the signature — then by outcomes, so the guards of one key are adjacent
/// in a [`Cond`].
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Guard {
    /// `pt(recv)` holds an object whose type dispatches `sig` to one of
    /// `callees`.
    Dispatch {
        recv: AccessPath,
        sig: CallDispatchKey,
        callees: Outcomes<FunctionId>,
    },
    /// `pt(index)` holds one of the constants `values`: the `lv[v]` access
    /// resolves to `[value]` for it.
    IndexConst {
        index: AccessPath,
        values: Outcomes<Str>,
    },
    /// `pt(index)` holds an allocation, so the access resolves to `[π]`.
    IndexAlloc { index: AccessPath },
}

impl Guard {
    /// `pt(recv)` dispatches `sig` to `callee`.
    pub fn dispatch_to(recv: AccessPath, sig: CallDispatchKey, callee: FunctionId) -> Guard {
        Guard::Dispatch {
            recv,
            sig,
            callees: Outcomes::one(callee),
        }
    }

    /// `pt(recv)` dispatches `sig` to one of `callees`. Panics if empty.
    pub fn dispatch_any(
        recv: AccessPath,
        sig: CallDispatchKey,
        callees: impl IntoIterator<Item = FunctionId>,
    ) -> Guard {
        Guard::Dispatch {
            recv,
            sig,
            callees: Outcomes::collect(callees),
        }
    }

    /// `pt(index)` holds `value`.
    pub fn index_is(index: AccessPath, value: Str) -> Guard {
        Guard::IndexConst {
            index,
            values: Outcomes::one(value),
        }
    }

    /// `pt(index)` holds one of `values`. Panics if empty.
    pub fn index_any(index: AccessPath, values: impl IntoIterator<Item = Str>) -> Guard {
        Guard::IndexConst {
            index,
            values: Outcomes::collect(values),
        }
    }

    /// `pt(index)` holds an allocation.
    pub fn index_alloc(index: AccessPath) -> Guard {
        Guard::IndexAlloc { index }
    }

    /// The path whose points-to set decides this guard.
    pub fn path(&self) -> &AccessPath {
        match self {
            Guard::Dispatch { recv, .. } => recv,
            Guard::IndexConst { index, .. } | Guard::IndexAlloc { index } => index,
        }
    }

    /// The same requirement, asked of a different path.
    pub fn with_path(&self, path: AccessPath) -> Guard {
        match self {
            Guard::Dispatch { sig, callees, .. } => Guard::Dispatch {
                recv: path,
                sig: *sig,
                callees: callees.clone(),
            },
            Guard::IndexConst { values, .. } => Guard::IndexConst {
                index: path,
                values: values.clone(),
            },
            Guard::IndexAlloc { .. } => Guard::IndexAlloc { index: path },
        }
    }

    /// The signature a dispatch guard dispatches.
    pub fn sig(&self) -> Option<&CallDispatchKey> {
        match self {
            Guard::Dispatch { sig, .. } => Some(sig),
            _ => None,
        }
    }

    /// A dispatch guard's callees, sorted; empty for the other kinds.
    pub fn callees(&self) -> &[FunctionId] {
        match self {
            Guard::Dispatch { callees, .. } => callees.as_slice(),
            _ => &[],
        }
    }

    /// An index guard's constants, sorted; empty for the other kinds.
    pub fn consts(&self) -> &[Str] {
        match self {
            Guard::IndexConst { values, .. } => values.as_slice(),
            _ => &[],
        }
    }

    pub fn is_index_alloc(&self) -> bool {
        matches!(self, Guard::IndexAlloc { .. })
    }

    /// The number of outcomes: 1 for an allocation guard.
    fn width(&self) -> usize {
        self.callees().len().max(self.consts().len()).max(1)
    }

    /// Orders by kind and key, ignoring the outcomes: a prefix of the
    /// derived order.
    fn key_cmp(&self, other: &Guard) -> Ordering {
        match (self, other) {
            (
                Guard::Dispatch { recv, sig, .. },
                Guard::Dispatch {
                    recv: r2, sig: s2, ..
                },
            ) => recv.cmp(r2).then_with(|| sig.cmp(s2)),
            (Guard::IndexConst { index, .. }, Guard::IndexConst { index: i2, .. })
            | (Guard::IndexAlloc { index }, Guard::IndexAlloc { index: i2 }) => index.cmp(i2),
            _ => self.cmp(other),
        }
    }

    /// `other` implies `self`: the same kind and key, and `other`'s outcomes
    /// a subset of `self`'s.
    pub fn implied_by(&self, other: &Guard) -> bool {
        self.key_cmp(other) == Ordering::Equal && self.outcomes_within(other)
    }

    /// `other`'s outcomes are a subset of `self`'s. Both have one key.
    fn outcomes_within(&self, other: &Guard) -> bool {
        match (self, other) {
            (Guard::Dispatch { callees, .. }, Guard::Dispatch { callees: c2, .. }) => {
                c2.is_subset(callees)
            }
            (Guard::IndexConst { values, .. }, Guard::IndexConst { values: v2, .. }) => {
                v2.is_subset(values)
            }
            _ => true,
        }
    }

    /// The guard of this key whose outcomes are both guards' outcomes. Both
    /// have one key.
    fn union(&self, other: &Guard) -> Guard {
        match (self, other) {
            (Guard::Dispatch { recv, sig, callees }, Guard::Dispatch { callees: c2, .. }) => {
                Guard::Dispatch {
                    recv: *recv,
                    sig: *sig,
                    callees: callees.union(c2),
                }
            }
            (Guard::IndexConst { index, values }, Guard::IndexConst { values: v2, .. }) => {
                Guard::IndexConst {
                    index: *index,
                    values: values.union(v2),
                }
            }
            _ => self.clone(),
        }
    }

    /// Whether the guard is stated over one of `q`'s parameters, and so is
    /// something only a caller of `q` can decide. `holder` is the procedure whose row holds
    /// the guard.
    pub fn is_closed_in(&self, holder: FunctionId, q: FunctionId) -> bool {
        self.path().base.is_param_of(holder, q)
    }

    /// The guard in S's notation, its path printed by `path`.
    fn fmt_with(
        &self,
        names: &dyn Names,
        path: &dyn fmt::Display,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        match self {
            Guard::Dispatch { callees, .. } => {
                write!(f, "{path} ⇝ ")?;
                callees.fmt_names(names, f)
            }
            Guard::IndexConst { values, .. } => {
                write!(f, "{path} ∋ ")?;
                values.fmt_names(names, f)
            }
            Guard::IndexAlloc { .. } => write!(f, "{path} ∋ new"),
        }
    }
}

impl Show for Guard {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_with(cx.names, &self.path().show(cx), f)
    }
}

/// T's notation for the path, and ids for the callees.
impl fmt::Debug for Guard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_with(&IdNames, &DebugPath(self.path()), f)
    }
}

/// An access path's `Debug` as its `Display`.
struct DebugPath<'a>(&'a AccessPath);

impl fmt::Display for DebugPath<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

/// The end of the run of guards in `gs[i..]` that share `gs[i]`'s key.
fn key_run_end(gs: &[Guard], i: usize) -> usize {
    let mut j = i + 1;
    while j < gs.len() && gs[j].key_cmp(&gs[i]) == Ordering::Equal {
        j += 1;
    }
    j
}

/// A conjunction of guards: sorted, without duplicates, and without a guard
/// another one implies. Empty is `true`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Cond(Arc<[Guard]>);

impl Cond {
    /// `true`.
    pub fn always() -> Self {
        Self::default()
    }

    pub fn from_guards(guards: impl IntoIterator<Item = Guard>) -> Self {
        let mut v: Vec<Guard> = guards.into_iter().collect();
        v.sort();
        v.dedup();
        // Distinct one-outcome guards never imply each other.
        if v.iter().any(|g| g.width() > 1) {
            let mut keep = Vec::with_capacity(v.len());
            let mut i = 0;
            while i < v.len() {
                let end = key_run_end(&v, i);
                let run = &v[i..end];
                for (a, g) in run.iter().enumerate() {
                    if !run
                        .iter()
                        .enumerate()
                        .any(|(b, h)| a != b && g.implied_by(h))
                    {
                        keep.push(g.clone());
                    }
                }
                i = end;
            }
            v = keep;
        }
        Self(v.into())
    }

    pub fn is_always(&self) -> bool {
        self.0.is_empty()
    }

    pub fn guards(&self) -> &[Guard] {
        &self.0
    }

    /// `self ∧ other`.
    pub fn and(&self, other: &Cond) -> Cond {
        if other.is_always() {
            return self.clone();
        }
        if self.is_always() {
            return other.clone();
        }
        Self::from_guards(self.0.iter().chain(other.0.iter()).cloned())
    }

    /// `self ∧ g`.
    pub fn with(&self, g: Guard) -> Cond {
        Self::from_guards(self.0.iter().cloned().chain(std::iter::once(g)))
    }

    /// `other` is at least as strong: every guard of `self` is implied by
    /// some guard of `other`.
    pub fn implied_by(&self, other: &Cond) -> bool {
        // Both sorted, so each key's guards are adjacent: a merge walk.
        let o = &other.0;
        let mut j = 0;
        self.0.iter().all(|g| {
            while j < o.len() && o[j].key_cmp(g) == Ordering::Less {
                j += 1;
            }
            o[j..]
                .iter()
                .take_while(|h| h.key_cmp(g) == Ordering::Equal)
                .any(|h| g.outcomes_within(h))
        })
    }

    /// The first guard not yet stated over `q`'s parameters — one that must
    /// be discharged or renamed against `q`'s own points-to sets before the
    /// fact can be used. `holder` is the procedure whose row holds `self`.
    ///
    /// First in S's order of guards, by content ([`guard_content_cmp`]), not in stored order:
    /// the stored order compares paths by their interned ids, which depend on the order in
    /// which the process interned them, and the guard chosen here decides which staged facts
    /// are derived.
    pub fn first_open(&self, holder: FunctionId, q: FunctionId) -> Option<Guard> {
        self.0
            .iter()
            .filter(|g| !g.is_closed_in(holder, q))
            .min_by(|a, b| guard_content_cmp(a, b))
            .cloned()
    }

    /// Every guard is over one of `q`'s parameters.
    pub fn is_closed_in(&self, holder: FunctionId, q: FunctionId) -> bool {
        self.0.iter().all(|g| g.is_closed_in(holder, q))
    }

    /// Replace `g` by `by` (or drop it, when it has been discharged), and
    /// conjoin `extra` — the condition under which the discharging value was
    /// derived.
    pub fn discharge(&self, g: &Guard, by: &Option<Guard>, extra: &Cond) -> Cond {
        Self::from_guards(
            self.0
                .iter()
                .filter(|h| *h != g)
                .cloned()
                .chain(by.iter().cloned())
                .chain(extra.0.iter().cloned()),
        )
    }

    /// Rename every guard's root with `f`. `None` if some root has no image,
    /// which means the fact cannot be instantiated at this site.
    ///
    /// `f` maps a [`Root`], a formal or a global; a guard's root that is neither, a local or a
    /// call's vertex, has no image. At the call `insn` this is
    /// `c.map_roots(|r| Some(FlowVariable::call_root(insn, r)))`.
    pub fn map_roots(&self, f: impl Fn(Root) -> Option<FlowVariable>) -> Option<Cond> {
        if self.is_always() {
            return Some(self.clone());
        }
        let mut out = Vec::with_capacity(self.0.len());
        for g in self.0.iter() {
            let path = g.path();
            out.push(g.with_path(path.rebase(f(path.base.as_root()?)?)));
        }
        Some(Self::from_guards(out))
    }

    /// One guard per key: of several on a key, the one with the fewest
    /// outcomes, ties going to the first in order. `self` implies each of
    /// them, so any choice is sound; this one keeps the merge deterministic
    /// and as tight as one guard per key allows.
    fn narrowest_per_key(&self) -> Vec<Guard> {
        let mut out = Vec::with_capacity(self.0.len());
        let mut i = 0;
        while i < self.0.len() {
            let end = key_run_end(&self.0, i);
            let narrowest = self.0[i..end]
                .iter()
                .min_by_key(|g| g.width())
                .expect("a run is non-empty");
            out.push(narrowest.clone());
            i = end;
        }
        out
    }

    /// The guards in the order printing uses ([`guard_cmp_in`]).
    fn sorted_in<'a>(&'a self, cx: Cx<'_>) -> Vec<&'a Guard> {
        let mut gs: Vec<&Guard> = self.0.iter().collect();
        gs.sort_by(|a, b| guard_cmp_in(cx, a, b));
        gs
    }

    fn fmt_guards<G: AsRef<Guard>>(
        gs: &[G],
        f: &mut fmt::Formatter<'_>,
        mut guard: impl FnMut(&Guard, &mut fmt::Formatter<'_>) -> fmt::Result,
    ) -> fmt::Result {
        if gs.is_empty() {
            return write!(f, "true");
        }
        for (i, g) in gs.iter().enumerate() {
            if i > 0 {
                write!(f, " ∧ ")?;
            }
            guard(g.as_ref(), f)?;
        }
        Ok(())
    }
}

impl AsRef<Guard> for Guard {
    fn as_ref(&self) -> &Guard {
        self
    }
}

/// The guards sorted by name ([`guard_cmp_in`]).
impl Show for Cond {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Cond::fmt_guards(&self.sorted_in(cx), f, |g, f| g.fmt_in(cx, f))
    }
}

/// The guards' `Debug`, in stored order.
impl fmt::Debug for Cond {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Cond::fmt_guards(&self.0, f, fmt::Debug::fmt)
    }
}

/// The minimal conditions under which a fact holds: an antichain of
/// [`Cond`]s under implication, sorted. The empty antichain is "never"
/// (bottom); `{true}` is "always" (top). In [`CondMode::Cartesian`] it holds
/// at most one condition.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub struct Conds(Arc<[Cond]>);

impl Conds {
    /// Holds unconditionally.
    pub fn always() -> Self {
        Self(Arc::from([Cond::always()]))
    }

    pub fn single(c: Cond) -> Self {
        Self(Arc::from([c]))
    }

    /// `conds` normalized in the process-wide [`mode`].
    pub fn from_conds(conds: impl IntoIterator<Item = Cond>) -> Self {
        Self::from_conds_in(mode(), conds)
    }

    /// `conds` normalized in `m`. In [`CondMode::Dnf`], their minimal
    /// elements. In [`CondMode::Cartesian`], a single condition: the minimal
    /// elements, if there is only one, and otherwise their merge, which
    /// keeps each key every alternative has a guard on, with the union of
    /// each alternative's narrowest outcomes there.
    pub fn from_conds_in(m: CondMode, conds: impl IntoIterator<Item = Cond>) -> Self {
        let min = Self::minimal(conds.into_iter().collect());
        if m == CondMode::Dnf || min.len() <= 1 {
            return Self(min.into());
        }
        let mut merged = min[0].narrowest_per_key();
        for c in &min[1..] {
            let next = c.narrowest_per_key();
            let mut out = Vec::with_capacity(merged.len().min(next.len()));
            let (mut i, mut j) = (0, 0);
            while i < merged.len() && j < next.len() {
                match merged[i].key_cmp(&next[j]) {
                    Ordering::Less => i += 1,
                    Ordering::Greater => j += 1,
                    Ordering::Equal => {
                        out.push(merged[i].union(&next[j]));
                        i += 1;
                        j += 1;
                    }
                }
            }
            merged = out;
            if merged.is_empty() {
                break;
            }
        }
        // One guard per key, in key order: already a canonical `Cond`.
        Self::single(Cond(merged.into()))
    }

    /// The minimal elements of `v` under implication, sorted.
    fn minimal(mut v: Vec<Cond>) -> Vec<Cond> {
        // Shorter first. With one-outcome guards, implication is `⊆`, so
        // every potential subsumer is seen before the sets it subsumes. A
        // set-valued guard can make a longer condition the weaker one, so
        // then an arrival also evicts what it subsumes.
        v.sort_by(|a, b| a.0.len().cmp(&b.0.len()).then_with(|| a.cmp(b)));
        v.dedup();
        let sets = v.iter().any(|c| c.0.iter().any(|g| g.width() > 1));
        let mut keep: Vec<Cond> = Vec::with_capacity(v.len());
        for c in v {
            if keep.iter().any(|k| k.implied_by(&c)) {
                continue;
            }
            if sets {
                keep.retain(|k| !c.implied_by(k));
            }
            keep.push(c);
        }
        keep.sort();
        keep
    }

    pub fn iter(&self) -> impl Iterator<Item = &Cond> {
        self.0.iter()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Holds with no condition at all.
    pub fn holds_always(&self) -> bool {
        self.0.iter().any(Cond::is_always)
    }

    /// Some member of `self` is implied by `c`: the fact already holds
    /// whenever `c` does.
    pub fn covers(&self, c: &Cond) -> bool {
        self.0.iter().any(|k| k.implied_by(c))
    }

    /// `self ∧ other`: pairwise conjunction, normalized.
    pub fn and(&self, other: &Conds) -> Conds {
        if other.0.len() == 1 && other.0[0].is_always() {
            return self.clone();
        }
        if self.0.len() == 1 && self.0[0].is_always() {
            return other.clone();
        }
        Self::from_conds(
            self.0
                .iter()
                .flat_map(|a| other.0.iter().map(move |b| a.and(b))),
        )
    }

    /// `self ∧ g`.
    pub fn and_guard(&self, g: Guard) -> Conds {
        Self::from_conds(self.0.iter().map(|c| c.with(g.clone())))
    }

    fn fmt_conds<C>(
        cs: &[C],
        f: &mut fmt::Formatter<'_>,
        mut cond: impl FnMut(&C, &mut fmt::Formatter<'_>) -> fmt::Result,
    ) -> fmt::Result {
        write!(f, "{{")?;
        for (i, c) in cs.iter().enumerate() {
            if i > 0 {
                write!(f, " | ")?;
            }
            cond(c, f)?;
        }
        write!(f, "}}")
    }
}

impl PartialOrd for Conds {
    /// `a ≤ b` iff `b` holds whenever `a` does: every member of `a` is implied
    /// by some member of `b`.
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        let le = self.0.iter().all(|c| other.covers(c));
        let ge = other.0.iter().all(|c| self.covers(c));
        match (le, ge) {
            (true, true) => Some(Ordering::Equal),
            (true, false) => Some(Ordering::Less),
            (false, true) => Some(Ordering::Greater),
            (false, false) => None,
        }
    }
}

impl Lattice for Conds {
    fn meet_mut(&mut self, other: Self) -> bool {
        let m = self.and(&other);
        let changed = m != *self;
        *self = m;
        changed
    }

    fn join_mut(&mut self, other: Self) -> bool {
        // Nothing new: the value stays. Otherwise the join covers a member
        // of `other` that `self` did not, in either mode, so it changed.
        if other.0.iter().all(|c| self.covers(c)) {
            return false;
        }
        *self = Self::from_conds(self.0.iter().chain(other.0.iter()).cloned());
        true
    }
}

/// Each condition's guards sorted by name, and the conditions sorted by their guards, in
/// order ([`guard_cmp_in`]), as the order of names would sort them.
impl Show for Conds {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut cs: Vec<Vec<&Guard>> = self.0.iter().map(|c| c.sorted_in(cx)).collect();
        cs.sort_by(|a, b| {
            a.iter()
                .zip(b)
                .map(|(g, h)| guard_cmp_in(cx, g, h))
                .find(|o| o.is_ne())
                .unwrap_or_else(|| a.len().cmp(&b.len()))
        });
        Conds::fmt_conds(&cs, f, |gs, f| {
            Cond::fmt_guards(gs, f, |g, f| g.fmt_in(cx, f))
        })
    }
}

/// The conditions' `Debug`, in stored order.
impl fmt::Debug for Conds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Conds::fmt_conds(&self.0, f, fmt::Debug::fmt)
    }
}

/// One constraint of a published summary, with the condition it holds
/// under. `true` renders as the bare constraint.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Guarded {
    pub constraint: Constraint,
    pub cond: Cond,
}

impl Show for Guarded {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.cond.is_always() {
            write!(f, "{}", self.constraint.show(cx))
        } else {
            write!(f, "{} if {}", self.constraint.show(cx), self.cond.show(cx))
        }
    }
}

impl fmt::Debug for Guarded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.cond.is_always() {
            write!(f, "{:?}", self.constraint)
        } else {
            write!(f, "{:?} if {:?}", self.constraint, self.cond)
        }
    }
}

/// A hybrid summary: every constraint a procedure contributes, each under the
/// condition on its context that it needs.
pub type HybridSummary = BTreeSet<Guarded>;

// -- the order of names --------------------------------------------------------
//
// The stored order acts on ids. Printing sorts as the names would sort: guards by kind, then
// path, then signature, then outcomes, and paths by root kind (local, parameter, return slot,
// call argument, call result, global), then the root's name or index, then the accessors one by
// one (field, index, `[π]`, offset, `deref`, `#value`), a proper prefix first.

/// The order of two guards by content, as [`guard_cmp_in`] orders their names except that
/// statements, functions and signatures compare by id: kind, then path ([`path_content_cmp`]),
/// then signature and outcomes. Ids of functions and statements follow their names' order in
/// a program the EDB reader read.
fn guard_content_cmp(a: &Guard, b: &Guard) -> Ordering {
    fn rank(g: &Guard) -> u8 {
        match g {
            Guard::Dispatch { .. } => 0,
            Guard::IndexConst { .. } => 1,
            Guard::IndexAlloc { .. } => 2,
        }
    }
    rank(a)
        .cmp(&rank(b))
        .then_with(|| path_content_cmp(a.path(), b.path()))
        .then_with(|| match (a, b) {
            (
                Guard::Dispatch { sig, callees, .. },
                Guard::Dispatch {
                    sig: s2,
                    callees: c2,
                    ..
                },
            ) => sig
                .content_cmp(s2)
                .then_with(|| callees.as_slice().cmp(c2.as_slice())),
            (Guard::IndexConst { values, .. }, Guard::IndexConst { values: v2, .. }) => {
                let (x, y) = (values.as_slice(), v2.as_slice());
                x.iter()
                    .zip(y)
                    .map(|(s, t)| s.content_cmp(t))
                    .find(|o| o.is_ne())
                    .unwrap_or_else(|| x.len().cmp(&y.len()))
            }
            _ => Ordering::Equal,
        })
}

/// The order of two access paths by content, as [`path_cmp_in`] orders their names except
/// that a call's vertices compare by statement id.
fn path_content_cmp(a: &AccessPath, b: &AccessPath) -> Ordering {
    fn rank(b: &Base) -> u8 {
        match b {
            Base::Var(_) => 0,
            Base::Param(_) => 1,
            Base::Ret(_) => 2,
            Base::Arg(..) => 3,
            Base::ArgRet(..) => 4,
            Base::Global(_) => 5,
            Base::Site(_) => 6,
        }
    }
    let (x, y) = (a.base.base(), b.base.base());
    let base = match (x, y) {
        (Base::Var(u), Base::Var(v)) => u.content_cmp(&v),
        (Base::Param(i), Base::Param(j)) | (Base::Ret(i), Base::Ret(j)) => i.cmp(&j),
        (Base::Arg(s, i), Base::Arg(t, j)) | (Base::ArgRet(s, i), Base::ArgRet(t, j)) => {
            s.cmp(&t).then(i.cmp(&j))
        }
        (Base::Global(g), Base::Global(h)) => g.content_cmp(&h),
        (Base::Site(s), Base::Site(t)) => s.cmp(&t),
        _ => rank(&x).cmp(&rank(&y)),
    };
    base.then_with(|| accessors_cmp(a.accessors, b.accessors))
}

/// The order of two guarded constraints' names in `cx`, as S's derived order sorts them: the
/// constraint's kind (path, allocation, constant), its destination, its value, then the
/// condition.
pub(crate) fn guarded_cmp_in(cx: Cx<'_>, a: &Guarded, b: &Guarded) -> Ordering {
    fn rank(c: &Constraint) -> u8 {
        match c {
            Constraint::Path { .. } => 0,
            Constraint::Tag { .. } => 1,
            Constraint::Const { .. } => 2,
        }
    }
    let n = cx.names;
    let sup = |c: &Constraint| match c {
        Constraint::Path { sup, .. }
        | Constraint::Tag { sup, .. }
        | Constraint::Const { sup, .. } => *sup,
    };
    let (x, y) = (&a.constraint, &b.constraint);
    rank(x)
        .cmp(&rank(y))
        .then_with(|| path_cmp_in(cx, &sup(x), &sup(y)))
        .then_with(|| match (x, y) {
            (Constraint::Path { sub: s, .. }, Constraint::Path { sub: t, .. }) => {
                path_cmp_in(cx, s, t)
            }
            (Constraint::Tag { sub: s, .. }, Constraint::Tag { sub: t, .. }) => {
                n.object(*s).cmp(&n.object(*t))
            }
            (Constraint::Const { sub: s, .. }, Constraint::Const { sub: t, .. }) => {
                s.as_str().cmp(t.as_str())
            }
            _ => Ordering::Equal,
        })
        .then_with(|| {
            let (c, d) = (a.cond.sorted_in(cx), b.cond.sorted_in(cx));
            c.iter()
                .zip(&d)
                .map(|(g, h)| guard_cmp_in(cx, g, h))
                .find(|o| o.is_ne())
                .unwrap_or_else(|| c.len().cmp(&d.len()))
        })
}

/// The order of two guards' names in `cx`.
fn guard_cmp_in(cx: Cx<'_>, a: &Guard, b: &Guard) -> Ordering {
    fn rank(g: &Guard) -> u8 {
        match g {
            Guard::Dispatch { .. } => 0,
            Guard::IndexConst { .. } => 1,
            Guard::IndexAlloc { .. } => 2,
        }
    }
    let names = cx.names;
    rank(a)
        .cmp(&rank(b))
        .then_with(|| path_cmp_in(cx, a.path(), b.path()))
        .then_with(|| match (a, b) {
            (
                Guard::Dispatch { sig, callees, .. },
                Guard::Dispatch {
                    sig: s2,
                    callees: c2,
                    ..
                },
            ) => names
                .signature(*sig)
                .cmp(&names.signature(*s2))
                .then_with(|| callees.names(names).cmp(&c2.names(names))),
            (Guard::IndexConst { values, .. }, Guard::IndexConst { values: v2, .. }) => {
                values.names(names).cmp(&v2.names(names))
            }
            _ => Ordering::Equal,
        })
}

/// The order of two access paths' names in `cx`.
fn path_cmp_in(cx: Cx<'_>, a: &AccessPath, b: &AccessPath) -> Ordering {
    fn rank(b: &Base) -> u8 {
        match b {
            Base::Var(_) => 0,
            Base::Param(_) => 1,
            Base::Ret(_) => 2,
            Base::Arg(..) => 3,
            Base::ArgRet(..) => 4,
            Base::Global(_) => 5,
            Base::Site(_) => 6,
        }
    }
    let n = cx.names;
    let stmt = |s| n.statement(cx.holder, s);
    let (x, y) = (a.base.base(), b.base.base());
    let base = match (x, y) {
        (Base::Var(u), Base::Var(v)) => n.variable(u).cmp(&n.variable(v)),
        (Base::Param(i), Base::Param(j)) | (Base::Ret(i), Base::Ret(j)) => i.cmp(&j),
        (Base::Arg(s, i), Base::Arg(t, j)) | (Base::ArgRet(s, i), Base::ArgRet(t, j)) => {
            stmt(s).cmp(&stmt(t)).then(i.cmp(&j))
        }
        (Base::Global(g), Base::Global(h)) => n.global(g).cmp(&n.global(h)),
        (Base::Site(s), Base::Site(t)) => s.cmp(&t),
        _ => rank(&x).cmp(&rank(&y)),
    };
    base.then_with(|| accessors_cmp(a.accessors, b.accessors))
}

/// The order of two suffixes, segment by segment, a proper prefix first.
fn accessors_cmp(a: Path, b: Path) -> Ordering {
    fn rank(s: &PathSegment) -> u8 {
        match s {
            PathSegment::Field(_) => 0,
            PathSegment::Index(_) => 1,
            PathSegment::IndexUnknown => 2,
            PathSegment::Offset(_) => 3,
            PathSegment::Deref => 4,
            PathSegment::Value => 5,
        }
    }
    let (mut a, mut b) = (a.iter(), b.iter());
    loop {
        let (s, t) = match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(s), Some(t)) => (s, t),
        };
        let o = match (s, t) {
            (PathSegment::Field(x), PathSegment::Field(y))
            | (PathSegment::Index(x), PathSegment::Index(y)) => (**x).cmp(&**y),
            (PathSegment::Offset(Offset(x)), PathSegment::Offset(Offset(y))) => x.cmp(y),
            _ => rank(s).cmp(&rank(t)),
        };
        if o.is_ne() {
            return o;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use ctadl_index::facts::{CallDispatchKeyKind, InsnId, RootKind};

    use crate::access_path::ArgIdx;

    /// Test names. A function's id is its position, so ids follow the names' order and a
    /// guard's callees are stored in the order of their names.
    struct Table(&'static [&'static str]);

    static NAMES: Table = Table(&["W", "Y", "Z", "a", "bar", "foo"]);

    impl Table {
        fn f(&self, name: &str) -> FunctionId {
            let i = self.0.iter().position(|n| *n == name);
            FunctionId::new(i.unwrap_or_else(|| panic!("no function {name}")) as u32)
        }
    }

    impl Names for Table {
        fn function(&self, f: FunctionId) -> Cow<'_, str> {
            Cow::Borrowed(self.0[f.id as usize])
        }

        fn statement(&self, _: FunctionId, s: InsnId) -> Cow<'_, str> {
            Cow::Owned(format!("L{}", s.id))
        }

        fn signature(&self, k: CallDispatchKey) -> Cow<'_, str> {
            match k.kind() {
                CallDispatchKeyKind::Java(name, desc) => Cow::Owned(format!("{name}{desc}")),
                _ => Cow::Owned(k.to_string()),
            }
        }
    }

    /// The function `name`.
    fn f(name: &str) -> FunctionId {
        NAMES.f(name)
    }

    /// Printing a row held by `holder`.
    fn cx(holder: &str) -> Cx<'static> {
        Cx::new(&NAMES, f(holder))
    }

    /// The signature `name(desc)`, e.g. `poly(Obj)`.
    fn sig(s: &str) -> CallDispatchKey {
        let (name, desc) = s.split_at(s.find('(').expect("a signature has a descriptor"));
        CallDispatchKeyKind::Java(name.into(), desc.into()).into()
    }

    /// `par_i@p`; the holder is the row's, so `p` is only the name the test prints.
    fn d(_p: &str, i: ArgIdx, callee: &str) -> Guard {
        Guard::dispatch_to(AccessPath::param(i), sig("poly(Obj)"), f(callee))
    }

    #[test]
    fn a_cond_is_a_canonical_set() {
        let a = Cond::from_guards([d("foo", 1, "Z"), d("foo", 1, "Y"), d("foo", 1, "Y")]);
        let b = Cond::from_guards([d("foo", 1, "Y"), d("foo", 1, "Z")]);
        assert_eq!(a, b);
        assert_eq!(a.guards().len(), 2);
        assert!(Cond::always().is_always());
        assert_eq!(Cond::always().and(&a), a);
    }

    #[test]
    fn implication_is_subset() {
        let y = Cond::from_guards([d("foo", 1, "Y")]);
        let yz = Cond::from_guards([d("foo", 1, "Y"), d("foo", 2, "Z")]);
        assert!(y.implied_by(&yz));
        assert!(!yz.implied_by(&y));
        assert!(Cond::always().implied_by(&y));
        assert!(y.implied_by(&y));
    }

    #[test]
    fn conds_keep_only_the_minimal_conditions() {
        let y = Cond::from_guards([d("foo", 1, "Y")]);
        let yz = Cond::from_guards([d("foo", 1, "Y"), d("foo", 2, "Z")]);
        let z = Cond::from_guards([d("foo", 2, "Z")]);
        let cs = Conds::from_conds([yz.clone(), y.clone(), z.clone()]);
        assert_eq!(cs.len(), 2, "{}", cs.show(cx("foo")));
        assert!(cs.covers(&yz));

        // `true` subsumes everything.
        let all = Conds::from_conds([yz, Cond::always(), y]);
        assert_eq!(all, Conds::always());
        assert!(all.holds_always());
    }

    #[test]
    fn join_grows_and_reports_change() {
        let y = Cond::from_guards([d("foo", 1, "Y")]);
        let z = Cond::from_guards([d("foo", 1, "Z")]);
        let mut cs = Conds::single(y.clone());
        assert!(!cs.join_mut(Conds::single(y.clone())));
        assert!(
            !cs.join_mut(Conds::single(y.and(&z))),
            "a superset adds nothing"
        );
        assert!(cs.join_mut(Conds::single(z.clone())));
        assert_eq!(cs.len(), 2);
        assert!(cs.join_mut(Conds::always()));
        assert_eq!(cs, Conds::always());
        assert!(Conds::single(y) < Conds::always());
    }

    #[test]
    fn and_distributes_over_the_antichain() {
        let y = Cond::from_guards([d("foo", 1, "Y")]);
        let z = Cond::from_guards([d("foo", 1, "Z")]);
        let w = Cond::from_guards([d("foo", 2, "Y")]);
        let a = Conds::from_conds([y.clone(), z.clone()]);
        let b = Conds::single(w.clone());
        let ab = a.and(&b);
        assert_eq!(ab, Conds::from_conds([y.and(&w), z.and(&w)]));
        assert_eq!(a.and(&Conds::always()), a);
    }

    #[test]
    fn discharge_and_rename() {
        let g = d("foo", 1, "Y");
        let h = d("foo", 2, "Y");
        let c = Cond::from_guards([g.clone(), h.clone()]);
        assert_eq!(c.first_open(f("foo"), f("bar")), Some(g.clone()));
        assert!(c.is_closed_in(f("foo"), f("foo")));

        // Discharged outright: only `h` remains.
        assert_eq!(
            c.discharge(&g, &None, &Cond::always()),
            Cond::from_guards([h.clone()])
        );

        // Renamed through a callsite: par_i@foo -> par_i@bar.
        let renamed = c
            .map_roots(|r| match r.kind() {
                RootKind::Formal(i) if *i >= 0 => Some(Base::Param(*i).pack()),
                _ => None,
            })
            .unwrap();
        assert!(renamed.is_closed_in(f("bar"), f("bar")));
        assert_eq!(
            renamed.show(cx("bar")).to_string(),
            "par_1@bar ⇝ Y ∧ par_2@bar ⇝ Y"
        );
        // A root with no image means the fact cannot be instantiated.
        assert!(c.map_roots(|_| None).is_none());
    }

    // -- set-valued literals ------------------------------------------------
    //
    // Nothing here sets the global mode: these tests share a process with
    // every default-mode library test. Cartesian normalization is checked
    // through the pure `Conds::from_conds_in`; the global mode and the
    // lattice under it are checked in `tests/cartesian.rs`.

    /// `par_i@p ⇝ {callees}` for `poly(Obj)`.
    fn ds(_p: &str, i: ArgIdx, callees: &[&str]) -> Guard {
        Guard::dispatch_any(
            AccessPath::param(i),
            sig("poly(Obj)"),
            callees.iter().map(|c| f(c)),
        )
    }

    /// `par_i@p ∋ {consts}`.
    fn ic(_p: &str, i: ArgIdx, consts: &[&str]) -> Guard {
        Guard::index_any(AccessPath::param(i), consts.iter().map(|c| Str::from(*c)))
    }

    fn ia(_p: &str, i: ArgIdx) -> Guard {
        Guard::index_alloc(AccessPath::param(i))
    }

    fn cond<const N: usize>(gs: [Guard; N]) -> Cond {
        Cond::from_guards(gs)
    }

    fn dnf<const N: usize>(cs: [Cond; N]) -> Conds {
        Conds::from_conds_in(CondMode::Dnf, cs)
    }

    fn cart<const N: usize>(cs: [Cond; N]) -> Conds {
        Conds::from_conds_in(CondMode::Cartesian, cs)
    }

    #[test]
    fn the_default_mode_is_dnf() {
        assert_eq!(mode(), CondMode::Dnf);
    }

    // A one-element set is today's guard, built and rendered the same way.
    #[test]
    fn a_one_element_literal_is_the_single_outcome_guard() {
        assert_eq!(ds("foo", 1, &["Y"]), d("foo", 1, "Y"));
        assert_eq!(
            d("foo", 1, "Y").show(cx("foo")).to_string(),
            "par_1@foo ⇝ Y"
        );
        assert_eq!(
            ic("foo", 1, &["a"]),
            Guard::index_is(AccessPath::param(1), "a".into())
        );
        assert_eq!(
            ic("foo", 1, &["a"]).show(cx("foo")).to_string(),
            "par_1@foo ∋ a"
        );
        assert_eq!(ia("foo", 1).show(cx("foo")).to_string(), "par_1@foo ∋ new");
        assert!(ia("foo", 1).is_index_alloc());
    }

    #[test]
    fn a_set_literal_is_sorted_deduplicated_and_rendered_as_a_set() {
        let g = ds("foo", 1, &["Z", "Y", "Z"]);
        assert_eq!(g, ds("foo", 1, &["Y", "Z"]));
        assert_eq!(g.callees(), &[f("Y"), f("Z")][..]);
        assert!(g.consts().is_empty());
        assert_eq!(g.show(cx("foo")).to_string(), "par_1@foo ⇝ {Y, Z}");

        let k = ic("foo", 1, &["b", "a"]);
        assert_eq!(k.consts(), &[Str::from("a"), Str::from("b")][..]);
        assert!(k.callees().is_empty());
        assert_eq!(k.show(cx("foo")).to_string(), "par_1@foo ∋ {a, b}");
        assert!(ia("foo", 1).callees().is_empty() && ia("foo", 1).consts().is_empty());
    }

    #[test]
    #[should_panic]
    fn a_dispatch_literal_needs_a_callee() {
        ds("foo", 1, &[]);
    }

    #[test]
    #[should_panic]
    fn an_index_literal_needs_a_constant() {
        ic("foo", 1, &[]);
    }

    // `a` is implied by `b` when they agree on kind and key and `b`'s set is
    // a subset of `a`'s. The key is `(path, sig)` for dispatch, `path` for
    // the index kinds.
    #[test]
    fn a_literal_is_implied_by_a_smaller_set_on_the_same_key() {
        let yz = ds("foo", 1, &["Y", "Z"]);
        assert!(yz.implied_by(&ds("foo", 1, &["Y"])));
        assert!(yz.implied_by(&yz));
        assert!(!ds("foo", 1, &["Y"]).implied_by(&yz));
        assert!(!ds("foo", 1, &["Y"]).implied_by(&ds("foo", 1, &["Z"])));
        // Another path, another signature: another key.
        assert!(!yz.implied_by(&ds("foo", 2, &["Y"])));
        let other_sig = Guard::dispatch_to(AccessPath::param(1), sig("other()"), f("Y"));
        assert!(!yz.implied_by(&other_sig));

        let ab = ic("foo", 1, &["a", "b"]);
        assert!(ab.implied_by(&ic("foo", 1, &["b"])));
        assert!(!ic("foo", 1, &["b"]).implied_by(&ab));
        assert!(!ab.implied_by(&ic("foo", 2, &["b"])));
        assert!(ia("foo", 1).implied_by(&ia("foo", 1)));
        assert!(!ia("foo", 1).implied_by(&ia("foo", 2)));
        // Another kind on the same path implies nothing.
        assert!(!ia("foo", 1).implied_by(&ic("foo", 1, &["a"])));
        assert!(!ab.implied_by(&ia("foo", 1)));
        assert!(!ab.implied_by(&ds("foo", 1, &["a"])));
    }

    // `c` is implied by `d` when every literal of `c` is implied by some
    // literal of `d`.
    #[test]
    fn a_cond_is_implied_literal_by_literal() {
        let c = cond([ds("foo", 1, &["Y", "Z"]), ds("foo", 2, &["Y"])]);
        let d2 = cond([
            ds("foo", 1, &["Z"]),
            ds("foo", 2, &["Y"]),
            ds("foo", 3, &["Y"]),
        ]);
        assert!(c.implied_by(&d2));
        assert!(!d2.implied_by(&c));
        assert!(Cond::always().implied_by(&c));
        assert!(!c.implied_by(&Cond::always()));
        // `par_2` is only `{Y, Z}` in the stronger side: not implied.
        let e = cond([ds("foo", 1, &["Z"]), ds("foo", 2, &["Y", "Z"])]);
        assert!(!c.implied_by(&e));
    }

    #[test]
    fn a_conjunction_drops_a_literal_another_implies() {
        let y = cond([ds("foo", 1, &["Y"])]);
        assert_eq!(cond([ds("foo", 1, &["Y", "Z"]), ds("foo", 1, &["Y"])]), y);
        assert_eq!(cond([ds("foo", 1, &["Y"]), ds("foo", 1, &["Y", "Z"])]), y);
        assert_eq!(y.show(cx("foo")).to_string(), "par_1@foo ⇝ Y");
        assert_eq!(y.with(ds("foo", 1, &["W", "Y"])), y);
        assert_eq!(cond([ds("foo", 1, &["W", "Y"])]).and(&y), y);
        assert_eq!(
            cond([ic("foo", 1, &["a", "b"]), ic("foo", 1, &["a"])]),
            cond([ic("foo", 1, &["a"])])
        );
    }

    // `p ⇝ {Y, Z} ∧ p ⇝ {Z, W}` says `pt(p)` holds an object of one pair and
    // an object of the other, which is weaker than `p ⇝ Z`: never intersect.
    #[test]
    fn a_conjunction_keeps_incomparable_literals_on_one_key() {
        let c = cond([ds("foo", 1, &["Y", "Z"]), ds("foo", 1, &["W", "Z"])]);
        assert_eq!(c.guards().len(), 2, "{}", c.show(cx("foo")));
        assert_ne!(c, cond([ds("foo", 1, &["Z"])]));
        assert!(c.implied_by(&cond([ds("foo", 1, &["Z"])])));
        // Singletons, as DNF builds them.
        assert_eq!(cond([d("foo", 1, "Y"), d("foo", 1, "Z")]).guards().len(), 2);
    }

    // DNF keeps the minimal conditions, now under literal implication: of
    // `p ⇝ Y` and `p ⇝ {Y, Z}` only the weaker survives, whatever the order.
    #[test]
    fn dnf_keeps_the_weakest_of_comparable_conditions() {
        let y = cond([ds("foo", 1, &["Y"])]);
        let yz = cond([ds("foo", 1, &["Y", "Z"])]);
        assert_eq!(dnf([y.clone(), yz.clone()]), Conds::single(yz.clone()));
        assert_eq!(dnf([yz.clone(), y.clone()]), Conds::single(yz.clone()));
        // A longer condition implied by a shorter one's literal.
        let yw = cond([ds("foo", 1, &["Y"]), ds("foo", 2, &["W"])]);
        assert_eq!(dnf([yw, yz.clone()]), Conds::single(yz));
    }

    #[test]
    fn dnf_does_not_merge_alternatives() {
        let a = d("foo", 2, "Y");
        let cs = dnf([
            cond([a.clone(), d("foo", 1, "Y")]),
            cond([a, d("foo", 1, "Z")]),
        ]);
        assert_eq!(cs.len(), 2, "{}", cs.show(cx("foo")));
        // The global default is DNF, and `from_conds` follows it.
        let samples = [
            cond([d("foo", 1, "Y")]),
            cond([d("foo", 1, "Y"), d("foo", 2, "Z")]),
            cond([d("foo", 2, "Z")]),
            cond([d("foo", 1, "Z")]),
        ];
        assert_eq!(dnf(samples.clone()), Conds::from_conds(samples));
        assert!(dnf([]).is_empty());
    }

    // `(A ∧ p ⇝ Y) ∨ (A ∧ p ⇝ Z)` is `A ∧ p ⇝ {Y, Z}`.
    #[test]
    fn cartesian_unions_a_key_across_alternatives() {
        let a = ds("foo", 2, &["Y"]);
        let cs = cart([
            cond([a.clone(), ds("foo", 1, &["Y"])]),
            cond([a.clone(), ds("foo", 1, &["Z"])]),
        ]);
        assert_eq!(
            cs,
            Conds::single(cond([a.clone(), ds("foo", 1, &["Y", "Z"])]))
        );
        assert_eq!(
            cs.show(cx("foo")).to_string(),
            "{par_1@foo ⇝ {Y, Z} ∧ par_2@foo ⇝ Y}"
        );

        let ks = cart([cond([ic("foo", 1, &["a"])]), cond([ic("foo", 1, &["b"])])]);
        assert_eq!(ks, Conds::single(cond([ic("foo", 1, &["a", "b"])])));
        let ns = cart([cond([ia("foo", 1)]), cond([ia("foo", 1), a])]);
        assert_eq!(ns, Conds::single(cond([ia("foo", 1)])));
    }

    // `(A ∧ p ⇝ Y) ∨ B` keeps no literal on `p`: `B` says nothing about it.
    #[test]
    fn cartesian_drops_a_key_some_alternative_lacks() {
        let a = ds("foo", 2, &["Y"]);
        assert_eq!(
            cart([cond([a.clone(), ds("foo", 1, &["Y"])]), cond([a.clone()])]),
            Conds::single(cond([a.clone()]))
        );
        assert_eq!(
            cart([
                cond([a.clone(), ds("foo", 1, &["Y"])]),
                cond([ds("foo", 2, &["Z"]), ds("foo", 3, &["Y"])]),
            ]),
            Conds::single(cond([ds("foo", 2, &["Y", "Z"])]))
        );
        // No key in common: the merge is `true`.
        assert_eq!(
            cart([cond([a]), cond([ds("foo", 1, &["Y"])])]),
            Conds::always()
        );
    }

    // The key includes the signature and the kind: literals that differ in
    // either never merge.
    #[test]
    fn cartesian_merges_only_literals_of_one_kind_and_key() {
        let other_sig = Guard::dispatch_to(AccessPath::param(1), sig("other()"), f("Y"));
        assert_eq!(
            cart([cond([ds("foo", 1, &["Y"])]), cond([other_sig])]),
            Conds::always()
        );
        assert_eq!(
            cart([cond([ic("foo", 1, &["a"])]), cond([ia("foo", 1)])]),
            Conds::always()
        );
    }

    // Each alternative contributes its smallest set on the key: here
    // `p ⇝ {Y, Z} ∧ p ⇝ {W, Y, Z}` is already `p ⇝ {Y, Z}`.
    #[test]
    fn cartesian_unions_each_alternatives_smallest_set() {
        let cs = cart([
            cond([ds("foo", 1, &["Y", "Z"]), ds("foo", 1, &["W", "Y", "Z"])]),
            cond([ds("foo", 1, &["W"])]),
        ]);
        assert_eq!(cs, Conds::single(cond([ds("foo", 1, &["W", "Y", "Z"])])));
    }

    #[test]
    fn cartesian_true_absorbs_and_bottom_stays_bottom() {
        let a = ds("foo", 2, &["Y"]);
        assert_eq!(
            cart([
                cond([a.clone(), ds("foo", 1, &["Y"])]),
                Cond::always(),
                cond([a.clone()])
            ]),
            Conds::always()
        );
        assert!(cart([]).is_empty());
        assert_eq!(cart([]), Conds::default());
        // One alternative is itself.
        let c = cond([a, ds("foo", 1, &["Y", "Z"])]);
        assert_eq!(cart([c.clone()]), Conds::single(c));
    }

    // The tightest Cartesian over-approximation: at most one conjunction,
    // implied by every alternative.
    #[test]
    fn cartesian_result_is_one_cond_every_alternative_implies() {
        let a = ds("foo", 2, &["Y"]);
        let inputs: Vec<Vec<Cond>> = vec![
            vec![
                cond([a.clone(), d("foo", 1, "Y")]),
                cond([a.clone(), d("foo", 1, "Z")]),
            ],
            vec![
                cond([a.clone(), d("foo", 1, "Y")]),
                cond([d("foo", 3, "Y")]),
            ],
            vec![
                cond([d("foo", 1, "Y"), d("foo", 3, "Y")]),
                cond([d("foo", 1, "Z"), d("foo", 3, "Z")]),
                cond([d("foo", 1, "W"), d("foo", 3, "Y"), ia("foo", 4)]),
            ],
            vec![
                cond([ic("foo", 4, &["a"]), a.clone()]),
                cond([ic("foo", 4, &["b"])]),
            ],
        ];
        for alts in inputs {
            let cs = Conds::from_conds_in(CondMode::Cartesian, alts.clone());
            assert_eq!(cs.len(), 1, "{}", cs.show(cx("foo")));
            for c in &alts {
                assert!(
                    cs.covers(c),
                    "{} does not imply {}",
                    c.show(cx("foo")),
                    cs.show(cx("foo"))
                );
            }
        }
    }

    // In DNF mode: `a ≤ a ⊔ b`, `b ≤ a ⊔ b`, `a ≤ b` iff `a ⊔ b = b`, and
    // `join_mut` reports a change exactly when the value changed.
    #[test]
    fn partial_order_agrees_with_join_in_dnf() {
        let y = cond([d("foo", 1, "Y")]);
        let z = cond([d("foo", 1, "Z")]);
        let yw = cond([d("foo", 1, "Y"), d("foo", 2, "W")]);
        let samples = [
            Conds::default(),
            Conds::always(),
            Conds::single(y.clone()),
            Conds::single(z.clone()),
            Conds::single(yw.clone()),
            dnf([y.clone(), z.clone()]),
            dnf([yw, z]),
            Conds::single(cond([ds("foo", 1, &["Y", "Z"])])),
        ];
        let cx = cx("foo");
        for a in &samples {
            for b in &samples {
                let mut j = a.clone();
                let changed = j.join_mut(b.clone());
                let msg = format!("{} ⊔ {} = {}", a.show(cx), b.show(cx), j.show(cx));
                assert_eq!(changed, j != *a, "{msg}");
                assert!(*a <= j && *b <= j, "{msg}");
                assert_eq!(*a <= *b, j == *b, "{msg}");
            }
        }
    }
}

/// Tests of printing in the order of names when ids are in another order, which S's own tests,
/// whose ids follow their names, do not cover.
#[cfg(test)]
mod order_tests {
    use super::*;

    use ctadl_index::facts::{CallDispatchKeyKind, InsnId};

    /// Ids in the reverse of the names' order.
    struct Reversed;

    const FUNCTIONS: [&str; 4] = ["foo", "Z", "Y", "W"];

    impl Names for Reversed {
        fn function(&self, f: FunctionId) -> Cow<'_, str> {
            Cow::Borrowed(FUNCTIONS[f.id as usize])
        }
    }

    fn f(name: &str) -> FunctionId {
        FunctionId::new(FUNCTIONS.iter().position(|n| *n == name).unwrap() as u32)
    }

    fn cx() -> Cx<'static> {
        Cx::new(&Reversed, f("foo"))
    }

    fn ds(i: i16, callees: &[&str]) -> Guard {
        let sig = CallDispatchKeyKind::Java("poly".into(), "(Obj)".into()).into();
        Guard::dispatch_any(AccessPath::param(i), sig, callees.iter().map(|c| f(c)))
    }

    #[test]
    fn printing_sorts_outcomes_guards_and_conditions_by_name() {
        let g = ds(1, &["Y", "Z", "W"]);
        assert_eq!(g.callees(), &[f("Z"), f("Y"), f("W")][..]);
        assert_eq!(g.show(cx()).to_string(), "par_1@foo ⇝ {W, Y, Z}");

        let c = Cond::from_guards([ds(1, &["Y", "Z"]), ds(1, &["W", "Z"])]);
        assert_eq!(
            c.show(cx()).to_string(),
            "par_1@foo ⇝ {W, Z} ∧ par_1@foo ⇝ {Y, Z}"
        );

        let y = Cond::from_guards([ds(1, &["Y"])]);
        let z = Cond::from_guards([ds(1, &["Z"])]);
        let cs = Conds::from_conds_in(CondMode::Dnf, [y, z]);
        assert_eq!(cs.show(cx()).to_string(), "{par_1@foo ⇝ Y | par_1@foo ⇝ Z}");
    }

    #[test]
    fn printing_orders_paths_as_names_do() {
        // A return slot after every parameter, and a call's argument by its statement.
        let sig = CallDispatchKeyKind::Java("poly".into(), "(Obj)".into()).into();
        let on = |p: AccessPath| Guard::dispatch_to(p, sig, f("Y"));
        let c = Cond::from_guards([
            on(AccessPath::ret()),
            on(AccessPath::param(2)),
            on(AccessPath::arg(InsnId::new(2), 0)),
            on(AccessPath::arg(InsnId::new(10), 0)),
            on(AccessPath::param(1).field("g")),
            on(AccessPath::param(1).index_unknown()),
        ]);
        assert_eq!(
            c.show(cx()).to_string(),
            "par_1@foo.g ⇝ Y ∧ par_1@foo[π] ⇝ Y ∧ par_2@foo ⇝ Y ∧ ret@foo ⇝ Y \
             ∧ ⟨s10⟩:arg0 ⇝ Y ∧ ⟨s2⟩:arg0 ⇝ Y"
        );
    }
}
