//! Conditions on summary facts: the replacement for call strings.
//!
//! A procedure whose critical statement cannot be decided from its own body
//! does not defer the statement. It decides it *conditionally*, once per
//! candidate outcome, and publishes each consequence under a [`Guard`] that
//! names the outcome in terms of its own parameters: "if `par_1@foo` holds
//! an object of class `Y`, then `ret@foo ⊇ par_2@foo`". A caller
//! instantiates the fact between the argument vertices of its call, and the
//! guard moves with it onto those vertices.
//! It is discharged by *presence* — an allocation of the right type, a
//! constant — in the points-to set of the renamed path, or renamed again
//! onto one of the caller's own parameters.
//!
//! A guard names a set of outcomes, `par_1@foo : {Y, Z}`, and is met when
//! the points-to set holds a witness of any one of them. An index guard's
//! sets come only from merging alternatives in
//! [`CondMode::Cartesian`]. Since points-to sets are may-sets, two guards on
//! one path are two presence requirements, and `p : {Y, Z} ∧ p : {Z, W}` is
//! weaker than `p : Z`: guards are never intersected.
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
//! Guards, conjunctions and antichains are sorted by ids ([`AccessPath`]'s handles, a class's
//! [`CallTargetObject`]), a constant by its string. That order is canonical within a run but not
//! reproducible across runs, and it is not the order of names, so printing ([`Show`]) sorts by
//! name as the order of the names would.
//!
//! A [`Cond`] and a [`Conds`] are 4-byte handles to their members, hash-consed in process-wide
//! interners that never free ([`interner_stats`]): equality and hashing compare handles, and
//! `Conds::always()` is a constant. Their order is still their members' order, never the
//! handles', which depend on the order in which threads interned them.

use std::borrow::{Borrow, Cow};
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fmt;
use std::hash::Hash;
use std::num::NonZeroU32;
use std::sync::atomic::{self, AtomicU8, AtomicU32, AtomicU64, AtomicUsize};
use std::sync::LazyLock;

use ascent::Lattice;
use ctadl_index::facts::{CallTargetObject, FlowVariable, FunctionId, Path, Root, Str};
use ctadl_index::index_engine::profile::CondsWork;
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

/// What a guard's outcome can be: a class or a constant.
pub trait Outcome: Copy + Eq + Ord + Hash + 'static {
    /// The order of outcomes within a guard: a constant by its string, a class by its id, which
    /// is all a [`CallTargetObject`] has without a [`Names`] table.
    fn outcome_cmp(&self, other: &Self) -> Ordering;

    /// The outcome's name, as printed.
    fn name<'a>(&self, names: &'a dyn Names) -> Cow<'a, str>;

    /// The handle of a sorted set of two or more outcomes, interned.
    fn intern_set(ts: &[Self]) -> NonZeroU32;

    /// The set `intern_set` returned `raw` for.
    ///
    /// # Safety
    ///
    /// `raw` came from `intern_set` of this type.
    unsafe fn set(raw: NonZeroU32) -> &'static [Self];
}

immortal::id_handle! {
    /// A set of two or more classes.
    struct ClassSetId([CallTargetObject]) in 4 shards;
}

immortal::id_handle! {
    /// A set of two or more constants.
    struct ConstSetId([Str]) in 4 shards;
}

impl Outcome for CallTargetObject {
    fn outcome_cmp(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }

    fn name<'a>(&self, names: &'a dyn Names) -> Cow<'a, str> {
        names.object(*self)
    }

    fn intern_set(ts: &[Self]) -> NonZeroU32 {
        NonZeroU32::new(ClassSetId::intern(ts).raw()).expect("ids are never 0")
    }

    #[inline]
    unsafe fn set(raw: NonZeroU32) -> &'static [Self] {
        // SAFETY: the caller's contract.
        unsafe { ClassSetId::from_raw_unchecked(raw.get()) }.get()
    }
}

impl Outcome for Str {
    fn outcome_cmp(&self, other: &Self) -> Ordering {
        self.content_cmp(other)
    }

    fn name<'a>(&self, _: &'a dyn Names) -> Cow<'a, str> {
        Cow::Borrowed(self.as_str())
    }

    fn intern_set(ts: &[Self]) -> NonZeroU32 {
        NonZeroU32::new(ConstSetId::intern(ts).raw()).expect("ids are never 0")
    }

    #[inline]
    unsafe fn set(raw: NonZeroU32) -> &'static [Self] {
        // SAFETY: the caller's contract.
        unsafe { ConstSetId::from_raw_unchecked(raw.get()) }.get()
    }
}

/// A sorted (by [`Outcome::outcome_cmp`]), non-empty set without duplicates. A single outcome
/// is stored inline, and a larger set is a handle to it, interned: so equal sets are equal
/// handles, and equality, hashing and order act on the handle.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Outcomes<T>(Repr<T>);

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Repr<T> {
    One(T),
    /// An [`Outcome::intern_set`] handle.
    Many(NonZeroU32),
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
        Self::from_sorted(&v)
    }

    fn from_sorted(v: &[T]) -> Self {
        match v {
            [] => panic!("a guard needs at least one outcome"),
            [t] => Self::one(*t),
            _ => Self(Repr::Many(T::intern_set(v))),
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[T] {
        match &self.0 {
            Repr::One(t) => std::slice::from_ref(t),
            // SAFETY: a `Many` holds an `intern_set` handle.
            Repr::Many(raw) => unsafe { T::set(*raw) },
        }
    }

    /// `t ∈ self`.
    fn contains(&self, t: &T) -> bool {
        match &self.0 {
            Repr::One(u) => u == t,
            Repr::Many(_) => self
                .as_slice()
                .binary_search_by(|x| x.outcome_cmp(t))
                .is_ok(),
        }
    }

    /// `self ⊆ other`.
    #[inline]
    fn is_subset(&self, other: &Self) -> bool {
        if self == other {
            return true;
        }
        match (&self.0, &other.0) {
            (Repr::One(_), Repr::One(_)) | (Repr::Many(_), Repr::One(_)) => false,
            (Repr::One(t), Repr::Many(_)) => other.contains(t),
            (Repr::Many(_), Repr::Many(_)) => {
                let (a, b) = (self.as_slice(), other.as_slice());
                if a.len() > b.len() {
                    return false;
                }
                let mut it = b.iter();
                a.iter()
                    .all(|x| it.by_ref().find(|y| y.outcome_cmp(x) != Ordering::Less) == Some(x))
            }
        }
    }

    /// `self ∪ other`.
    fn union(&self, other: &Self) -> Self {
        if self.is_subset(other) {
            return *other;
        }
        if other.is_subset(self) {
            return *self;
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
        Self::from_sorted(&v)
    }

    #[inline]
    fn is_one(&self) -> bool {
        matches!(self.0, Repr::One(_))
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

/// Sorted by name, so the printed set does not depend on the order ids were minted in.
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

/// A set of classes.
pub type Classes = Outcomes<CallTargetObject>;

/// An Ascent aggregator: the set of the classes in its input, which is
/// never empty.
pub fn class_set<'a>(
    inp: impl Iterator<Item = (&'a CallTargetObject,)>,
) -> impl Iterator<Item = Classes> {
    std::iter::once(Outcomes::collect(inp.map(|(t,)| *t)))
}

/// One requirement on the context a fact was derived in.
///
/// The derived order sorts by kind, then by key — the path — then by
/// outcomes, so the guards of one key are adjacent in a [`Cond`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Guard {
    /// `pt(recv)` holds an object of one of `classes`.
    Class { recv: AccessPath, classes: Classes },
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
    /// `pt(recv)` holds an object of class `t`.
    pub fn class_is(recv: AccessPath, t: CallTargetObject) -> Guard {
        Guard::Class {
            recv,
            classes: Outcomes::one(t),
        }
    }

    /// `pt(recv)` holds an object of one of `classes`.
    pub fn class_in(recv: AccessPath, classes: Classes) -> Guard {
        Guard::Class { recv, classes }
    }

    /// `pt(recv)` holds an object of one of `classes`. Panics if empty.
    pub fn class_any(
        recv: AccessPath,
        classes: impl IntoIterator<Item = CallTargetObject>,
    ) -> Guard {
        Guard::Class {
            recv,
            classes: Outcomes::collect(classes),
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
            Guard::Class { recv, .. } => recv,
            Guard::IndexConst { index, .. } | Guard::IndexAlloc { index } => index,
        }
    }

    /// The same requirement, asked of a different path.
    pub fn with_path(&self, path: AccessPath) -> Guard {
        match self {
            Guard::Class { classes, .. } => Guard::Class {
                recv: path,
                classes: *classes,
            },
            Guard::IndexConst { values, .. } => Guard::IndexConst {
                index: path,
                values: *values,
            },
            Guard::IndexAlloc { .. } => Guard::IndexAlloc { index: path },
        }
    }

    /// A dispatch guard's classes, sorted by id; empty for the other kinds.
    pub fn classes(&self) -> &[CallTargetObject] {
        match self {
            Guard::Class { classes, .. } => classes.as_slice(),
            _ => &[],
        }
    }

    /// A dispatch guard that an object of class `t` meets.
    pub fn admits_class(&self, t: &CallTargetObject) -> bool {
        matches!(self, Guard::Class { classes, .. } if classes.contains(t))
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

    /// One outcome, or an allocation guard.
    #[inline]
    fn is_narrow(&self) -> bool {
        match self {
            Guard::Class { classes, .. } => classes.is_one(),
            Guard::IndexConst { values, .. } => values.is_one(),
            Guard::IndexAlloc { .. } => true,
        }
    }

    /// Orders by kind and key, ignoring the outcomes: a prefix of the
    /// derived order.
    fn key_cmp(&self, other: &Guard) -> Ordering {
        match (self, other) {
            (Guard::Class { recv, .. }, Guard::Class { recv: r2, .. }) => recv.cmp(r2),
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
            (Guard::Class { classes, .. }, Guard::Class { classes: c2, .. }) => {
                c2.is_subset(classes)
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
            (Guard::Class { recv, classes }, Guard::Class { classes: c2, .. }) => Guard::Class {
                recv: *recv,
                classes: classes.union(c2),
            },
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
    /// something only a caller of `q` can decide. `holder` is the procedure
    /// whose row holds the guard.
    pub fn is_closed_in(&self, holder: FunctionId, q: FunctionId) -> bool {
        self.path().base.is_param_of(holder, q)
    }

    /// The guard in the analysis's notation, its path printed by `path`.
    fn fmt_with(
        &self,
        names: &dyn Names,
        path: &dyn fmt::Display,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        match self {
            Guard::Class { classes, .. } => {
                write!(f, "{path} : ")?;
                classes.fmt_names(names, f)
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

/// The path's `Debug`, and ids for the outcomes.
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

/// The end of the run of guards in `gs[i..]` that share `g`'s key.
fn key_run_end_of(gs: &[Guard], i: usize, g: &Guard) -> usize {
    let mut j = i;
    while j < gs.len() && gs[j].key_cmp(g) == Ordering::Equal {
        j += 1;
    }
    j
}

/// `gs ∧ g`, canonical, for canonical `gs`; `None` if that is `gs`.
fn guards_with(gs: &[Guard], g: Guard) -> Option<Vec<Guard>> {
    let start = gs.partition_point(|h| h.key_cmp(&g) == Ordering::Less);
    let end = key_run_end_of(gs, start, &g);
    let run = &gs[start..end];
    // A guard of the run that implies `g` (or is `g`) leaves `gs` as it is; otherwise `g`
    // replaces the guards of the run it implies. No other key changes.
    if run.iter().any(|h| g.implied_by(h)) {
        return None;
    }
    let mut v = Vec::with_capacity(gs.len() + 1);
    v.extend_from_slice(&gs[..start]);
    let mut placed = false;
    for h in run {
        if h.implied_by(&g) {
            continue;
        }
        if !placed && g < *h {
            v.push(g);
            placed = true;
        }
        v.push(*h);
    }
    if !placed {
        v.push(g);
    }
    v.extend_from_slice(&gs[end..]);
    Some(v)
}

/// The canonical conjunction of two canonical ones: a merge by key, canonicalizing only the
/// keys both constrain.
fn merge_canonical(a: &[Guard], b: &[Guard]) -> Vec<Guard> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].key_cmp(&b[j]) {
            Ordering::Less => {
                out.push(a[i].clone());
                i += 1;
            }
            Ordering::Greater => {
                out.push(b[j].clone());
                j += 1;
            }
            Ordering::Equal => {
                let (end_a, end_b) = (key_run_end(a, i), key_run_end(b, j));
                let run: Vec<Guard> = a[i..end_a].iter().chain(&b[j..end_b]).cloned().collect();
                out.extend(canonical(run));
                (i, j) = (end_a, end_b);
            }
        }
    }
    out.extend_from_slice(&a[i..]);
    out.extend_from_slice(&b[j..]);
    out
}

/// `v` sorted, without duplicates, and without a guard another one implies: a [`Cond`]'s guards.
fn canonical(mut v: Vec<Guard>) -> Vec<Guard> {
    v.sort();
    v.dedup();
    // Distinct one-outcome guards never imply each other.
    if v.iter().any(|g| !g.is_narrow()) {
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
    v
}

/// The strongest conjunction of guards that both `a` and `b` imply, canonical: on each key both
/// have guards on, the union of each guard of `a` there with each of `b`'s. Both are canonical.
///
/// A guard is implied by `a` and by `b` exactly when its outcomes include those of a guard of
/// each, so these unions and the guards they imply are all of them: the result is the least
/// upper bound of `a` and `b` among conjunctions, and folding it over alternatives does not
/// depend on their order or grouping.
fn guards_both_imply(a: &[Guard], b: &[Guard]) -> Vec<Guard> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let (end_a, end_b) = (key_run_end(a, i), key_run_end(b, j));
        match a[i].key_cmp(&b[j]) {
            Ordering::Less => i = end_a,
            Ordering::Greater => j = end_b,
            Ordering::Equal => {
                for g in &a[i..end_a] {
                    out.extend(b[j..end_b].iter().map(|h| g.union(h)));
                }
                (i, j) = (end_a, end_b);
            }
        }
    }
    canonical(out)
}

/// Every guard of `a` is implied by some guard of `b`; both canonical.
fn guards_implied_by(a: &[Guard], b: &[Guard]) -> bool {
    if std::ptr::eq(a, b) {
        return true;
    }
    // Both sorted, so each key's guards are adjacent: a merge walk.
    let mut j = 0;
    a.iter().all(|g| {
        while j < b.len() && b[j].key_cmp(g) == Ordering::Less {
            j += 1;
        }
        b[j..]
            .iter()
            .take_while(|h| h.key_cmp(g) == Ordering::Equal)
            .any(|h| g.outcomes_within(h))
    })
}

immortal::id_handle! {
    /// The guards of a [`Cond`] other than `true`.
    struct GuardsId([Guard]) in 64 shards;
}

immortal::id_handle! {
    /// The members of a [`Conds`] other than "never" and "always".
    struct CondsId([Cond]) in 64 shards;
}

/// The entries and heap bytes of the conditions' interners, which never free.
pub fn interner_stats() -> [(&'static str, immortal::Stats); 2] {
    // The outcome sets are part of the conditions' memory.
    let (g, c, k) = (GuardsId::stats(), ClassSetId::stats(), ConstSetId::stats());
    let cond = immortal::Stats {
        entries: g.entries + c.entries + k.entries,
        bytes: g.bytes + c.bytes + k.bytes,
    };
    [("Cond", cond), ("Conds", CondsId::stats())]
}

/// A conjunction of guards: sorted, without duplicates, and without a guard
/// another one implies. Empty is `true`.
///
/// A handle to the interned guards (`None` for `true`); ordered by its guards.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
#[repr(transparent)]
pub struct Cond(Option<GuardsId>);

impl PartialOrd for Cond {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Cond {
    fn cmp(&self, other: &Self) -> Ordering {
        if self == other {
            return Ordering::Equal;
        }
        self.guards().cmp(other.guards())
    }
}

impl Cond {
    /// `true`.
    pub const fn always() -> Self {
        Self(None)
    }

    /// The condition of `gs`, which are already canonical.
    fn intern(gs: &[Guard]) -> Self {
        Self((!gs.is_empty()).then(|| intern_guards(gs)))
    }

    pub fn from_guards(guards: impl IntoIterator<Item = Guard>) -> Self {
        Self::intern(&canonical(guards.into_iter().collect()))
    }

    pub fn is_always(&self) -> bool {
        self.0.is_none()
    }

    pub fn guards(&self) -> &'static [Guard] {
        self.0.map_or(&[], GuardsId::get)
    }

    /// `self ∧ other`.
    pub fn and(&self, other: &Cond) -> Cond {
        if other.is_always() {
            return self.clone();
        }
        if self.is_always() {
            return other.clone();
        }
        if self == other {
            return self.clone();
        }
        let (a, b) = (self.guards(), other.guards());
        if guards_implied_by(a, b) {
            return other.clone();
        }
        if guards_implied_by(b, a) {
            return self.clone();
        }
        Self::intern(&merge_canonical(a, b))
    }

    /// `self ∧ g`.
    pub fn with(&self, g: Guard) -> Cond {
        match guards_with(self.guards(), g) {
            Some(v) => Self::intern(&v),
            None => self.clone(),
        }
    }

    /// The strongest conjunction both `self` and `other` imply ([`guards_both_imply`]),
    /// memoized: Cartesian merging folds it over the alternatives.
    fn lub(&self, other: &Cond) -> Cond {
        let (Some(a), Some(b)) = (self.0, other.0) else {
            return Cond::always();
        };
        if a == b {
            return self.clone();
        }
        let (a, b) = (a.raw() as u64, b.raw() as u64);
        // The key is unordered: the lub is commutative.
        let key = if a < b { a | b << 32 } else { b | a << 32 };
        if let Some(raw) = LUB_MEMO.get(key) {
            // SAFETY: the memo holds only the bits of conditions `lub` returned.
            return unsafe { Cond::from_raw(raw) };
        }
        let (x, y) = (self.guards(), other.guards());
        let r = if guards_implied_by(x, y) {
            self.clone()
        } else if guards_implied_by(y, x) {
            other.clone()
        } else {
            Cond::intern(&guards_both_imply(x, y))
        };
        LUB_MEMO.put(key, r.raw());
        r
    }

    /// The handle's bits, 0 for `true`.
    #[inline]
    fn raw(&self) -> u32 {
        self.0.map_or(0, GuardsId::raw)
    }

    /// The condition whose bits are `raw`.
    ///
    /// # Safety
    ///
    /// `raw` is [`Cond::raw`] of a condition this process made.
    #[inline]
    unsafe fn from_raw(raw: u32) -> Cond {
        // SAFETY: the caller's contract.
        Cond((raw != 0).then(|| unsafe { GuardsId::from_raw_unchecked(raw) }))
    }

    /// `other` is at least as strong: every guard of `self` is implied by
    /// some guard of `other`.
    pub fn implied_by(&self, other: &Cond) -> bool {
        self == other || guards_implied_by(self.guards(), other.guards())
    }

    /// The first guard not yet stated over `q`'s parameters — one that must
    /// be discharged or renamed against `q`'s own points-to sets before the
    /// fact can be used. `holder` is the procedure whose row holds `self`.
    ///
    /// First in the order of guards by content ([`guard_content_cmp`]), not in stored order:
    /// the stored order compares paths by their interned ids, which depend on the order in
    /// which the process interned them, and the guard chosen here decides which staged facts
    /// are derived.
    pub fn first_open(&self, holder: FunctionId, q: FunctionId) -> Option<Guard> {
        self.guards()
            .iter()
            .filter(|g| !g.is_closed_in(holder, q))
            .min_by(|a, b| guard_content_cmp(a, b))
            .cloned()
    }

    /// Every guard is over one of `q`'s parameters.
    pub fn is_closed_in(&self, holder: FunctionId, q: FunctionId) -> bool {
        self.guards().iter().all(|g| g.is_closed_in(holder, q))
    }

    /// Replace `g` by `by` (or drop it, when it has been discharged), and
    /// conjoin `extra` — the condition under which the discharging value was
    /// derived.
    pub fn discharge(&self, g: &Guard, by: &Option<Guard>, extra: &Cond) -> Cond {
        // Dropping a guard of a canonical conjunction leaves it canonical, and canonical form
        // keeps the strongest guards of a set however it is built up, so each step can be
        // the cheaper merge of canonical parts.
        let gs = self.guards();
        let mut v: Cow<'_, [Guard]> = match gs.iter().position(|h| h == g) {
            Some(i) => {
                let mut v = Vec::with_capacity(gs.len() + 1);
                v.extend_from_slice(&gs[..i]);
                v.extend_from_slice(&gs[i + 1..]);
                Cow::Owned(v)
            }
            None => Cow::Borrowed(gs),
        };
        if let Some(b) = by
            && let Some(w) = guards_with(&v, *b)
        {
            v = Cow::Owned(w);
        }
        let e = extra.guards();
        if !e.is_empty() && !guards_implied_by(e, &v) {
            if guards_implied_by(&v, e) {
                return extra.clone();
            }
            v = Cow::Owned(merge_canonical(&v, e));
        }
        match v {
            Cow::Borrowed(_) => self.clone(),
            Cow::Owned(v) => Self::intern(&v),
        }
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
        let gs = self.guards();
        let mut out = Vec::with_capacity(gs.len());
        // Guards often share a root: map each distinct root once.
        let mut seen: [(FlowVariable, FlowVariable); 8] = Default::default();
        let mut n = 0;
        for g in gs {
            let path = g.path();
            let base = match seen[..n].iter().find(|(b, _)| *b == path.base) {
                Some(&(_, image)) => image,
                None => {
                    let image = f(path.base.as_root()?)?;
                    if n < seen.len() {
                        seen[n] = (path.base, image);
                        n += 1;
                    }
                    image
                }
            };
            out.push(g.with_path(path.rebase(base)));
        }
        Some(Self::from_guards(out))
    }

    /// The guards in the order printing uses ([`guard_cmp_in`]).
    fn sorted_in<'a>(&'a self, cx: Cx<'_>) -> Vec<&'a Guard> {
        let mut gs: Vec<&Guard> = self.guards().iter().collect();
        gs.sort_by(|a, b| guard_cmp_in(cx, a, b));
        gs
    }

    fn fmt_guards<G: Borrow<Guard>>(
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
            guard(<G as Borrow<Guard>>::borrow(g), f)?;
        }
        Ok(())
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
        Cond::fmt_guards(self.guards(), f, fmt::Debug::fmt)
    }
}

/// A direct-mapped memo from a 64-bit key to a 32-bit handle, shared by every thread without
/// a lock. Each slot is a seqlock: a writer takes the slot by moving its sequence to odd, fills
/// it, and releases it even; a reader accepts a slot only if the sequence was even before and
/// unchanged after. So a torn entry is never returned, and a writer that loses the race simply
/// does not store. No key is 0, so an unwritten slot never matches.
struct Memo(LazyLock<Box<[MemoSlot]>>);

struct MemoSlot {
    seq: AtomicU32,
    key: AtomicU64,
    value: AtomicU32,
}

const MEMO_BITS: u32 = 18;

impl Memo {
    const fn new() -> Self {
        Self(LazyLock::new(|| {
            (0..1usize << MEMO_BITS)
                .map(|_| MemoSlot {
                    seq: AtomicU32::new(0),
                    key: AtomicU64::new(0),
                    value: AtomicU32::new(0),
                })
                .collect()
        }))
    }

    fn slot(&self, key: u64) -> &MemoSlot {
        // Fibonacci hashing: the multiply carries every bit of the key into the top bits.
        let h = key.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        &self.0[(h >> (u64::BITS - MEMO_BITS)) as usize]
    }

    fn get(&self, key: u64) -> Option<u32> {
        let slot = self.slot(key);
        let s1 = slot.seq.load(atomic::Ordering::Acquire);
        if s1 & 1 == 1 {
            return None;
        }
        let (k, v) = (
            slot.key.load(atomic::Ordering::Relaxed),
            slot.value.load(atomic::Ordering::Relaxed),
        );
        atomic::fence(atomic::Ordering::Acquire);
        (slot.seq.load(atomic::Ordering::Relaxed) == s1 && k == key).then_some(v)
    }

    /// Stores `value` under `key`; false if another writer held the slot.
    fn put(&self, key: u64, value: u32) -> bool {
        let slot = self.slot(key);
        let s = slot.seq.load(atomic::Ordering::Relaxed);
        if s & 1 == 1
            || slot
                .seq
                .compare_exchange(
                    s,
                    s.wrapping_add(1),
                    atomic::Ordering::Acquire,
                    atomic::Ordering::Relaxed,
                )
                .is_err()
        {
            return false;
        }
        // Pairs with the reader's acquire fence: a reader that sees either store below also
        // sees the odd sequence, so its second load of `seq` rejects the slot.
        atomic::fence(atomic::Ordering::Release);
        slot.key.store(key, atomic::Ordering::Relaxed);
        slot.value.store(value, atomic::Ordering::Relaxed);
        slot.seq.store(s.wrapping_add(2), atomic::Ordering::Release);
        true
    }
}

/// [`Conds::and`] of two handles, one memo per [`CondMode`]: the mode decides the result.
static AND_MEMO: [Memo; 2] = [Memo::new(), Memo::new()];

/// A slice's handle by its 64-bit hash, in front of an interner: a hit, checked against the
/// interned value, takes no lock.
static GUARDS_CACHE: Memo = Memo::new();
static CONDS_CACHE: Memo = Memo::new();

/// The hash of `v`, never 0.
#[inline]
fn hash_key<T: Hash + ?Sized>(v: &T) -> u64 {
    use std::hash::Hasher;
    let mut h = rustc_hash::FxHasher::default();
    v.hash(&mut h);
    h.finish() | 1
}

/// `GuardsId::intern(gs)`, through [`GUARDS_CACHE`].
fn intern_guards(gs: &[Guard]) -> GuardsId {
    let key = hash_key(gs);
    if let Some(raw) = GUARDS_CACHE.get(key) {
        // SAFETY: the cache holds only handles' bits.
        let id = unsafe { GuardsId::from_raw_unchecked(raw) };
        if id.get() == gs {
            return id;
        }
    }
    let id = GuardsId::intern(gs);
    GUARDS_CACHE.put(key, id.raw());
    id
}

/// `CondsId::intern(cs)`, through [`CONDS_CACHE`].
fn intern_conds(cs: &[Cond]) -> CondsId {
    let key = hash_key(cs);
    if let Some(raw) = CONDS_CACHE.get(key) {
        // SAFETY: the cache holds only handles' bits.
        let id = unsafe { CondsId::from_raw_unchecked(raw) };
        if id.get() == cs {
            return id;
        }
    }
    let id = CondsId::intern(cs);
    CONDS_CACHE.put(key, id.raw());
    id
}

/// [`Cond::lub`] of two handles.
static LUB_MEMO: Memo = Memo::new();

/// The join of two handles, one memo per [`CondMode`].
static JOIN_MEMO: [Memo; 2] = [Memo::new(), Memo::new()];

/// The memo key of an unordered pair of handles, neither reserved.
#[inline]
fn pair_key(a: &Conds, b: &Conds) -> u64 {
    let (a, b) = (a.0.get() as u64, b.0.get() as u64);
    if a < b { a | b << 32 } else { b | a << 32 }
}

/// What [`work`] counts.
#[derive(Clone, Copy)]
enum Count {
    AndCalls,
    AndMemoHits,
    AndMemoMisses,
    AndMemoLostStores,
    Joins,
    CartesianMerges,
}

const COUNTS: usize = Count::CartesianMerges as usize + 1;

/// One thread's counts, on a cache line of its own: a thread bumps only its own stripe, so the
/// threads of a parallel fixpoint never contend for a counter. Threads past [`STRIPES`] share.
#[repr(align(128))]
struct Stripe([AtomicU64; COUNTS]);

const STRIPES: usize = 64;

static STRIPE: [Stripe; STRIPES] =
    [const { Stripe([const { AtomicU64::new(0) }; COUNTS]) }; STRIPES];

static NEXT_STRIPE: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// This thread's turn at taking a stripe, `usize::MAX` before it took one. The first
    /// [`STRIPES`] threads own their stripes, so they count with a plain load and store
    /// instead of a read-modify-write; later threads share, and add atomically.
    static MY_STRIPE: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

#[inline]
fn count(c: Count, n: u64) {
    MY_STRIPE.with(|s| {
        let mut i = s.get();
        if i == usize::MAX {
            i = NEXT_STRIPE.fetch_add(1, atomic::Ordering::Relaxed);
            s.set(i);
        }
        let ctr = &STRIPE[i % STRIPES].0[c as usize];
        if i < STRIPES {
            ctr.store(ctr.load(atomic::Ordering::Relaxed) + n, atomic::Ordering::Relaxed);
        } else {
            ctr.fetch_add(n, atomic::Ordering::Relaxed);
        }
    });
}

/// The [`Conds`] work counted so far in this process, never reset.
pub fn work() -> CondsWork {
    let sum = |c: Count| {
        STRIPE
            .iter()
            .map(|s| s.0[c as usize].load(atomic::Ordering::Relaxed))
            .sum()
    };
    CondsWork {
        and_calls: sum(Count::AndCalls),
        and_memo_hits: sum(Count::AndMemoHits),
        and_memo_misses: sum(Count::AndMemoMisses),
        and_memo_lost_stores: sum(Count::AndMemoLostStores),
        joins: sum(Count::Joins),
        cartesian_merges: sum(Count::CartesianMerges),
    }
}

/// The minimal conditions under which a fact holds: an antichain of
/// [`Cond`]s under implication, sorted. The empty antichain is "never"
/// (bottom); `{true}` is "always" (top). In [`CondMode::Cartesian`] it holds
/// at most one condition.
///
/// A handle: `NEVER` and `ALWAYS` are reserved; an antichain of one condition other than
/// `true` is that condition's `GuardsId` bits, so a [`Conds`] of one member is the same bits
/// as its [`Cond`]; any other is a `CondsId`'s bits with [`MANY`] set. Both kinds of ids are at
/// least 64 (ids are `(local + 1) << 6 | shard` over 64 shards) and below [`MANY`].
#[derive(Clone, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Conds(NonZeroU32);

/// The tag of a handle of two or more members.
const MANY: u32 = 1 << 31;

/// The empty antichain's handle.
const NEVER: u32 = 1;
/// `{true}`'s handle.
const ALWAYS: u32 = 2;
/// `{true}`'s members.
static ALWAYS_MEMBERS: [Cond; 1] = [Cond::always()];

impl Default for Conds {
    /// Never: the bottom.
    fn default() -> Self {
        Self::reserved(NEVER)
    }
}

impl Conds {
    const fn reserved(raw: u32) -> Self {
        Self(NonZeroU32::new(raw).unwrap())
    }

    /// Holds unconditionally.
    pub const fn always() -> Self {
        Self::reserved(ALWAYS)
    }

    pub fn single(c: Cond) -> Self {
        Self::of_one(&c)
    }

    /// The antichain whose members are `min`, which are already minimal and sorted.
    fn intern(min: &[Cond]) -> Self {
        match min {
            [] => Self::default(),
            [c] => Self::of_one(c),
            _ => {
                let raw = intern_conds(min).raw();
                assert!(raw < MANY, "too many antichains");
                Self(NonZeroU32::new(raw | MANY).expect("ids are never 0"))
            }
        }
    }

    /// `{c}`: no interning.
    #[inline]
    fn of_one(c: &Cond) -> Self {
        match c.0 {
            None => Self::always(),
            Some(id) => {
                let raw = id.raw();
                assert!(raw < MANY, "too many conditions");
                Self(NonZeroU32::new(raw).expect("ids are never 0"))
            }
        }
    }

    /// The members, read without a lock.
    #[inline]
    fn members(&self) -> &[Cond] {
        match self.0.get() {
            NEVER => &[],
            ALWAYS => &ALWAYS_MEMBERS,
            // SAFETY: a handle with `MANY` was made by `intern` from a `CondsId`'s bits, and
            // its holder happens after that id was issued.
            raw if raw & MANY != 0 => unsafe { CondsId::from_raw_unchecked(raw & !MANY) }.get(),
            // SAFETY: any other handle is a non-`true` `Cond`'s bits (`of_one`), and `Cond` is
            // a transparent `Option<GuardsId>` whose `Some` has the same bits as the id.
            _ => std::slice::from_ref(unsafe { &*(self as *const Conds as *const Cond) }),
        }
    }

    /// `conds` normalized in the process-wide [`mode`].
    pub fn from_conds(conds: impl IntoIterator<Item = Cond>) -> Self {
        Self::from_conds_in(mode(), conds)
    }

    /// `conds` normalized in `m`. In [`CondMode::Dnf`], their minimal
    /// elements. In [`CondMode::Cartesian`], a single condition: the minimal
    /// elements, if there is only one, and otherwise the strongest
    /// conjunction of guards every one of them implies: on each key every
    /// alternative has a guard on, the union of one guard of each, for each
    /// choice of those guards, less the unions another implies.
    pub fn from_conds_in(m: CondMode, conds: impl IntoIterator<Item = Cond>) -> Self {
        match m {
            CondMode::Dnf => Self::intern(&Self::minimal(conds.into_iter().collect())),
            CondMode::Cartesian => Self::cartesian(conds.into_iter()),
        }
    }

    /// The Cartesian merge of `conds`: their least upper bound among conjunctions, folded one
    /// at a time. The lub of `a` and `b` is `a` itself when `b` implies `a`, so folding over
    /// every input is folding over the minimal ones, and no antichain is built.
    fn cartesian(mut conds: impl Iterator<Item = Cond>) -> Self {
        let Some(mut cur) = conds.next() else {
            return Self::default();
        };
        let mut merged = false;
        for c in conds {
            if cur.is_always() {
                break;
            }
            if c != cur {
                merged = true;
                cur = Cond::lub(&cur, &c);
            }
        }
        if merged {
            count(Count::CartesianMerges, 1);
        }
        Self::of_one(&cur)
    }

    /// The minimal elements of `v` under implication, sorted.
    fn minimal(mut v: Vec<Cond>) -> Vec<Cond> {
        // Shorter first. With one-outcome guards, implication is `⊆`, so
        // every potential subsumer is seen before the sets it subsumes. A
        // set-valued guard can make a longer condition the weaker one, so
        // then an arrival also evicts what it subsumes.
        v.sort_by(|a, b| {
            a.guards()
                .len()
                .cmp(&b.guards().len())
                .then_with(|| a.cmp(b))
        });
        v.dedup();
        let sets = v.iter().any(|c| c.guards().iter().any(|g| !g.is_narrow()));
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
        self.members().iter()
    }

    pub fn len(&self) -> usize {
        self.members().len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.get() == NEVER
    }

    /// Holds with no condition at all.
    pub fn holds_always(&self) -> bool {
        // `true` is implied by every condition, so an antichain holding it holds nothing else.
        self.0.get() == ALWAYS
    }

    /// Some member of `self` is implied by `c`: the fact already holds
    /// whenever `c` does.
    pub fn covers(&self, c: &Cond) -> bool {
        self.members().iter().any(|k| k.implied_by(c))
    }

    /// `self ∧ other`: pairwise conjunction, normalized.
    pub fn and(&self, other: &Conds) -> Conds {
        count(Count::AndCalls, 1);
        if other.holds_always() || self == other {
            return self.clone();
        }
        if self.holds_always() {
            return other.clone();
        }
        if self.is_empty() || other.is_empty() {
            return Self::default();
        }
        // The key is unordered: `and` is commutative.
        let key = pair_key(self, other);
        let memo = &AND_MEMO[mode() as usize];
        if let Some(raw) = memo.get(key) {
            count(Count::AndMemoHits, 1);
            // The memo returns only a whole result `put` stored, the bits of a handle `and`
            // returned (never 0).
            return Self(NonZeroU32::new(raw).expect("a stored handle"));
        }
        count(Count::AndMemoMisses, 1);
        let r = self.and_uncached(other);
        if !memo.put(key, r.0.get()) {
            count(Count::AndMemoLostStores, 1);
        }
        r
    }

    fn and_uncached(&self, other: &Conds) -> Conds {
        Self::from_conds(
            self.members()
                .iter()
                .flat_map(|a| other.members().iter().map(move |b| a.and(b))),
        )
    }

    /// `self ∧ g`.
    pub fn and_guard(&self, g: Guard) -> Conds {
        Self::from_conds(self.members().iter().map(|c| c.with(g.clone())))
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
        if self == other {
            return Some(Ordering::Equal);
        }
        let le = self.members().iter().all(|c| other.covers(c));
        let ge = other.members().iter().all(|c| self.covers(c));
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
        count(Count::Joins, 1);
        // Nothing new: the value stays. Otherwise the join covers a member
        // of `other` that `self` did not, in either mode, so it changed.
        if *self == other || self.holds_always() || other.is_empty() {
            return false;
        }
        if other.holds_always() {
            *self = other;
            return true;
        }
        // The key is ordered: when `self` covers `other` the join is `self` as it is, which
        // need not be the mode's normal form (a DNF antichain joined in Cartesian).
        let key = self.0.get() as u64 | (other.0.get() as u64) << 32;
        let memo = &JOIN_MEMO[mode() as usize];
        let r = match memo.get(key) {
            // The memo returns only a whole result `put` stored, a handle's bits (never 0).
            Some(raw) => Self(NonZeroU32::new(raw).expect("a stored handle")),
            None => {
                let r = if other.members().iter().all(|c| self.covers(c)) {
                    self.clone()
                } else {
                    Self::from_conds(self.members().iter().chain(other.members()).cloned())
                };
                memo.put(key, r.0.get());
                r
            }
        };
        if r == *self {
            return false;
        }
        *self = r;
        true
    }
}

/// `{true}` is the top: a row of a [`crate::lat`] relation that holds always stores no value.
impl crate::lat::LatTop for Conds {
    #[inline]
    fn is_top(&self) -> bool {
        self.holds_always()
    }

    fn top() -> &'static Self {
        static TOP: Conds = Conds::always();
        &TOP
    }

    /// In [`CondMode::Dnf`], the minimal members of the union, found once. In
    /// [`CondMode::Cartesian`], one join at a time, which skips each value the result already
    /// covers instead of comparing every pair; the join is associative, so the order does not
    /// matter.
    fn join_all(ls: Vec<Self>) -> Self {
        assert!(!ls.is_empty(), "a value to join");
        if ls.len() == 1 {
            return ls.into_iter().next().unwrap();
        }
        if mode() == CondMode::Dnf {
            count(Count::Joins, ls.len() as u64 - 1);
            return Self::from_conds_in(
                CondMode::Dnf,
                ls.iter().flat_map(|x| x.members()).cloned(),
            );
        }
        let mut ls = ls.into_iter();
        let mut l = ls.next().unwrap();
        for x in ls {
            l.join_mut(x);
        }
        l
    }
}

/// Each condition's guards sorted by name, and the conditions sorted by their guards, in
/// order ([`guard_cmp_in`]), as the order of names would sort them.
impl Show for Conds {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut cs: Vec<Vec<&Guard>> = self.members().iter().map(|c| c.sorted_in(cx)).collect();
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
        Conds::fmt_conds(self.members(), f, fmt::Debug::fmt)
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
// path, then outcomes, and paths by root kind (local, parameter, return slot, call argument,
// call result, global, deep-read result), then the root's name or index, then the accessors one
// by one (field, index, `[π]`, offset, `deref`, `#value`), a proper prefix first.

/// A guard's kind, in the order both orders of guards sort kinds.
fn guard_rank(g: &Guard) -> u8 {
    match g {
        Guard::Class { .. } => 0,
        Guard::IndexConst { .. } => 1,
        Guard::IndexAlloc { .. } => 2,
    }
}

/// A root's kind, in the order both orders of paths sort kinds.
fn base_rank(b: &Base) -> u8 {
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

/// The order of two guards by content, as [`guard_cmp_in`] orders their names except that
/// statements and functions (a class that is a function) compare by id: kind, then path
/// ([`path_content_cmp`]), then outcomes.
fn guard_content_cmp(a: &Guard, b: &Guard) -> Ordering {
    guard_rank(a)
        .cmp(&guard_rank(b))
        .then_with(|| path_content_cmp(a.path(), b.path()))
        .then_with(|| match (a, b) {
            (Guard::Class { classes, .. }, Guard::Class { classes: c2, .. }) => {
                let (x, y) = (classes.as_slice(), c2.as_slice());
                x.iter()
                    .zip(y)
                    .map(|(s, t)| s.content_cmp(t))
                    .find(|o| o.is_ne())
                    .unwrap_or_else(|| x.len().cmp(&y.len()))
            }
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
    let (x, y) = (a.base.base(), b.base.base());
    let base = match (x, y) {
        (Base::Var(u), Base::Var(v)) => u.content_cmp(&v),
        (Base::Param(i), Base::Param(j)) | (Base::Ret(i), Base::Ret(j)) => i.cmp(&j),
        (Base::Arg(s, i), Base::Arg(t, j)) | (Base::ArgRet(s, i), Base::ArgRet(t, j)) => {
            s.cmp(&t).then(i.cmp(&j))
        }
        (Base::Global(g), Base::Global(h)) => g.content_cmp(&h),
        (Base::Site(s), Base::Site(t)) => s.cmp(&t),
        _ => base_rank(&x).cmp(&base_rank(&y)),
    };
    base.then_with(|| accessors_cmp(a.accessors, b.accessors))
}

/// The order of two guarded constraints by their names in `cx`: the constraint's kind (path,
/// allocation, constant), its destination, its value, then the condition.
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
    let names = cx.names;
    guard_rank(a)
        .cmp(&guard_rank(b))
        .then_with(|| path_cmp_in(cx, a.path(), b.path()))
        .then_with(|| match (a, b) {
            (Guard::Class { classes, .. }, Guard::Class { classes: c2, .. }) => {
                classes.names(names).cmp(&c2.names(names))
            }
            (Guard::IndexConst { values, .. }, Guard::IndexConst { values: v2, .. }) => {
                values.names(names).cmp(&v2.names(names))
            }
            _ => Ordering::Equal,
        })
}

/// The order of two access paths' names in `cx`.
fn path_cmp_in(cx: Cx<'_>, a: &AccessPath, b: &AccessPath) -> Ordering {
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
        _ => base_rank(&x).cmp(&base_rank(&y)),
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
mod props;

#[cfg(test)]
mod tests {
    use super::*;

    use ctadl_index::facts::{CallTargetObjectKind, InsnId, RootKind};

    use crate::access_path::ArgIdx;

    /// Test names. A function's id is its position, so ids follow the names' order. A class
    /// is a function's target object ([`cls`]), printed by the function's name.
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

        fn object(&self, t: CallTargetObject) -> Cow<'_, str> {
            match t.kind() {
                CallTargetObjectKind::FunctionId(f) => self.function(*f),
                _ => Cow::Owned(t.to_string()),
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

    /// The class `name`.
    fn cls(name: &str) -> CallTargetObject {
        CallTargetObjectKind::FunctionId(f(name)).into()
    }

    /// `par_i@p : class`; the holder is the row's, so `p` is only the name the test prints.
    fn d(_p: &str, i: ArgIdx, class: &str) -> Guard {
        Guard::class_is(AccessPath::param(i), cls(class))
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
            "par_1@bar : Y ∧ par_2@bar : Y"
        );
        // A root with no image means the fact cannot be instantiated.
        assert!(c.map_roots(|_| None).is_none());
    }

    // -- set-valued guards --------------------------------------------------
    //
    // Nothing here sets the global mode: these tests share a process with
    // every default-mode library test. Cartesian normalization is checked
    // through the pure `Conds::from_conds_in`; the global mode and the
    // lattice under it are checked in `tests/cartesian.rs`.

    /// `par_i@p : {classes}`.
    fn ds(_p: &str, i: ArgIdx, classes: &[&str]) -> Guard {
        Guard::class_any(AccessPath::param(i), classes.iter().map(|c| cls(c)))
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

    // A one-element set is the single-outcome guard, built and rendered the
    // same way.
    #[test]
    fn a_one_element_guard_is_the_single_outcome_guard() {
        assert_eq!(ds("foo", 1, &["Y"]), d("foo", 1, "Y"));
        assert_eq!(
            d("foo", 1, "Y").show(cx("foo")).to_string(),
            "par_1@foo : Y"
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
    fn a_set_guard_is_sorted_deduplicated_and_rendered_as_a_set() {
        let g = ds("foo", 1, &["Z", "Y", "Z"]);
        assert_eq!(g, ds("foo", 1, &["Y", "Z"]));
        let mut want = [cls("Y"), cls("Z")];
        want.sort();
        assert_eq!(g.classes(), &want[..]);
        assert!(g.consts().is_empty());
        assert_eq!(g.show(cx("foo")).to_string(), "par_1@foo : {Y, Z}");

        let k = ic("foo", 1, &["b", "a"]);
        assert_eq!(k.consts(), &[Str::from("a"), Str::from("b")][..]);
        assert!(k.classes().is_empty());
        assert_eq!(k.show(cx("foo")).to_string(), "par_1@foo ∋ {a, b}");
        assert!(ia("foo", 1).classes().is_empty() && ia("foo", 1).consts().is_empty());
    }

    #[test]
    #[should_panic]
    fn a_dispatch_guard_needs_a_class() {
        ds("foo", 1, &[]);
    }

    #[test]
    #[should_panic]
    fn an_index_guard_needs_a_constant() {
        ic("foo", 1, &[]);
    }

    // `a` is implied by `b` when they agree on kind and key and `b`'s set is
    // a subset of `a`'s. The key is the path, for every kind.
    #[test]
    fn a_guard_is_implied_by_a_smaller_set_on_the_same_key() {
        let yz = ds("foo", 1, &["Y", "Z"]);
        assert!(yz.implied_by(&ds("foo", 1, &["Y"])));
        assert!(yz.implied_by(&yz));
        assert!(!ds("foo", 1, &["Y"]).implied_by(&yz));
        assert!(!ds("foo", 1, &["Y"]).implied_by(&ds("foo", 1, &["Z"])));
        // Another path: another key.
        assert!(!yz.implied_by(&ds("foo", 2, &["Y"])));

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

    // `c` is implied by `d` when every guard of `c` is implied by some
    // guard of `d`.
    #[test]
    fn a_cond_is_implied_guard_by_guard() {
        // With one-outcome guards, a superset of the guards implies the set.
        let y = cond([d("foo", 1, "Y")]);
        let yz = cond([d("foo", 1, "Y"), d("foo", 2, "Z")]);
        assert!(y.implied_by(&yz));
        assert!(!yz.implied_by(&y));
        assert!(Cond::always().implied_by(&y));
        assert!(y.implied_by(&y));

        // Set-valued guards.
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
    fn a_conjunction_drops_a_guard_another_implies() {
        // Sorted and deduplicated, with `true` as the unit.
        let a = cond([d("foo", 1, "Z"), d("foo", 1, "Y"), d("foo", 1, "Y")]);
        assert_eq!(a, cond([d("foo", 1, "Y"), d("foo", 1, "Z")]));
        assert_eq!(a.guards().len(), 2);
        assert!(Cond::always().is_always());
        assert_eq!(Cond::always().and(&a), a);

        let y = cond([ds("foo", 1, &["Y"])]);
        assert_eq!(cond([ds("foo", 1, &["Y", "Z"]), ds("foo", 1, &["Y"])]), y);
        assert_eq!(cond([ds("foo", 1, &["Y"]), ds("foo", 1, &["Y", "Z"])]), y);
        assert_eq!(y.show(cx("foo")).to_string(), "par_1@foo : Y");
        assert_eq!(y.with(ds("foo", 1, &["W", "Y"])), y);
        assert_eq!(cond([ds("foo", 1, &["W", "Y"])]).and(&y), y);
        assert_eq!(
            cond([ic("foo", 1, &["a", "b"]), ic("foo", 1, &["a"])]),
            cond([ic("foo", 1, &["a"])])
        );
    }

    // `p : {Y, Z} ∧ p : {Z, W}` says `pt(p)` holds an object of one pair and
    // an object of the other, which is weaker than `p : Z`: never intersect.
    #[test]
    fn a_conjunction_keeps_incomparable_guards_on_one_key() {
        let c = cond([ds("foo", 1, &["Y", "Z"]), ds("foo", 1, &["W", "Z"])]);
        assert_eq!(c.guards().len(), 2, "{}", c.show(cx("foo")));
        assert_ne!(c, cond([ds("foo", 1, &["Z"])]));
        assert!(c.implied_by(&cond([ds("foo", 1, &["Z"])])));
        // Singletons, as DNF builds them.
        assert_eq!(cond([d("foo", 1, "Y"), d("foo", 1, "Z")]).guards().len(), 2);
    }

    // DNF keeps the minimal conditions under guard implication: of `p : Y`
    // and `p : {Y, Z}` only the weaker survives, whatever the order.
    #[test]
    fn dnf_keeps_the_weakest_of_comparable_conditions() {
        let y = cond([ds("foo", 1, &["Y"])]);
        let yz = cond([ds("foo", 1, &["Y", "Z"])]);
        assert_eq!(dnf([y.clone(), yz.clone()]), Conds::single(yz.clone()));
        assert_eq!(dnf([yz.clone(), y.clone()]), Conds::single(yz.clone()));
        // A longer condition implied by a shorter one's guard.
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
        assert_eq!(mode(), CondMode::Dnf);
        let samples = [
            cond([d("foo", 1, "Y")]),
            cond([d("foo", 1, "Y"), d("foo", 2, "Z")]),
            cond([d("foo", 2, "Z")]),
            cond([d("foo", 1, "Z")]),
        ];
        assert_eq!(dnf(samples.clone()), Conds::from_conds(samples));
        assert!(dnf([]).is_empty());
    }

    // `(A ∧ p : Y) ∨ (A ∧ p : Z)` is `A ∧ p : {Y, Z}`.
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
            "{par_1@foo : {Y, Z} ∧ par_2@foo : Y}"
        );

        let ks = cart([cond([ic("foo", 1, &["a"])]), cond([ic("foo", 1, &["b"])])]);
        assert_eq!(ks, Conds::single(cond([ic("foo", 1, &["a", "b"])])));
        let ns = cart([cond([ia("foo", 1)]), cond([ia("foo", 1), a])]);
        assert_eq!(ns, Conds::single(cond([ia("foo", 1)])));
    }

    // `(A ∧ p : Y) ∨ B` keeps no guard on `p`: `B` says nothing about it.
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

    // The key includes the path and the kind: guards that differ in
    // either never merge.
    #[test]
    fn cartesian_merges_only_guards_of_one_kind_and_key() {
        assert_eq!(
            cart([cond([ds("foo", 1, &["Y"])]), cond([ds("foo", 2, &["Y"])])]),
            Conds::always()
        );
        assert_eq!(
            cart([cond([ic("foo", 1, &["a"])]), cond([ia("foo", 1)])]),
            Conds::always()
        );
    }

    // An alternative's guards are canonical before they merge: here
    // `p : {Y, Z} ∧ p : {W, Y, Z}` is already `p : {Y, Z}`.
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
        // Joining them all at once is joining them one at a time.
        let mut fold = Conds::default();
        for (n, a) in samples.iter().enumerate() {
            fold.join_mut(a.clone());
            let all = <Conds as crate::lat::LatTop>::join_all(samples[..=n].to_vec());
            assert_eq!(all, fold, "{}", all.show(cx));
        }
    }
}

/// Tests of printing in the order of names when ids are in another order.
#[cfg(test)]
mod order_tests {
    use super::*;

    use ctadl_index::facts::{CallTargetObjectKind, InsnId};

    /// Ids in the reverse of the names' order.
    struct Reversed;

    const FUNCTIONS: [&str; 4] = ["foo", "Z", "Y", "W"];

    impl Names for Reversed {
        fn function(&self, f: FunctionId) -> Cow<'_, str> {
            Cow::Borrowed(FUNCTIONS[f.id as usize])
        }

        fn object(&self, t: CallTargetObject) -> Cow<'_, str> {
            match t.kind() {
                CallTargetObjectKind::FunctionId(f) => self.function(*f),
                _ => Cow::Owned(t.to_string()),
            }
        }
    }

    fn cls(name: &str) -> CallTargetObject {
        CallTargetObjectKind::FunctionId(f(name)).into()
    }

    fn f(name: &str) -> FunctionId {
        FunctionId::new(FUNCTIONS.iter().position(|n| *n == name).unwrap() as u32)
    }

    fn cx() -> Cx<'static> {
        Cx::new(&Reversed, f("foo"))
    }

    fn ds(i: i16, classes: &[&str]) -> Guard {
        Guard::class_any(AccessPath::param(i), classes.iter().map(|c| cls(c)))
    }

    #[test]
    fn printing_sorts_outcomes_guards_and_conditions_by_name() {
        let g = ds(1, &["Y", "Z", "W"]);
        assert_eq!(g.show(cx()).to_string(), "par_1@foo : {W, Y, Z}");

        let c = Cond::from_guards([ds(1, &["Y", "Z"]), ds(1, &["W", "Z"])]);
        assert_eq!(
            c.show(cx()).to_string(),
            "par_1@foo : {W, Z} ∧ par_1@foo : {Y, Z}"
        );

        let y = Cond::from_guards([ds(1, &["Y"])]);
        let z = Cond::from_guards([ds(1, &["Z"])]);
        let cs = Conds::from_conds_in(CondMode::Dnf, [y, z]);
        assert_eq!(cs.show(cx()).to_string(), "{par_1@foo : Y | par_1@foo : Z}");
    }

    #[test]
    fn printing_orders_paths_as_names_do() {
        // A return slot after every parameter, and a call's argument by its statement.
        let on = |p: AccessPath| Guard::class_is(p, cls("Y"));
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
            "par_1@foo.g : Y ∧ par_1@foo[π] : Y ∧ par_2@foo : Y ∧ ret@foo : Y \
             ∧ ⟨s10⟩:arg0 : Y ∧ ⟨s2⟩:arg0 : Y"
        );
    }
}
