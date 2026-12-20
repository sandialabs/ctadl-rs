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
//! **Representation.** Everything is hash-consed in process-wide interners that never free
//! ([`interner_stats`]). A [`Guard`] is an 8-byte word: its key's id (kind and path) in the
//! high half, then a bit for "more than one outcome", a bit for "over a parameter", and its
//! own interned id. A [`Cond`] is a 4-byte handle to a word of key bits (a one-word Bloom
//! filter) followed by its guards' words, sorted, so the guards of one key are adjacent and
//! comparing two guards' keys reads no memory. A [`Conds`] is a 4-byte handle to its
//! members' handles, sorted by handle. Equality and hashing compare handles. Those orders
//! depend on the order in which threads interned values, so printing ([`Show`]) sorts by
//! name, and `Ord` on [`Guard`] and [`Cond`] compares content.
//!
//! The operations on handles are memoized in lock-free direct-mapped tables ([`Memo16`],
//! [`Memo`], [`ListMemo`]) keyed by the input handles, [`MEMO_BYTES`] in all.

use std::borrow::{Borrow, Cow};
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::num::NonZeroU32;
use std::ptr;
use std::sync::atomic::{self, AtomicU8, AtomicU32, AtomicU64};

use ascent::Lattice;
use ctadl_index::facts::{CallTargetObject, FlowVariable, FunctionId, Path, Root, Str};
use ctadl_index::index_engine::profile::CondsWork;
use ctadl_ir::cir::{Offset, PathSegment};
use smallvec::SmallVec;

use crate::access_path::{AccessPath, Base, BaseExt, Constraint, Cx, IdNames, Names, Show};

mod intern;

use intern::{Arena, Bump, Interner};

/// How [`Conds::from_conds`], and so every lattice join, normalizes the
/// alternatives under which a fact holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CondMode {
    /// Keep every minimal alternative: exact.
    Dnf,
    /// Merge the alternatives into at most one conjunction, the strongest
    /// every one of them implies: it keeps a key every alternative
    /// constrains, with unions of their outcomes there. An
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
pub trait Outcome: Copy + Eq + Hash + Send + Sync + 'static {
    /// The order of outcomes within a guard: a constant by its string, a class by its id, which
    /// is all a [`CallTargetObject`] has without a [`Names`] table.
    fn outcome_cmp(&self, other: &Self) -> Ordering;

    /// The outcome's name, as printed.
    fn name<'a>(&self, names: &'a dyn Names) -> Cow<'a, str>;

    /// The interned sets of two or more outcomes of this type.
    fn sets() -> &'static OutcomeSets<Self>;
}

/// The interned sets of two or more outcomes of one type, each a slice in [`OutcomeArena`].
type OutcomeSets<T> = Interner<&'static [T], OutcomeArena<T>, 4, 32>;

/// [`OutcomeSets`]' slices.
pub struct OutcomeArena<T>(Bump<T>);

impl<T: Send> Arena for OutcomeArena<T> {
    const EMPTY: Self = OutcomeArena(Bump::new());

    fn bytes(&self) -> usize {
        self.0.bytes()
    }
}

static CLASS_SETS: OutcomeSets<CallTargetObject> = Interner::new();
static CONST_SETS: OutcomeSets<Str> = Interner::new();

impl Outcome for CallTargetObject {
    fn outcome_cmp(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }

    fn name<'a>(&self, names: &'a dyn Names) -> Cow<'a, str> {
        names.object(*self)
    }

    fn sets() -> &'static OutcomeSets<Self> {
        &CLASS_SETS
    }
}

impl Outcome for Str {
    fn outcome_cmp(&self, other: &Self) -> Ordering {
        self.content_cmp(other)
    }

    fn name<'a>(&self, _: &'a dyn Names) -> Cow<'a, str> {
        Cow::Borrowed(self.as_str())
    }

    fn sets() -> &'static OutcomeSets<Self> {
        &CONST_SETS
    }
}

/// A sorted, non-empty set without duplicates. A single outcome is stored
/// inline; a set of more is interned, so equal sets are the same slice.
#[derive(Clone, Copy)]
pub struct Outcomes<T: 'static>(Repr<T>);

/// `Many` holds a slice of `T::sets()` and only [`Outcomes::from_sorted`] makes one: `Eq` and
/// `Hash` go by the slice's address, which is sound only while the interner makes every set
/// of two or more. Tests check each unequal pair by value too.
#[derive(Clone, Copy)]
enum Repr<T: 'static> {
    One(T),
    Many(&'static [T]),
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
            _ => {
                let sets = T::sets();
                let id = sets.intern(
                    hash_of(&v[..]),
                    |r| **r == v[..],
                    |_, arena| arena.0.alloc(v.iter().copied()),
                );
                Self(Repr::Many(sets.get(id)))
            }
        }
    }

    pub fn as_slice(&self) -> &[T] {
        match &self.0 {
            Repr::One(t) => std::slice::from_ref(t),
            Repr::Many(ts) => ts,
        }
    }

    /// `t ∈ self`.
    fn contains(&self, t: &T) -> bool {
        self.as_slice()
            .binary_search_by(|x| x.outcome_cmp(t))
            .is_ok()
    }

    /// `self ⊆ other`. A merge walk, or, when `other` is many times larger, a galloping
    /// search for each of `self` from where the last one was found: `O(a log(b / a))`.
    fn is_subset(&self, other: &Self) -> bool {
        let (a, b) = (self.as_slice(), other.as_slice());
        if a.len() > b.len() {
            return false;
        }
        if b.len() < 16 * a.len() {
            let mut it = b.iter();
            return a
                .iter()
                .all(|x| it.by_ref().find(|y| y.outcome_cmp(x) != Ordering::Less) == Some(x));
        }
        let mut lo = 0;
        a.iter().all(|x| {
            // Gallop to a window `b[lo + step / 2 .. lo + step]` that holds `x` if `b` does.
            let mut step = 1;
            while lo + step < b.len() && b[lo + step].outcome_cmp(x) == Ordering::Less {
                step *= 2;
            }
            let start = lo + step / 2;
            let end = (lo + step + 1).min(b.len());
            match b[start..end].binary_search_by(|y| y.outcome_cmp(x)) {
                Ok(i) => {
                    lo = start + i + 1;
                    true
                }
                Err(_) => false,
            }
        })
    }

    /// `self ∪ other`, neither a subset of the other.
    fn union_unordered(&self, other: &Self) -> Self {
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
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Repr::One(a), Repr::One(b)) => a == b,
            // Interned: equal sets are the same slice.
            (Repr::Many(a), Repr::Many(b)) => {
                let same = ptr::eq(*a, *b);
                #[cfg(test)]
                assert!(
                    same || a != b,
                    "an outcome set not made by its interner: {:p}",
                    *a
                );
                same
            }
            _ => false,
        }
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
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match &self.0 {
            Repr::One(t) => t.hash(state),
            // Interned: equal sets are the same slice, so its address stands for its elements,
            // which a set of hundreds would take as long to hash. Hashes are not printed or
            // kept across runs.
            Repr::Many(ts) => state.write_usize(ts.as_ptr() as usize),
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

// -- Guards ------------------------------------------------------------------------------------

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
                classes: classes.clone(),
            },
            Guard::IndexConst { values, .. } => Guard::IndexConst {
                index: path,
                values: values.clone(),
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

    /// The number of outcomes: 1 for an allocation guard.
    fn width(&self) -> usize {
        self.classes().len().max(self.consts().len()).max(1)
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
    /// have one key, and neither's outcomes are a subset of the other's.
    fn union(&self, other: &Guard) -> Guard {
        match (self, other) {
            (Guard::Class { recv, classes }, Guard::Class { classes: c2, .. }) => Guard::Class {
                recv: *recv,
                classes: classes.union_unordered(c2),
            },
            (Guard::IndexConst { index, values }, Guard::IndexConst { values: v2, .. }) => {
                Guard::IndexConst {
                    index: *index,
                    values: values.union_unordered(v2),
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

    /// A Bloom word of the outcomes: a subset's bits are within its superset's.
    fn outcome_sig(&self) -> u64 {
        let bit = |h: u64| 1u64 << (h >> 58);
        self.classes().iter().fold(0, |b, t| b | bit(hash_of(t)))
            | self.consts().iter().fold(0, |b, t| b | bit(hash_of(t)))
    }

    /// The guard's word ([`GUARDS`]), interning the guard if it is new.
    fn word(&self) -> u64 {
        let h = hash_of(self);
        let slot = &WORD_CACHE[(h >> (u64::BITS - WORD_CACHE_BITS)) as usize];
        let w = slot.load(atomic::Ordering::Acquire);
        if w != 0 && GUARDS.get((w & GID) as u32).guard == *self {
            return w;
        }
        let w = self.word_uncached(h);
        slot.store(w, atomic::Ordering::Release);
        w
    }

    /// [`word`](Self::word) through [`GUARDS`] alone; `h` is the guard's hash.
    fn word_uncached(&self, h: u64) -> u64 {
        if let Some(id) = GUARDS.find(h, |r| r.guard == *self) {
            return GUARDS.get(id).word;
        }
        let key = (guard_rank(self), *self.path());
        let k = KEYS.intern(hash_of(&key), |r| *r == key, |_, _| key) as u64;
        let wide = if self.width() > 1 { WIDE } else { 0 };
        let param = if self.path().base.is_param() {
            PARAM
        } else {
            0
        };
        let id = GUARDS.intern(
            h,
            |r| r.guard == *self,
            |id, _| GuardRec {
                guard: self.clone(),
                word: k << 32 | wide | param | id as u64,
                sig: self.outcome_sig(),
                width: self.width() as u32,
            },
        );
        GUARDS.get(id).word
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

/// A well-mixed 64-bit hash: the interners take the shard from its low bits and the table's
/// index and tag from its high half.
#[inline]
fn hash_of<T: Hash + ?Sized>(t: &T) -> u64 {
    let mut h = Mix(0);
    t.hash(&mut h);
    h.finish()
}

/// FxHash's step per word, and a 128-bit fold to finish, so every output bit depends on
/// every input bit.
struct Mix(u64);

impl Mix {
    #[inline]
    fn add(&mut self, x: u64) {
        self.0 = (self.0.rotate_left(5) ^ x).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

impl Hasher for Mix {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            self.add(u64::from_le_bytes(c.try_into().expect("8 bytes")));
        }
        let rest = chunks.remainder();
        if !rest.is_empty() {
            let mut b = [0u8; 8];
            b[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(b) ^ (rest.len() as u64) << 56);
        }
    }

    #[inline]
    fn write_u8(&mut self, x: u8) {
        self.add(x as u64);
    }

    #[inline]
    fn write_u16(&mut self, x: u16) {
        self.add(x as u64);
    }

    #[inline]
    fn write_u32(&mut self, x: u32) {
        self.add(x as u64);
    }

    #[inline]
    fn write_u64(&mut self, x: u64) {
        self.add(x);
    }

    #[inline]
    fn write_usize(&mut self, x: usize) {
        self.add(x as u64);
    }

    #[inline]
    fn finish(&self) -> u64 {
        let m = (self.0 as u128).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        (m as u64) ^ ((m >> 64) as u64)
    }
}

/// [`hash_of`] a [`Conds`]' members.
#[inline]
fn hash_words_u32(cs: &[Cond]) -> u64 {
    let mut h = Mix(cs.len() as u64);
    for c in cs {
        h.add(c.raw() as u64);
    }
    h.finish()
}

/// [`hash_of`] a slice of words.
#[inline]
fn hash_words(ws: &[u64]) -> u64 {
    let mut h = Mix(ws.len() as u64);
    for &w in ws {
        h.add(w);
    }
    h.finish()
}

/// A guard in [`GUARDS`] and its word.
///
/// A guard's word: its key's id in [`KEYS`] (kind and path) in the high half, [`WIDE`],
/// [`PARAM`], and its own id in the low 30 bits. Sorting words puts one key's guards
/// together, comparing keys reads no memory, and equal words are equal guards.
struct GuardRec {
    guard: Guard,
    word: u64,
    /// [`Guard::outcome_sig`].
    sig: u64,
    /// [`Guard::width`].
    width: u32,
}

static GUARDS: Interner<GuardRec, (), 64, 30> = Interner::new();
static KEYS: Interner<(u8, AccessPath), (), 16, 32> = Interner::new();

/// A direct-mapped cache of guards' words by the guards' hashes, in front of [`GUARDS`]: a hit
/// reads one slot and the guard's record to check it. A word is stored with `Release` after
/// its guard was interned, so a reader that loads it with `Acquire` may read the record.
static WORD_CACHE: [AtomicU64; 1 << WORD_CACHE_BITS] =
    [const { AtomicU64::new(0) }; 1 << WORD_CACHE_BITS];

/// 32 KiB.
const WORD_CACHE_BITS: u32 = 12;

/// The guard has more than one outcome, so a guard of its key with fewer may imply it.
const WIDE: u64 = 1 << 31;
/// The guard's path is over a parameter of the row's holder.
const PARAM: u64 = 1 << 30;
/// A word's guard id.
const GID: u64 = PARAM - 1;

/// The guard of a word.
#[inline]
fn gref(w: u64) -> &'static Guard {
    &GUARDS.get((w & GID) as u32).guard
}

/// `h` implies `g` (words of one key): only a wide guard is implied by another.
#[inline]
fn w_implied_by(g: u64, h: u64) -> bool {
    g == h
        || (g & WIDE != 0
            && strictly_within(GUARDS.get((g & GID) as u32), GUARDS.get((h & GID) as u32)))
}

/// `h`'s outcomes are a proper subset of `g`'s (distinct guards of one key). A subset is
/// smaller and its signature within, which rejects most pairs without reading the outcomes.
#[inline]
fn strictly_within(g: &GuardRec, h: &GuardRec) -> bool {
    h.width < g.width && h.sig & !g.sig == 0 && g.guard.outcomes_within(&h.guard)
}

/// Guards' words, on the stack while there are few.
type Words = SmallVec<[u64; 16]>;

/// The most guards of a [`Cond::and_apart`] merged on the stack.
const APART_MAX: usize = 16;

/// Collects words by pushing them, which is inlined. `collect` would call
/// `SmallVec::extend`, which for an iterator of only the standard library's types the
/// profiles that optimize only this crate link from an unoptimized dependency.
#[inline]
fn words_of(it: impl Iterator<Item = u64>) -> Words {
    let mut v = Words::new();
    for w in it {
        v.push(w);
    }
    v
}

/// The end of the run of guards in `gs[i..]` that share `gs[i]`'s key.
#[inline]
fn key_run_end(gs: &[u64], i: usize) -> usize {
    let k = gs[i] >> 32;
    let mut j = i + 1;
    while j < gs.len() && gs[j] >> 32 == k {
        j += 1;
    }
    j
}

/// Sorts `v` in place and returns `n` such that `v[..n]` is `v` without duplicates and without
/// a guard another one implies: a [`Cond`]'s guards.
fn canonical_len(v: &mut [u64]) -> usize {
    if v.len() < 2 {
        return v.len();
    }
    v.sort_unstable();
    let mut n = 1;
    for i in 1..v.len() {
        if v[i] != v[n - 1] {
            v[n] = v[i];
            n += 1;
        }
    }
    let v = &mut v[..n];
    // Only a wide guard is implied by a guard other than itself.
    if v.iter().all(|&w| w & WIDE == 0) {
        return n;
    }
    let mut out = 0;
    let mut i = 0;
    while i < v.len() {
        let end = key_run_end(v, i);
        if end - i == 1 {
            v[out] = v[i];
            out += 1;
        } else {
            // Decide the whole run before overwriting any of it. Its guards are distinct.
            let run: SmallVec<[&GuardRec; 16]> = v[i..end]
                .iter()
                .map(|&w| GUARDS.get((w & GID) as u32))
                .collect();
            for g in &run {
                if g.word & WIDE == 0 || !run.iter().any(|h| strictly_within(g, h)) {
                    v[out] = g.word;
                    out += 1;
                }
            }
        }
        i = end;
    }
    out
}

/// The strongest conjunction of guards that both `a` and `b` imply, canonical: on each key both
/// have guards on, the union of each guard of `a` there with each of `b`'s. Both are canonical.
///
/// A guard is implied by `a` and by `b` exactly when its outcomes include those of a guard of
/// each, so these unions and the guards they imply are all of them: the result is the least
/// upper bound of `a` and `b` among conjunctions, and folding it over alternatives does not
/// depend on their order or grouping.
fn guards_both_imply(a: &[u64], b: &[u64]) -> Words {
    let mut out = Words::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let (ka, kb) = (a[i] >> 32, b[j] >> 32);
        if ka < kb {
            i = key_run_end(a, i);
        } else if ka > kb {
            j = key_run_end(b, j);
        } else {
            let (end_a, end_b) = (key_run_end(a, i), key_run_end(b, j));
            run_unions(&a[i..end_a], &b[j..end_b], &mut out);
            (i, j) = (end_a, end_b);
        }
    }
    out.sort_unstable();
    out.dedup_by(|a, b| a == b);
    out
}

/// A union of two guards of one key, before it is kept or interned.
struct Union {
    /// The union is a guard already interned: one of the two.
    rec: Option<&'static GuardRec>,
    /// Otherwise the union itself.
    guard: Option<Guard>,
    sig: u64,
    width: u32,
}

impl Union {
    #[inline]
    fn guard(&self) -> &Guard {
        self.rec
            .map_or_else(|| self.guard.as_ref().expect("a guard"), |r| &r.guard)
    }

    /// `h`'s outcomes are a proper subset of `self`'s, as [`strictly_within`].
    #[inline]
    fn strictly_contains(&self, h: &Union) -> bool {
        h.width < self.width && h.sig & !self.sig == 0 && self.guard().outcomes_within(h.guard())
    }
}

/// Pushes onto `out` the words of the unions of each of `a` with each of `b` (runs of one
/// key's guards) less any another union implies. A union is built, and interned only if
/// it is kept: most of a large product are implied by others, and a signature and width test
/// rejects most pairs without reading outcomes.
fn run_unions(a: &[u64], b: &[u64], out: &mut Words) {
    let mut us: SmallVec<[Union; 16]> = SmallVec::new();
    for &g in a {
        let rg = GUARDS.get((g & GID) as u32);
        for &h in b {
            let rh = GUARDS.get((h & GID) as u32);
            let known = if g == h || strictly_within(rg, rh) {
                Some(rg)
            } else if strictly_within(rh, rg) {
                Some(rh)
            } else {
                None
            };
            us.push(match known {
                Some(r) => Union {
                    rec: Some(r),
                    guard: None,
                    sig: r.sig,
                    width: r.width,
                },
                None => {
                    let u = rg.guard.union(&rh.guard);
                    let width = u.width() as u32;
                    Union {
                        rec: None,
                        guard: Some(u),
                        sig: rg.sig | rh.sig,
                        width,
                    }
                }
            });
        }
    }
    if us.len() == 1 {
        let u = us.pop().expect("one union");
        out.push(
            u.rec
                .map_or_else(|| u.guard.expect("a guard").word(), |r| r.word),
        );
        return;
    }
    for x in &us {
        if x.width > 1 && us.iter().any(|y| x.strictly_contains(y)) {
            continue;
        }
        out.push(
            x.rec
                .map_or_else(|| x.guard.as_ref().expect("a guard").word(), |r| r.word),
        );
    }
}

/// The word of guard `g` with its root renamed onto `base`, memoized.
fn guard_rebase(g: u64, base: FlowVariable) -> u64 {
    let guard = gref(g);
    let path = guard.path();
    if path.base == base {
        return g;
    }
    let key = [tag(Tag::Rebase) | g & GID, base_bits(base)];
    if let Some(w) = WIDE_MEMO.get(key) {
        return w;
    }
    let r = guard.with_path(path.rebase(base)).word();
    WIDE_MEMO.put(key, r);
    r
}

/// A [`FlowVariable`]'s bits, for a memo key: its `Hash` writes exactly its one `u64`.
fn base_bits(v: FlowVariable) -> u64 {
    struct Bits(u64);
    impl std::hash::Hasher for Bits {
        fn write(&mut self, bytes: &[u8]) {
            for &b in bytes {
                self.0 = self.0.rotate_left(8) ^ b as u64;
            }
        }
        fn write_u64(&mut self, x: u64) {
            self.0 = x;
        }
        fn finish(&self) -> u64 {
            self.0
        }
    }
    let mut b = Bits(0);
    v.hash(&mut b);
    b.0
}

// -- Conditions --------------------------------------------------------------------------------

/// A [`Cond`] other than `true` in [`CONDS`]: a word of its keys' Bloom bits then its guards'
/// words, sorted; and the guards themselves, in the same order.
struct CondRec {
    words: &'static [u64],
    guards: &'static [Guard],
}

/// [`CONDS`]' slices.
struct CondArena {
    words: Bump<u64>,
    guards: Bump<Guard>,
}

impl Arena for CondArena {
    const EMPTY: Self = CondArena {
        words: Bump::new(),
        guards: Bump::new(),
    };

    fn bytes(&self) -> usize {
        self.words.bytes() + self.guards.bytes()
    }
}

static CONDS: Interner<CondRec, CondArena, 64, 32> = Interner::new();

/// A [`Conds`] of two or more members in [`CONDS_SETS`], its members sorted by handle. A flat
/// record holds the members and each member's [`Cond::filter`], so a scan of the members reads
/// one array. A large antichain is chunked: it holds the ids of flat records of runs of its
/// members, cut where the members' handles say ([`chunk_ends_at`]), so the chunks depend only
/// on the members, and an antichain that differs from another in a few members shares the rest
/// of its chunks.
struct CondsRec {
    /// Flat: the members' handles ([`members`](Self::members)). Chunked: its chunks' ids, in
    /// order ([`chunks`](Self::chunks)).
    items: &'static [u32],
    /// Flat: each member's filter, so never empty. Chunked: empty.
    filters: &'static [u64],
    /// The number of members.
    len: u32,
    /// The members with a guard with more than one outcome, as sorted [`wide_entry`]s.
    wides: &'static [u64],
    /// The union of the members' filters.
    bloom: u64,
}

/// The subset lookups ([`Conds::minimal_by_subsets`], [`Conds::covers_by_subsets`]) look up
/// conditions with set-valued guards by anchor, so they are used only while at most one
/// condition in this many has one.
const WIDE_SHARE: usize = 4;

/// A 32-bit mix of `x`, for an anchor.
#[inline]
fn anchor_mix(x: u64) -> u64 {
    x.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32
}

/// The anchor of a guard with one outcome (word `w`).
#[inline]
fn guard_anchor(w: u64) -> u64 {
    anchor_mix(w & GID)
}

/// The anchor of the key of the guard with word `w`.
#[inline]
fn key_anchor(w: u64) -> u64 {
    anchor_mix(w >> 32 | 1 << 40)
}

/// A condition `k` with a guard with more than one outcome, for [`wides_implied_by`]: its
/// anchor in the high half, its handle in the low. The anchor is its first guard with one
/// outcome's, which a condition that implies `k` has too, or else its first key's, on which
/// such a condition has a guard.
fn wide_entry(k: &Cond) -> u64 {
    let gs = k.gw();
    let a = match gs.iter().find(|&&w| w & WIDE == 0) {
        Some(&w) => guard_anchor(w),
        None => key_anchor(gs[0]),
    };
    a << 32 | k.raw() as u64
}

/// Some condition of `wides` (sorted [`wide_entry`]s) other than `c` is implied by `c`, whose
/// filter is `f`: one of those under the anchors of `c`'s guards and keys.
fn wides_implied_by(wides: &[u64], c: &Cond, f: u64) -> bool {
    if wides.is_empty() {
        return false;
    }
    let under = |a: u64| {
        let lo = wides.partition_point(|&e| e >> 32 < a);
        wides[lo..].iter().take_while(|&&e| e >> 32 == a).any(|&e| {
            let k = Cond::from_raw(e as u32);
            k != *c && k.filter() & !f == 0 && k.implied_by(c)
        })
    };
    let mut key = u64::MAX;
    c.gw().iter().any(|&w| {
        if w & WIDE == 0 && under(guard_anchor(w)) {
            return true;
        }
        w >> 32 != key && {
            key = w >> 32;
            under(key_anchor(w))
        }
    })
}

/// [`Conds::intern`] chunks antichains of more members than this.
const CHUNKED_FROM: usize = 128;

/// A chunk ends at a member whose handle hashes to 0 modulo this, so chunks average this many
/// members.
const CHUNK_AVG: u64 = 32;

/// A chunk ends at this many members at the most.
const CHUNK_MAX: usize = 128;

/// Whether the chunk of `run` (members from the chunk's start) ends at its last member.
#[inline]
fn chunk_ends_at(run: &[Cond]) -> bool {
    let last = run[run.len() - 1].raw() as u64;
    run.len() >= CHUNK_MAX || last.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32 & (CHUNK_AVG - 1) == 0
}

impl CondsRec {
    /// Flat: the members. Chunked: empty.
    #[inline]
    fn members(&self) -> &'static [Cond] {
        if self.filters.is_empty() {
            return &[];
        }
        // SAFETY: a flat record's items are its members' handles, and `Cond` is a
        // `repr(transparent)` `Option<NonZeroU32>` whose bits are its handle.
        unsafe { std::slice::from_raw_parts(self.items.as_ptr().cast::<Cond>(), self.items.len()) }
    }

    /// Chunked: its chunks' ids. Flat: empty.
    #[inline]
    fn chunks(&self) -> &'static [u32] {
        if self.filters.is_empty() {
            self.items
        } else {
            &[]
        }
    }

    /// The members, each with its filter, in order.
    #[inline]
    fn each(&'static self) -> WithFilters<'static> {
        WithFilters {
            cur: self.members(),
            filters: self.filters,
            chunks: self.chunks(),
        }
    }

    /// Whether the condition with handle `raw` is a member.
    fn contains(&'static self, raw: u32) -> bool {
        let find = |ms: &[Cond]| ms.binary_search_by_key(&raw, Cond::raw).is_ok();
        if self.chunks().is_empty() {
            return find(self.members());
        }
        // The first chunk whose last member is not below `raw`.
        let i = self
            .chunks()
            .partition_point(|&id| CONDS_SETS.get(id).members().last().map_or(0, Cond::raw) < raw);
        self.chunks()
            .get(i)
            .is_some_and(|&id| find(CONDS_SETS.get(id).members()))
    }

    /// Some member is implied by `c`, whose filter is `f`.
    #[inline]
    fn covers(&'static self, c: &Cond, f: u64) -> bool {
        if self.len as usize <= SUBSETS_FROM {
            return self.covers_by_scan(c, f);
        }
        if self.wides.len() * WIDE_SHARE <= self.len as usize
            && let Some(covered) = Conds::covers_by_subsets(self, c, f)
        {
            return covered;
        }
        self.covers_by_scan(c, f)
    }

    /// [`covers`](Self::covers) by trying each member.
    #[inline]
    fn covers_by_scan(&'static self, c: &Cond, f: u64) -> bool {
        let implied = |(k, kf): (&Cond, u64)| kf & !f == 0 && k.implied_by(c);
        if self.filters.is_empty() {
            self.each().any(implied)
        } else {
            self.members()
                .iter()
                .zip(self.filters.iter().copied())
                .any(implied)
        }
    }
}

/// The members of an antichain: the current run, then the chunks still to come.
struct Members<'a> {
    cur: &'a [Cond],
    chunks: &'static [u32],
}

impl<'a> Iterator for Members<'a> {
    type Item = &'a Cond;

    #[inline]
    fn next(&mut self) -> Option<&'a Cond> {
        loop {
            if let [c, rest @ ..] = self.cur {
                self.cur = rest;
                return Some(c);
            }
            let (&id, rest) = self.chunks.split_first()?;
            self.chunks = rest;
            self.cur = CONDS_SETS.get(id).members();
        }
    }
}

/// The members of an antichain with their [`Cond::filter`]s, read from the record where it
/// has them: the current run, then the chunks still to come.
struct WithFilters<'a> {
    cur: &'a [Cond],
    /// The current run's filters; empty for a run whose filters are not stored.
    filters: &'static [u64],
    chunks: &'static [u32],
}

impl<'a> Iterator for WithFilters<'a> {
    type Item = (&'a Cond, u64);

    #[inline]
    fn next(&mut self) -> Option<(&'a Cond, u64)> {
        loop {
            if let [c, rest @ ..] = self.cur {
                self.cur = rest;
                let f = match self.filters {
                    [f, fs @ ..] => {
                        self.filters = fs;
                        *f
                    }
                    [] => c.filter(),
                };
                return Some((c, f));
            }
            let (&id, rest) = self.chunks.split_first()?;
            self.chunks = rest;
            let r = CONDS_SETS.get(id);
            (self.cur, self.filters) = (r.members(), r.filters);
        }
    }
}

/// [`CONDS_SETS`]' slices.
struct CondsArena {
    items: Bump<u32>,
    filters: Bump<u64>,
}

impl Arena for CondsArena {
    const EMPTY: Self = CondsArena {
        items: Bump::new(),
        filters: Bump::new(),
    };

    fn bytes(&self) -> usize {
        self.items.bytes() + self.filters.bytes()
    }
}

/// The [`Conds`] of two or more members.
static CONDS_SETS: Interner<CondsRec, CondsArena, 64, 32> = Interner::new();

/// The entries and heap bytes of the conditions' interners, which never free. `Cond` counts
/// the guards', keys' and outcome sets' interners too.
pub fn interner_stats() -> [(&'static str, immortal::Stats); 2] {
    let (c, g, k) = (CONDS.stats(), GUARDS.stats(), KEYS.stats());
    let cond = immortal::Stats {
        entries: c.entries,
        bytes: c.bytes + g.bytes + k.bytes + CLASS_SETS.stats().bytes + CONST_SETS.stats().bytes,
    };
    [("Cond", cond), ("Conds", CONDS_SETS.stats())]
}

/// A guard's bits in [`Cond::filter`]: its key's Bloom bit in the low half and, for a guard
/// with one outcome, its own Bloom bit in the high half.
///
/// A condition `k` is implied by `c` only if each guard of `k` is implied by a guard of `c` of
/// its key, so `k`'s keys are among `c`'s; and a guard with one outcome is implied only by
/// itself, so `k`'s one-outcome guards are among `c`'s. Either way `k`'s bits are among `c`'s.
#[inline]
fn filter_bits(w: u64) -> u64 {
    let key = 1 << ((w >> 32).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 59);
    // Three bits of the high half, so a member on the same key as `c` but with another guard
    // passes the filter about one time in a thousand rather than one in 32.
    let guard = if w & WIDE == 0 {
        let h = (w & GID).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
        1 << (32 + (h >> 59)) | 1 << (32 + (h >> 54 & 31)) | 1 << (32 + (h >> 49 & 31))
    } else {
        0
    };
    key | guard
}

/// A conjunction of guards: sorted, without duplicates, and without a guard
/// another one implies. Empty is `true`.
///
/// A handle to the interned guards (`None` for `true`). `Ord` compares the guards by content.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
#[repr(transparent)]
pub struct Cond(Option<NonZeroU32>);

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
        let mut a: Vec<&Guard> = self.guards().iter().collect();
        let mut b: Vec<&Guard> = other.guards().iter().collect();
        a.sort();
        b.sort();
        a.cmp(&b)
    }
}

impl Cond {
    /// `true`.
    pub const fn always() -> Self {
        Self(None)
    }

    #[inline]
    fn raw(&self) -> u32 {
        self.0.map_or(0, NonZeroU32::get)
    }

    /// The condition whose [`raw`](Self::raw) bits are `raw`, from a handle this process made.
    #[inline]
    fn from_raw(raw: u32) -> Self {
        Self(NonZeroU32::new(raw))
    }

    #[inline]
    fn rec(&self) -> Option<&'static CondRec> {
        // Every handle but `true` is an id `CONDS` issued, and its holder happens after that.
        self.0.map(|id| CONDS.get(id.get()))
    }

    /// The Bloom word and the guards' words; empty for `true`.
    #[inline]
    fn words(&self) -> &'static [u64] {
        self.rec().map_or(&[], |r| r.words)
    }

    /// The Bloom word of its guards' [`filter_bits`], 0 for `true`: `self` is implied by `c`
    /// only if `self.filter() & !c.filter() == 0`.
    #[inline]
    fn filter(&self) -> u64 {
        self.words().first().copied().unwrap_or(0)
    }

    /// The guards' words.
    #[inline]
    fn gw(&self) -> &'static [u64] {
        match self.words() {
            [] => &[],
            ws => &ws[1..],
        }
    }

    /// The condition of `gs`, which are already canonical.
    fn intern(gs: &[u64]) -> Self {
        if gs.is_empty() {
            return Self::always();
        }
        let h = hash_words(gs);
        let id = CONDS.intern(
            h,
            |r| &r.words[1..] == gs,
            |_, arena| {
                let bloom = gs.iter().fold(0, |b, &w| b | filter_bits(w));
                CondRec {
                    words: arena
                        .words
                        .alloc((0..gs.len() + 1).map(|i| if i == 0 { bloom } else { gs[i - 1] })),
                    guards: arena.guards.alloc(gs.iter().map(|&w| gref(w).clone())),
                }
            },
        );
        Self(NonZeroU32::new(id))
    }

    /// The condition of `gs`, which are canonical and not empty, if it was interned.
    #[inline]
    fn find(gs: &[u64]) -> Option<Self> {
        CONDS
            .find(hash_words(gs), |r| &r.words[1..] == gs)
            .map(|id| Self(NonZeroU32::new(id)))
    }

    /// The condition of the guards' words `v`, in any order, which it reorders.
    fn from_slice(v: &mut [u64]) -> Self {
        let n = canonical_len(v);
        Self::intern(&v[..n])
    }

    pub fn from_guards(guards: impl IntoIterator<Item = Guard>) -> Self {
        // The words on the stack while there are few.
        let mut buf = [0u64; 16];
        let mut n = 0;
        let mut it = guards.into_iter();
        while let Some(g) = it.next() {
            if n == buf.len() {
                let mut v: Words = buf
                    .into_iter()
                    .chain([g.word()])
                    .chain(it.map(|g| g.word()))
                    .collect();
                return Self::from_slice(&mut v);
            }
            buf[n] = g.word();
            n += 1;
        }
        Self::from_slice(&mut buf[..n])
    }

    pub fn is_always(&self) -> bool {
        self.0.is_none()
    }

    pub fn guards(&self) -> &'static [Guard] {
        self.rec().map_or(&[], |r| r.guards)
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
        self.and_memo(other).0
    }

    /// `self ∧ other`, neither `true` nor equal, through the memo; also whether the memo held
    /// it, and whether a miss's store was lost.
    #[inline]
    fn and_memo(&self, other: &Cond) -> (Cond, bool, bool) {
        let (a, b) = (self.raw() as u64, other.raw() as u64);
        let key = if a < b { a | b << 32 } else { b | a << 32 };
        if let Some(w) = OP_MEMO.get(Tag::CondAnd, key) {
            return (Self::from_raw(w), true, false);
        }
        self.and_memo_miss(other, key)
    }

    #[inline(never)]
    fn and_memo_miss(&self, other: &Cond, key: u64) -> (Cond, bool, bool) {
        let mut v = words_of(self.gw().iter().chain(other.gw()).copied());
        let r = Self::from_slice(&mut v);
        let stored = OP_MEMO.put(Tag::CondAnd, key, r.raw());
        (r, false, !stored)
    }

    /// `self ∧ other` when no key of one is a key of the other, neither being `true`: their
    /// guards merged, with nothing to drop. Interned directly from both records, without the
    /// memo: a large product makes mostly new conditions, which would only evict entries.
    fn and_apart(&self, other: &Cond) -> Cond {
        let (Some(a), Some(b)) = (self.rec(), other.rec()) else {
            return self.and(other);
        };
        let (aw, bw) = (&a.words[1..], &b.words[1..]);
        let n = aw.len() + bw.len();
        if n > APART_MAX {
            return self.and(other);
        }
        // The two sorted runs of words merged, and the guards alongside.
        let mut ws = [0u64; APART_MAX];
        let mut gs = [None; APART_MAX];
        let (mut i, mut j) = (0, 0);
        for k in 0..n {
            let from_a = j == bw.len() || i < aw.len() && aw[i] < bw[j];
            (ws[k], gs[k]) = if from_a {
                i += 1;
                (aw[i - 1], Some(a.guards[i - 1]))
            } else {
                j += 1;
                (bw[j - 1], Some(b.guards[j - 1]))
            };
        }
        let ws = &ws[..n];
        let id = CONDS.intern(
            hash_words(ws),
            |r| &r.words[1..] == ws,
            |_, arena| CondRec {
                words: arena.words.alloc((0..n + 1).map(|k| {
                    if k == 0 {
                        a.words[0] | b.words[0]
                    } else {
                        ws[k - 1]
                    }
                })),
                guards: arena
                    .guards
                    .alloc(gs[..n].iter().map(|g| g.expect("merged"))),
            },
        );
        Self(NonZeroU32::new(id))
    }

    /// `self ∧ g`.
    pub fn with(&self, g: Guard) -> Cond {
        self.with_word(g.word())
    }

    fn with_word(&self, g: u64) -> Cond {
        let mut v = words_of(self.gw().iter().copied().chain([g]));
        Self::from_slice(&mut v)
    }

    /// `other` is at least as strong: every guard of `self` is implied by
    /// some guard of `other`.
    pub fn implied_by(&self, other: &Cond) -> bool {
        if self == other {
            return true;
        }
        let a = self.words();
        if a.is_empty() {
            return true;
        }
        let b = other.words();
        if b.is_empty() || a[0] & !b[0] != 0 || a.len() > b.len() && !self.has_wide() {
            return false;
        }
        // Both sorted, so each key's guards are adjacent: a merge walk.
        let (a, o) = (&a[1..], &b[1..]);
        let mut j = 0;
        a.iter().all(|&g| {
            let k = g >> 32;
            while j < o.len() && o[j] >> 32 < k {
                j += 1;
            }
            o[j..]
                .iter()
                .take_while(|&&h| h >> 32 == k)
                .any(|&h| w_implied_by(g, h))
        })
    }

    /// The strongest conjunction both `self` and `other` imply ([`guards_both_imply`]),
    /// memoized: the Cartesian merge of two alternatives.
    fn lub(&self, other: &Cond) -> Cond {
        let (Some(a), Some(b)) = (self.0, other.0) else {
            return Cond::always();
        };
        if a == b {
            return self.clone();
        }
        // One implying the other is decided faster than a memo lookup, and takes no entry.
        if self.implied_by(other) {
            return self.clone();
        }
        if other.implied_by(self) {
            return other.clone();
        }
        let (x, y) = if a < b { (a, b) } else { (b, a) };
        // The key is unordered: the lub is commutative.
        let key = x.get() as u64 | (y.get() as u64) << 32;
        if let Some(raw) = OP_MEMO.get(Tag::Lub, key) {
            return Cond::from_raw(raw);
        }
        let r = Cond::intern(&guards_both_imply(self.gw(), other.gw()));
        OP_MEMO.put(Tag::Lub, key, r.raw());
        r
    }

    /// Some guard has more than one outcome.
    #[inline]
    fn has_wide(&self) -> bool {
        self.gw().iter().any(|&w| w & WIDE != 0)
    }

    /// The first guard not yet stated over `q`'s parameters — one that must
    /// be discharged or renamed against `q`'s own points-to sets before the
    /// fact can be used. `holder` is the procedure whose row holds `self`.
    ///
    /// First in the order of guards by content ([`guard_content_cmp`]), not in stored order:
    /// the stored order compares ids, which depend on the order in which the process interned
    /// them, and the guard chosen here decides which staged facts are derived.
    pub fn first_open(&self, holder: FunctionId, q: FunctionId) -> Option<Guard> {
        let r = self.rec()?;
        let gs = r.guards;
        let same = holder == q;
        // A guard is closed exactly when it is over a parameter and `holder` is `q`; with at
        // most one open guard there is nothing to order.
        let mut open = r.words[1..]
            .iter()
            .enumerate()
            .filter(|&(_, &w)| !(same && w & PARAM != 0));
        match (open.next(), open.next()) {
            (None, _) => return None,
            (Some((i, _)), None) => return Some(gs[i]),
            _ => {}
        }
        let key = (same as u64) << 32 | self.raw() as u64;
        if let Some(i) = OP_MEMO.get(Tag::FirstOpen, key) {
            return i.checked_sub(1).map(|i| gs[i as usize].clone());
        }
        let i = gs
            .iter()
            .enumerate()
            .filter(|(_, g)| !g.is_closed_in(holder, q))
            .min_by(|(_, a), (_, b)| guard_content_cmp(a, b))
            .map(|(i, _)| i);
        OP_MEMO.put(Tag::FirstOpen, key, i.map_or(0, |i| i as u32 + 1));
        i.map(|i| gs[i].clone())
    }

    /// Every guard is over one of `q`'s parameters.
    pub fn is_closed_in(&self, holder: FunctionId, q: FunctionId) -> bool {
        let gs = self.gw();
        gs.is_empty() || holder == q && gs.iter().all(|&w| w & PARAM != 0)
    }

    /// Replace `g` by `by` (or drop it, when it has been discharged), and
    /// conjoin `extra` — the condition under which the discharging value was
    /// derived.
    pub fn discharge(&self, g: &Guard, by: &Option<Guard>, extra: &Cond) -> Cond {
        // Usually one of `self`'s own guards, whose word is at hand.
        let g = match self.guards().iter().position(|h| h == g) {
            Some(i) => self.gw()[i],
            None => g.word(),
        };
        let by = by.as_ref().map(Guard::word);
        let key = [
            tag(Tag::Discharge) | (g & GID) << 30 | by.map_or(0, |b| b & GID),
            (self.raw() as u64) << 32 | extra.raw() as u64,
        ];
        if let Some(w) = WIDE_MEMO.get(key) {
            return Self::from_raw(w as u32);
        }
        let mut v: Words = self
            .gw()
            .iter()
            .copied()
            .filter(|&h| h != g)
            .chain(by)
            .chain(extra.gw().iter().copied())
            .collect();
        let r = Self::from_slice(&mut v);
        WIDE_MEMO.put(key, r.raw() as u64);
        r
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
        // `f` is a function: each distinct root is mapped once.
        let mut seen: SmallVec<[(FlowVariable, FlowVariable); 4]> = SmallVec::new();
        let mut out = Words::new();
        let mut changed = false;
        for (&w, g) in self.gw().iter().zip(self.guards()) {
            let base = g.path().base;
            let image = match seen.iter().find(|(r, _)| *r == base) {
                Some(&(_, image)) => image,
                None => {
                    let image = f(base.as_root()?)?;
                    seen.push((base, image));
                    image
                }
            };
            let r = guard_rebase(w, image);
            changed |= r != w;
            out.push(r);
        }
        if !changed {
            return Some(self.clone());
        }
        Some(Self::from_slice(&mut out))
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

// -- Memos -------------------------------------------------------------------------------------

/// The operation a memo key is for. Each tag's keys go to one table: [`OP_MEMO`] or
/// [`WIDE_MEMO`].
#[derive(Clone, Copy)]
enum Tag {
    AndDnf = 1,
    AndCartesian,
    CondAnd,
    Discharge,
    Rebase,
    AndGuardDnf,
    AndGuardCartesian,
    JoinDnf,
    JoinCartesian,
    FirstOpen,
    Covers,
    PartialCmp,
    Lub,
}

#[inline]
fn tag(t: Tag) -> u64 {
    (t as u64) << 60
}

/// A bijection of `u64`: each step (xor with a right shift of itself, multiply by an odd
/// constant) is invertible. It spreads every bit of a key over the top bits a slot is chosen
/// by, and since it loses nothing, a slot need not store the bits its index implies.
#[inline]
fn mix(mut x: u64) -> u64 {
    x ^= x >> 32;
    x = x.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 29;
    x = x.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    x ^= x >> 32;
    x
}

/// A direct-mapped memo from a tagged 64-bit key to a 32-bit value in `N` 16-byte slots, shared
/// by every thread without a lock. A key is [`mix`]ed with its tag into `m`; the top half of `m`
/// scaled to `0..N` chooses the slot, and the slot stores the tag and the low 60 bits of `m`.
/// Those determine `m`: the slot confines the top half to a range narrower than `2^28` (as
/// `N >= 16`), and the low 60 bits give its low 28. Each slot is a seqlock as in [`Memo`]. A
/// stored word has its tag's bits, never 0, so an unwritten slot never matches.
struct Memo16<const N: usize>([Slot16; N]);

struct Slot16 {
    seq: AtomicU32,
    value: AtomicU32,
    key: AtomicU64,
}

impl<const N: usize> Memo16<N> {
    const fn new() -> Self {
        const { assert!(N >= 16 && N <= u32::MAX as usize) };
        // All zeros, so the table costs nothing until a slot is written, and a lookup has no
        // initialization to check.
        Self(
            [const {
                Slot16 {
                    seq: AtomicU32::new(0),
                    value: AtomicU32::new(0),
                    key: AtomicU64::new(0),
                }
            }; N],
        )
    }

    /// The slot for `(t, key)` and the word it stores for them.
    #[inline]
    fn slot(&self, t: Tag, key: u64) -> (&Slot16, u64) {
        // A different multiple of the tag for each tag, so one tag's keys do not collide with
        // another's in the same pattern.
        let m = mix(key ^ (t as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93));
        let stored = tag(t) | m & ((1 << 60) - 1);
        (&self.0[(((m >> 32) * N as u64) >> 32) as usize], stored)
    }

    #[inline]
    fn get(&self, t: Tag, key: u64) -> Option<u32> {
        let (slot, stored) = self.slot(t, key);
        let s1 = slot.seq.load(atomic::Ordering::Acquire);
        if s1 & 1 == 1 {
            return None;
        }
        let (k, v) = (
            slot.key.load(atomic::Ordering::Relaxed),
            slot.value.load(atomic::Ordering::Relaxed),
        );
        atomic::fence(atomic::Ordering::Acquire);
        (slot.seq.load(atomic::Ordering::Relaxed) == s1 && k == stored).then_some(v)
    }

    /// Stores `value` under `(t, key)`; false if another writer held the slot.
    fn put(&self, t: Tag, key: u64, value: u32) -> bool {
        let (slot, stored) = self.slot(t, key);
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
        // As in `Memo::put`.
        atomic::fence(atomic::Ordering::Release);
        slot.key.store(stored, atomic::Ordering::Relaxed);
        slot.value.store(value, atomic::Ordering::Relaxed);
        slot.seq.store(s.wrapping_add(2), atomic::Ordering::Release);
        true
    }

    const BYTES: usize = size_of::<Slot16>() * N;
}

/// The bytes of every memo table, allocated on first use: no more than the baseline's two
/// 4 MiB `and` memos.
const MEMO_BYTES: usize = Memo16::<OP_SLOTS>::BYTES
    + (size_of::<MemoSlot>() << MEMO_BITS)
    + (size_of::<ListSlot>() << LIST_BITS)
    + size_of_val(&WORD_CACHE);
const _: () = assert!(MEMO_BYTES <= 8 << 20);

const OP_SLOTS: usize = 3 << 17;

/// Every operation whose key fits 64 bits: [`Cond::and`], [`Conds::and`], the lub, the joins and
/// comparisons. One table, so its slots go to whichever operations a run makes most.
static OP_MEMO: Memo16<OP_SLOTS> = Memo16::new();

/// A direct-mapped memo from a 128-bit key to a 64-bit value, shared by every thread without
/// a lock. Each slot is a seqlock: a writer takes the slot by moving its sequence to odd, fills
/// it, and releases it even; a reader accepts a slot only if the sequence was even before and
/// unchanged after. So a torn entry is never returned, and a writer that loses the race simply
/// does not store. No key is 0 (each has a [`Tag`]), so an unwritten slot never matches.
/// A sequence is 32 bits, so a reader stalled between its two loads for 2^31 writes to its
/// slot could take a torn entry; at tens of nanoseconds a write, that is a stall of a minute.
struct Memo([MemoSlot; 1 << MEMO_BITS]);

struct MemoSlot {
    seq: AtomicU32,
    k0: AtomicU64,
    k1: AtomicU64,
    value: AtomicU64,
}

const MEMO_BITS: u32 = 14;

impl Memo {
    const fn new() -> Self {
        Self(
            [const {
                MemoSlot {
                    seq: AtomicU32::new(0),
                    k0: AtomicU64::new(0),
                    k1: AtomicU64::new(0),
                    value: AtomicU64::new(0),
                }
            }; 1 << MEMO_BITS],
        )
    }

    #[inline]
    fn slot(&self, [k0, k1]: [u64; 2]) -> &MemoSlot {
        let h = (k0 ^ k1.wrapping_mul(0xC2B2_AE3D_27D4_EB4F)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        &self.0[(h >> (u64::BITS - MEMO_BITS)) as usize]
    }

    #[inline]
    fn get(&self, key: [u64; 2]) -> Option<u64> {
        let slot = self.slot(key);
        let s1 = slot.seq.load(atomic::Ordering::Acquire);
        if s1 & 1 == 1 {
            return None;
        }
        let (k0, k1, v) = (
            slot.k0.load(atomic::Ordering::Relaxed),
            slot.k1.load(atomic::Ordering::Relaxed),
            slot.value.load(atomic::Ordering::Relaxed),
        );
        atomic::fence(atomic::Ordering::Acquire);
        (slot.seq.load(atomic::Ordering::Relaxed) == s1 && [k0, k1] == key).then_some(v)
    }

    /// Stores `value` under `key`; false if another writer held the slot.
    fn put(&self, key: [u64; 2], value: u64) -> bool {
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
        // Pairs with the reader's acquire fence: a reader that sees any store below also
        // sees the odd sequence, so its second load of `seq` rejects the slot.
        atomic::fence(atomic::Ordering::Release);
        slot.k0.store(key[0], atomic::Ordering::Relaxed);
        slot.k1.store(key[1], atomic::Ordering::Relaxed);
        slot.value.store(value, atomic::Ordering::Relaxed);
        slot.seq.store(s.wrapping_add(2), atomic::Ordering::Release);
        true
    }
}

/// [`Cond::discharge`] and [`guard_rebase`], whose keys are wider than 64 bits.
static WIDE_MEMO: Memo = Memo::new();

/// The longest list [`ListMemo`] keeps.
const LIST_MAX: usize = 8;

/// A direct-mapped memo from a tagged list of up to [`LIST_MAX`] 32-bit handles to a 32-bit
/// handle, a seqlock per slot like [`Memo`]'s.
struct ListMemo([ListSlot; 1 << LIST_BITS]);

struct ListSlot {
    seq: AtomicU32,
    /// The tag and the length, `tag << 8 | len`; never 0 when written.
    head: AtomicU32,
    keys: [AtomicU32; LIST_MAX],
    value: AtomicU32,
}

const LIST_BITS: u32 = 15;

/// What a [`LIST_MEMO`] key is for.
#[derive(Clone, Copy)]
enum ListTag {
    FromCondsDnf = 1,
    FromCondsCartesian,
    JoinAllDnf,
}

impl ListMemo {
    const fn new() -> Self {
        Self(
            [const {
                ListSlot {
                    seq: AtomicU32::new(0),
                    head: AtomicU32::new(0),
                    keys: [const { AtomicU32::new(0) }; LIST_MAX],
                    value: AtomicU32::new(0),
                }
            }; 1 << LIST_BITS],
        )
    }

    #[inline]
    fn slot(&self, head: u32, keys: &[u32]) -> &ListSlot {
        let mut h = head as u64;
        for &k in keys {
            h = (h ^ k as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
        h = (h ^ (h >> 29)).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
        &self.0[(h >> (u64::BITS - LIST_BITS)) as usize]
    }

    #[inline]
    fn get(&self, t: ListTag, keys: &[u32]) -> Option<u32> {
        debug_assert!(keys.len() <= LIST_MAX);
        let head = (t as u32) << 8 | keys.len() as u32;
        let slot = self.slot(head, keys);
        let s1 = slot.seq.load(atomic::Ordering::Acquire);
        if s1 & 1 == 1 || slot.head.load(atomic::Ordering::Relaxed) != head {
            return None;
        }
        let same = keys
            .iter()
            .zip(&slot.keys)
            .all(|(&k, s)| s.load(atomic::Ordering::Relaxed) == k);
        let v = slot.value.load(atomic::Ordering::Relaxed);
        atomic::fence(atomic::Ordering::Acquire);
        (same && slot.seq.load(atomic::Ordering::Relaxed) == s1).then_some(v)
    }

    fn put(&self, t: ListTag, keys: &[u32], value: u32) -> bool {
        let head = (t as u32) << 8 | keys.len() as u32;
        let slot = self.slot(head, keys);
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
        // As in `Memo::put`.
        atomic::fence(atomic::Ordering::Release);
        slot.head.store(head, atomic::Ordering::Relaxed);
        for (s, &k) in slot.keys.iter().zip(keys) {
            s.store(k, atomic::Ordering::Relaxed);
        }
        slot.value.store(value, atomic::Ordering::Relaxed);
        slot.seq.store(s.wrapping_add(2), atomic::Ordering::Release);
        true
    }
}

static LIST_MEMO: ListMemo = ListMemo::new();

// -- Counters ----------------------------------------------------------------------------------

/// What [`work`] counts. `and` calls are the sum of the trivial ones, the memo's hits and its
/// misses, so each call bumps one counter.
#[derive(Clone, Copy)]
enum Count {
    AndTrivial,
    AndMemoHits,
    AndMemoMisses,
    AndMemoLostStores,
    Joins,
    CartesianMerges,
}

const COUNTS: usize = Count::CartesianMerges as usize + 1;

/// Counts on a cache line of their own. A thread bumps the stripe its stack lies in, so the
/// threads of a parallel fixpoint seldom share one, and no thread-local is read.
#[repr(align(128))]
struct Stripe([AtomicU64; COUNTS]);

const STRIPES: usize = 64;

static STRIPE: [Stripe; STRIPES] =
    [const { Stripe([const { AtomicU64::new(0) }; COUNTS]) }; STRIPES];

#[inline]
fn count(c: Count, n: u64) {
    let here = 0u8;
    // Threads' stacks are disjoint regions of at least 512 KiB.
    let stripe = (ptr::from_ref(&here) as usize >> 19) % STRIPES;
    STRIPE[stripe].0[c as usize].fetch_add(n, atomic::Ordering::Relaxed);
}

/// The [`Conds`] work counted so far in this process, never reset.
pub fn work() -> CondsWork {
    let sum = |c: Count| -> u64 {
        STRIPE
            .iter()
            .map(|s| s.0[c as usize].load(atomic::Ordering::Relaxed))
            .sum()
    };
    let (hits, misses) = (sum(Count::AndMemoHits), sum(Count::AndMemoMisses));
    CondsWork {
        and_calls: sum(Count::AndTrivial) + hits + misses,
        and_memo_hits: hits,
        and_memo_misses: misses,
        and_memo_lost_stores: sum(Count::AndMemoLostStores),
        joins: sum(Count::Joins),
        cartesian_merges: sum(Count::CartesianMerges),
    }
}

// -- Antichains --------------------------------------------------------------------------------

/// The minimal conditions under which a fact holds: an antichain of
/// [`Cond`]s under implication. The empty antichain is "never"
/// (bottom); `{true}` is "always" (top). In [`CondMode::Cartesian`] it holds
/// at most one condition.
///
/// A handle: `NEVER` and `ALWAYS` are reserved; an antichain of one condition other than `true`
/// is that condition's bits, so it takes no interning; any other is a [`CONDS_SETS`] id with
/// [`MANY`] set. Both kinds of ids are at least 64 (ids are `(local + 1) << 6 | shard` over 64
/// shards) and below [`MANY`]. The members are sorted by
/// handle.
#[derive(Clone, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Conds(NonZeroU32);

/// Skips the tests' checks that chunked antichains are built as from scratch: the scale tests
/// time the operations without them.
#[cfg(test)]
static UNCHECKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The tag of a [`Conds`] handle of two or more members.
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

/// Handles of conditions, on the stack while there are few.
type Handles = SmallVec<[u32; 16]>;

/// Sorts handles. Through a closure of this crate's, so the sort is compiled here: the
/// profiles that optimize only this crate otherwise link `sort_unstable::<u32>` from an
/// unoptimized dependency that instantiated it, 18x slower.
#[inline]
#[allow(clippy::unnecessary_sort_by)] // through a closure of ours, see above
fn sort_handles(v: &mut [u32]) {
    v.sort_unstable_by(|a, b| a.cmp(b));
}

/// The key half of a [`Cond::filter`].
const KEY_BITS: u64 = 0xFFFF_FFFF;

/// [`Conds::products`] pairs every member, without looking for covered ones, up to this many
/// pairs.
const PRODUCTS_PLAIN_MAX: usize = 4;

/// [`Conds::minimal`] and [`CondsRec::covers`] look up subsets for more conditions than this.
const SUBSETS_FROM: usize = 24;

/// The most guards of a condition whose subsets are enumerated.
const SUBSET_GUARDS_MAX: usize = 8;

impl Conds {
    const fn reserved(raw: u32) -> Self {
        Self(NonZeroU32::new(raw).unwrap())
    }

    /// The antichain whose handle bits are `raw`, from a handle this process made.
    #[inline]
    fn from_raw(raw: u32) -> Self {
        Self(NonZeroU32::new(raw).expect("a handle"))
    }

    /// Holds unconditionally.
    pub const fn always() -> Self {
        Self::reserved(ALWAYS)
    }

    pub fn single(c: Cond) -> Self {
        Self::of_one(&c)
    }

    /// The one member other than `true`, when that is all there is.
    #[inline]
    fn single_cond(&self) -> Option<Cond> {
        match self.0.get() {
            NEVER | ALWAYS => None,
            raw if raw & MANY != 0 => None,
            raw => Some(Cond::from_raw(raw)),
        }
    }

    /// `{c}`, which takes no interning: a one-member antichain other than `{true}` is its
    /// member's bits.
    #[inline]
    fn of_one(c: &Cond) -> Self {
        match c.0 {
            None => Self::always(),
            Some(id) => {
                assert!(id.get() < MANY, "too many conditions");
                Self(id)
            }
        }
    }

    /// The antichain whose members are `min`, which are already minimal and sorted by handle.
    fn intern(min: &[Cond]) -> Self {
        match min {
            [] => Self::default(),
            [c] => Self::of_one(c),
            _ => {
                let id = if min.len() <= CHUNKED_FROM {
                    Self::intern_flat(min)
                } else {
                    let mut chunks: SmallVec<[u32; 64]> = SmallVec::new();
                    let mut start = 0;
                    for end in 1..=min.len() {
                        if end == min.len() || chunk_ends_at(&min[start..end]) {
                            chunks.push(Self::intern_flat(&min[start..end]));
                            start = end;
                        }
                    }
                    return Self::intern_chunks(&chunks, min.len(), None);
                };
                assert!(id < MANY, "too many antichains");
                Self(NonZeroU32::new(id | MANY).expect("ids are never 0"))
            }
        }
    }

    /// The chunked antichain of `len` members, more than [`CHUNKED_FROM`], whose chunks are
    /// the flat records `chunks`, cut as [`chunk_ends_at`] says. `wides`, if given, are its
    /// [`CondsRec::wides`], shared with an antichain that has the same ones.
    fn intern_chunks(chunks: &[u32], len: usize, wides: Option<&'static [u64]>) -> Self {
        // SAFETY: `u32` and `Cond` are both 4 bytes; only the hash reads them.
        let as_conds =
            unsafe { std::slice::from_raw_parts(chunks.as_ptr().cast::<Cond>(), chunks.len()) };
        let id = CONDS_SETS.intern(
            hash_words_u32(as_conds) ^ 0x5bd1_e995,
            |r| r.chunks() == chunks,
            |_, arena| CondsRec {
                items: arena.items.alloc(chunks.iter().copied()),
                filters: &[],
                len: len as u32,
                wides: wides.unwrap_or_else(|| {
                    let mut ws: SmallVec<[u64; 16]> = chunks
                        .iter()
                        .flat_map(|&id| CONDS_SETS.get(id).wides)
                        .copied()
                        .collect();
                    ws.sort_unstable();
                    arena.filters.alloc(ws.into_iter())
                }),
                bloom: chunks.iter().fold(0, |b, &id| b | CONDS_SETS.get(id).bloom),
            },
        );
        assert!(id < MANY, "too many antichains");
        Self(NonZeroU32::new(id | MANY).expect("ids are never 0"))
    }

    /// The id of the flat record of `min`, sorted by handle and not empty.
    fn intern_flat(min: &[Cond]) -> u32 {
        CONDS_SETS.intern(
            hash_words_u32(min),
            |r| r.members() == min,
            |_, arena| CondsRec {
                items: arena.items.alloc(min.iter().map(Cond::raw)),
                filters: arena.filters.alloc(min.iter().map(Cond::filter)),
                len: min.len() as u32,
                wides: {
                    let mut ws: SmallVec<[u64; 16]> = min
                        .iter()
                        .filter(|c| c.has_wide())
                        .map(wide_entry)
                        .collect();
                    ws.sort_unstable();
                    arena.filters.alloc(ws.into_iter())
                },
                bloom: min.iter().fold(0, |b, c| b | c.filter()),
            },
        )
    }

    fn intern_handles(min: &[u32]) -> Self {
        const _: () = assert!(size_of::<Cond>() == 4);
        // SAFETY: `Cond` is a `repr(transparent)` `Option<NonZeroU32>`, which is a `u32` with
        // `None` as 0, and each of `min` is a `Cond`'s `raw`.
        let conds = unsafe { std::slice::from_raw_parts(min.as_ptr().cast::<Cond>(), min.len()) };
        Self::intern(conds)
    }

    /// The members, in order, read without a lock.
    #[inline]
    fn members(&self) -> Members<'_> {
        match self.rec() {
            Some(r) => Members {
                cur: r.members(),
                chunks: r.chunks(),
            },
            None => Members {
                cur: self.head(),
                chunks: &[],
            },
        }
    }

    /// The members of an antichain that is not chunked; empty for a chunked one.
    #[inline]
    fn head(&self) -> &[Cond] {
        match self.0.get() {
            NEVER => &[],
            ALWAYS => &ALWAYS_MEMBERS,
            // A handle with `MANY` is an id `CONDS_SETS` issued, and its holder happens after
            // that.
            raw if raw & MANY != 0 => CONDS_SETS.get(raw & !MANY).members(),
            // SAFETY: any other handle is a `Cond`'s bits (`of_one`), and `Cond` is a
            // `repr(transparent)` `Option<NonZeroU32>` whose `Some` has the same bits.
            _ => std::slice::from_ref(unsafe { &*(self as *const Conds).cast::<Cond>() }),
        }
    }

    /// The record of an antichain of two or more members.
    #[inline]
    fn rec(&self) -> Option<&'static CondsRec> {
        let raw = self.0.get();
        (raw & MANY != 0).then(|| CONDS_SETS.get(raw & !MANY))
    }

    /// The members, each with its [`Cond::filter`].
    #[inline]
    fn with_filters(&self) -> WithFilters<'_> {
        match self.rec() {
            Some(r) => r.each(),
            None => WithFilters {
                cur: self.head(),
                filters: &[],
                chunks: &[],
            },
        }
    }

    /// Some member is implied by `c`, whose filter is `f`.
    #[inline]
    fn covers_f(&self, c: &Cond, f: u64) -> bool {
        match self.0.get() {
            NEVER => false,
            // `true` is implied by every condition.
            ALWAYS => true,
            raw if raw & MANY != 0 => CONDS_SETS.get(raw & !MANY).covers(c, f),
            _ => self.head()[0].implied_by(c),
        }
    }

    /// The union of the members' [`Cond::filter`]s.
    #[inline]
    fn bloom(&self) -> u64 {
        match self.rec() {
            Some(r) => r.bloom,
            None => self.head().first().map_or(0, Cond::filter),
        }
    }

    /// Every member of `self` is implied by some member of `other`.
    ///
    /// Both are sorted by handle, so a walk of `other` alongside finds the members both have
    /// without a lookup.
    fn all_covered_by(&self, other: &Conds) -> bool {
        if let (Some(a), Some(b)) = (self.rec(), other.rec())
            && !a.filters.is_empty()
            && !b.filters.is_empty()
        {
            // Both flat: the same walk over two slices.
            let theirs = b.members();
            let mut j = 0;
            return a.members().iter().zip(a.filters).all(|(c, &f)| {
                while j < theirs.len() && theirs[j].raw() < c.raw() {
                    j += 1;
                }
                theirs.get(j) == Some(c) || b.covers(c, f)
            });
        }
        let mut theirs = other.members().map(Cond::raw).peekable();
        self.with_filters().all(|(c, f)| {
            while theirs.next_if(|&k| k < c.raw()).is_some() {}
            theirs.peek() == Some(&c.raw()) || other.covers_f(c, f)
        })
    }

    /// [`covers_f`](Self::covers_f) by looking up subsets. A member without a guard with more
    /// than one outcome is implied by `c` exactly when its guards are among `c`'s (a guard with
    /// one outcome is implied only by itself), so it is one of the subsets of `c`'s guards,
    /// each looked up and then searched for among the members, which are sorted by handle and
    /// do not hold `true`; the members with such a guard are found by anchor
    /// ([`wides_implied_by`]). `None` if `c` has too many guards.
    fn covers_by_subsets(rec: &'static CondsRec, c: &Cond, f: u64) -> Option<bool> {
        let gs = c.gw();
        let n = gs.len();
        if n > SUBSET_GUARDS_MAX {
            return None;
        }
        let mut sub = Words::new();
        Some(
            (1..1u32 << n).any(|mask| {
                sub.clear();
                sub.extend((0..n).filter(|i| mask >> i & 1 == 1).map(|i| gs[i]));
                Cond::find(&sub).is_some_and(|k| rec.contains(k.raw()))
            }) || wides_implied_by(rec.wides, c, f),
        )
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
        if m == CondMode::Cartesian {
            return Self::cartesian_fold(conds.into_iter());
        }
        // Pushed one by one: `collect` goes through `SmallVec::extend`, which does not inline.
        let mut v = Handles::new();
        for c in conds {
            v.push(c.raw());
        }
        Self::from_handles(m, &mut v)
    }

    /// The Cartesian merge of `conds`, folded in the order given: the lub is commutative and
    /// associative, and `lub(a, a) = a`, so nothing needs sorting or deduplicating, and each
    /// pair is memoized.
    fn cartesian_fold(mut conds: impl Iterator<Item = Cond>) -> Self {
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
                cur = cur.lub(&c);
            }
        }
        if merged {
            count(Count::CartesianMerges, 1);
        }
        Self::of_one(&cur)
    }

    /// [`from_conds_in`](Self::from_conds_in) of the conditions whose handles are `v`.
    fn from_handles(m: CondMode, v: &mut Handles) -> Self {
        // A DNF list is memoized as given too, so a repeated list skips the sort: any order
        // and any duplicates of the same conditions have the same antichain.
        let n = v.len();
        let as_given = m == CondMode::Dnf && (2..=LIST_MAX).contains(&n);
        let mut given = [0u32; LIST_MAX];
        if as_given {
            if let Some(raw) = LIST_MEMO.get(ListTag::FromCondsDnf, v) {
                return Self::from_raw(raw);
            }
            given[..n].copy_from_slice(v);
        }
        sort_handles(v);
        v.dedup_by(|a, b| a == b);
        let r = Self::from_sorted(m, v);
        if as_given && v[..] != given[..n] {
            LIST_MEMO.put(ListTag::FromCondsDnf, &given[..n], r.0.get());
        }
        r
    }

    /// [`from_handles`](Self::from_handles) of `v`, sorted and without duplicates.
    fn from_sorted(m: CondMode, v: &Handles) -> Self {
        match v.as_slice() {
            [] => return Self::default(),
            // `true` is implied by every condition.
            [0, ..] => return Self::always(),
            [_] => return Self::intern_handles(v),
            // Two alternatives merge through the pairwise memo alone.
            &[a, b] if m == CondMode::Cartesian => {
                count(Count::CartesianMerges, 1);
                return Self::of_one(&Cond::from_raw(a).lub(&Cond::from_raw(b)));
            }
            _ => {}
        }
        let t = match m {
            CondMode::Dnf => ListTag::FromCondsDnf,
            CondMode::Cartesian => ListTag::FromCondsCartesian,
        };
        let memo = v.len() <= LIST_MAX;
        if memo && let Some(raw) = LIST_MEMO.get(t, v) {
            return Self::from_raw(raw);
        }
        let r = Self::from_handles_uncached(m, v);
        if memo {
            LIST_MEMO.put(t, v, r.0.get());
        }
        r
    }

    fn from_handles_uncached(m: CondMode, v: &Handles) -> Self {
        if m == CondMode::Cartesian {
            return Self::cartesian(v);
        }
        Self::intern_handles(&Self::minimal(v))
    }

    /// The Cartesian merge of `v` (sorted, distinct, without `true`, two or more): the lub
    /// folded over them, one memoized pair at a time. The lub of `a` and `b` is `a` itself when
    /// `b` implies `a`, so folding over every input is folding over the minimal ones, and no
    /// antichain is built.
    fn cartesian(v: &[u32]) -> Self {
        count(Count::CartesianMerges, 1);
        let mut cur = Cond::from_raw(v[0]);
        for &c in &v[1..] {
            cur = cur.lub(&Cond::from_raw(c));
            if cur.is_always() {
                break;
            }
        }
        Self::of_one(&cur)
    }

    /// The minimal elements of `v` (sorted, distinct, without `true`) under implication,
    /// sorted by handle.
    fn minimal(v: &[u32]) -> Handles {
        let mut wides: SmallVec<[u64; 4]> = v
            .iter()
            .map(|&c| Cond::from_raw(c))
            .filter(Cond::has_wide)
            .map(|c| wide_entry(&c))
            .collect();
        let wide = !wides.is_empty();
        if v.len() > SUBSETS_FROM && wides.len() * WIDE_SHARE <= v.len() {
            wides.sort_unstable();
            if let Some(out) = Self::minimal_by_subsets(v, &wides) {
                return out;
            }
        }
        // Shorter first. With one-outcome guards, implication is `⊆`, so
        // every potential subsumer is seen before the sets it subsumes. A
        // set-valued guard can make a longer condition the weaker one, so
        // then an arrival also evicts what it subsumes.
        let mut by_len: SmallVec<[(u32, u32); 16]> = v
            .iter()
            .map(|&c| (Cond::from_raw(c).words().len() as u32, c))
            .collect();
        by_len.sort_unstable();
        let mut keep: SmallVec<[(Cond, u64); 16]> = SmallVec::new();
        for (_, c) in by_len {
            let c = Cond::from_raw(c);
            let f = c.filter();
            if keep.iter().any(|(k, kf)| kf & !f == 0 && k.implied_by(&c)) {
                continue;
            }
            if wide {
                keep.retain(|(k, kf)| !(f & !*kf == 0 && c.implied_by(k)));
            }
            keep.push((c, f));
        }
        let mut out: Handles = keep.iter().map(|(c, _)| c.raw()).collect();
        sort_handles(&mut out);
        out
    }

    /// [`minimal`](Self::minimal) by looking up subsets. A condition without a guard with more
    /// than one outcome is implied by `c` exactly when its guards are among `c`'s, so `c` is
    /// minimal exactly when none of its proper subsets is in `v` and none of `wides`, the
    /// conditions of `v` with such a guard, is implied by it. Each subset is looked up by its
    /// guards, so the work grows with `v` times `2^guards` and the wides under `c`'s anchors,
    /// not with `v` squared. `None` if a condition has too many guards.
    fn minimal_by_subsets(v: &[u32], wides: &[u64]) -> Option<Handles> {
        let mut out = Handles::new();
        let mut sub = Words::new();
        for &c in v {
            let gs = Cond::from_raw(c).gw();
            let n = gs.len();
            if n > SUBSET_GUARDS_MAX {
                return None;
            }
            // A proper subset of `gs`, by the guards' bits in `mask`; `true` is not in `v`.
            let dominated = (1..(1u32 << n) - 1).any(|mask| {
                sub.clear();
                sub.extend((0..n).filter(|i| mask >> i & 1 == 1).map(|i| gs[i]));
                Cond::find(&sub).is_some_and(|k| v.binary_search_by(|x| x.cmp(&k.raw())).is_ok())
            }) || {
                let c = Cond::from_raw(c);
                wides_implied_by(wides, &c, c.filter())
            };
            if !dominated {
                out.push(c);
            }
        }
        Some(out)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Cond> {
        self.members()
    }

    pub fn len(&self) -> usize {
        match self.rec() {
            Some(r) => r.len as usize,
            None => self.head().len(),
        }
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
        let Some(rec) = self.rec() else {
            return self.covers_f(c, c.filter());
        };
        if rec.len <= 2 {
            return rec.covers(c, c.filter());
        }
        let key = (c.raw() as u64) << 32 | self.0.get() as u64;
        if let Some(v) = OP_MEMO.get(Tag::Covers, key) {
            return v != 0;
        }
        let r = rec.covers(c, c.filter());
        OP_MEMO.put(Tag::Covers, key, r as u32);
        r
    }

    /// `self ∧ other`: pairwise conjunction, normalized.
    #[inline]
    pub fn and(&self, other: &Conds) -> Conds {
        let (a, b) = (self.0.get(), other.0.get());
        // Never (1) absorbs and always (2) is the unit, so with either operand reserved, or
        // both the same, the result is never if either is never, else the larger handle.
        let lo = a.min(b);
        if lo <= ALWAYS || a == b {
            count(Count::AndTrivial, 1);
            return Self(if lo == NEVER {
                Self::default().0
            } else {
                self.0.max(other.0)
            });
        }
        // In either mode `{c} ∧ {d}` is `{c ∧ d}`: one memo entry, the conditions'.
        if let (Some(c), Some(d)) = (self.single_cond(), other.single_cond()) {
            let (r, hit, lost) = c.and_memo(&d);
            count(
                if hit {
                    Count::AndMemoHits
                } else {
                    Count::AndMemoMisses
                },
                1,
            );
            if lost {
                count(Count::AndMemoLostStores, 1);
            }
            return Self::of_one(&r);
        }
        // The key is unordered: `and` is commutative.
        let (a, b) = (a as u64, b as u64);
        let m = mode();
        let t = match m {
            CondMode::Dnf => Tag::AndDnf,
            CondMode::Cartesian => Tag::AndCartesian,
        };
        let key = if a < b { a | b << 32 } else { b | a << 32 };
        if let Some(raw) = OP_MEMO.get(t, key) {
            count(Count::AndMemoHits, 1);
            return Self::from_raw(raw);
        }
        self.and_miss(other, m, t, key)
    }

    /// [`and`](Self::and) of two antichains, neither reserved, not the same, not both single,
    /// not in the memo under `(t, key)`.
    #[inline(never)]
    fn and_miss(&self, other: &Conds, m: CondMode, t: Tag, key: u64) -> Conds {
        count(Count::AndMemoMisses, 1);
        let r = if m == CondMode::Dnf && self.bloom() & other.bloom() & KEY_BITS == 0 {
            self.products_apart(other)
        } else {
            let mut v = self.products(other);
            Self::from_handles(m, &mut v)
        };
        if !OP_MEMO.put(t, key, r.0.get()) {
            count(Count::AndMemoLostStores, 1);
        }
        r
    }

    /// `self ∧ other` in DNF when no key of a member of `self` is a key of a member of
    /// `other`, neither being "never" or "always": every pairwise conjunction, with nothing to
    /// minimize.
    ///
    /// A conjunction `a ∧ b` holds exactly `a`'s guards on `self`'s keys and `b`'s on
    /// `other`'s, so if it implies `a' ∧ b'`, each guard of `a'` is implied by one of `a`'s
    /// and each of `b'`'s by one of `b`'s: `a` implies `a'` and `b` implies `b'`, and in
    /// antichains that makes them equal. So the conjunctions are distinct and none implies
    /// another.
    fn products_apart(&self, other: &Conds) -> Conds {
        let mut v: Vec<u32> = Vec::with_capacity(self.len() * other.len());
        for a in self.members() {
            for b in other.members() {
                v.push(a.and_apart(b).raw());
            }
        }
        sort_handles(&mut v);
        Self::intern_handles(&v)
    }

    /// The handles of the pairwise conjunctions of the members of `self` and `other`, less
    /// some that one of the others implies: the same minimal elements.
    ///
    /// A member `a` of `self` implied by a member `b` of `other` is its own conjunction with
    /// `b`, and its conjunction with any other member is stronger than `a`; so `a` stands for
    /// all its conjunctions, and likewise a member of `other` that `self` covers. Only the
    /// members neither side covers are paired.
    fn products(&self, other: &Conds) -> Handles {
        let mut v = Handles::new();
        if self.len() * other.len() <= PRODUCTS_PLAIN_MAX {
            for a in self.members() {
                for b in other.members() {
                    v.push(a.and(b).raw());
                }
            }
            return v;
        }
        let mut open_a: SmallVec<[&Cond; 16]> = SmallVec::new();
        for (a, f) in self.with_filters() {
            if other.covers_f(a, f) {
                v.push(a.raw());
            } else {
                open_a.push(a);
            }
        }
        let mut open_b: SmallVec<[&Cond; 16]> = SmallVec::new();
        for (b, f) in other.with_filters() {
            if self.covers_f(b, f) {
                v.push(b.raw());
            } else {
                open_b.push(b);
            }
        }
        for a in &open_a {
            for b in &open_b {
                v.push(a.and(b).raw());
            }
        }
        v
    }

    /// `self ∧ g`.
    pub fn and_guard(&self, g: Guard) -> Conds {
        if self.is_empty() {
            return self.clone();
        }
        let w = g.word();
        let m = mode();
        let t = match m {
            CondMode::Dnf => Tag::AndGuardDnf,
            CondMode::Cartesian => Tag::AndGuardCartesian,
        };
        let key = (w & GID) << 32 | self.0.get() as u64;
        if let Some(raw) = OP_MEMO.get(t, key) {
            return Self::from_raw(raw);
        }
        self.and_guard_miss(w, m, t, key)
    }

    #[inline(never)]
    fn and_guard_miss(&self, w: u64, m: CondMode, t: Tag, key: u64) -> Conds {
        let mut v: Handles = self.members().map(|c| c.with_word(w).raw()).collect();
        let r = Self::from_handles(m, &mut v);
        OP_MEMO.put(t, key, r.0.get());
        r
    }

    /// `self ⊔ other`, memoized: the join [`join_mut`](Lattice::join_mut) makes.
    #[inline]
    fn join_memo(&self, other: &Conds) -> Conds {
        if self == other || self.holds_always() || other.is_empty() {
            return self.clone();
        }
        // Not when `self` is never: in Cartesian, `other` may hold alternatives that
        // `from_conds` merges.
        if other.holds_always() {
            return other.clone();
        }
        let m = mode();
        // Never joined with an antichain is that antichain, except that in Cartesian one of
        // several alternatives (made in DNF) must be merged.
        if self.is_empty() && (m == CondMode::Dnf || other.single_cond().is_some()) {
            return other.clone();
        }
        // In Cartesian the join of two conditions is their lub: `self` when `other` implies
        // it, and the merge of both otherwise. It shares the lub's memo entries.
        if m == CondMode::Cartesian
            && let (Some(c), Some(d)) = (self.single_cond(), other.single_cond())
        {
            count(Count::CartesianMerges, 1);
            return Self::of_one(&c.lub(&d));
        }
        let t = match m {
            CondMode::Dnf => Tag::JoinDnf,
            CondMode::Cartesian => Tag::JoinCartesian,
        };
        let key = (self.0.get() as u64) << 32 | other.0.get() as u64;
        if let Some(raw) = OP_MEMO.get(t, key) {
            return Self::from_raw(raw);
        }
        self.join_miss(other, m, t, key)
    }

    /// [`join_memo`](Self::join_memo) of two antichains not in the memo under `(t, key)`.
    #[inline(never)]
    fn join_miss(&self, other: &Conds, m: CondMode, t: Tag, key: u64) -> Conds {
        // The members of `other` that `self` does not cover. If none, the value stays.
        let fresh: SmallVec<[(Cond, u64); 8]> = other
            .with_filters()
            .filter(|(c, f)| !self.covers_f(c, *f))
            .map(|(c, f)| (c.clone(), f))
            .collect();
        let r = if fresh.is_empty() {
            self.clone()
        } else if m == CondMode::Dnf {
            self.join_fresh(&fresh)
        } else {
            let mut v: Handles = self
                .members()
                .chain(other.members())
                .map(Cond::raw)
                .collect();
            Self::from_handles(m, &mut v)
        };
        OP_MEMO.put(t, key, r.0.get());
        r
    }

    /// The DNF join of `self` with `fresh`, members of another antichain that `self` does not
    /// cover, sorted by handle.
    ///
    /// Both are antichains, so the minimal members of the union are the fresh ones and the
    /// members of `self` no fresh one is implied by: a member of the other antichain that
    /// `self` covers is implied by some member of `self`, which is then no weaker than it.
    fn join_fresh(&self, fresh: &[(Cond, u64)]) -> Conds {
        let stale =
            |a: &Cond, af: u64| fresh.iter().any(|(b, bf)| bf & !af == 0 && b.implied_by(a));
        if let Some(rec) = self.rec()
            && !rec.chunks().is_empty()
        {
            return Self::rejoin_chunks(rec, fresh, stale);
        }
        // A merge: both are sorted by handle, and none is in both.
        let mut v = Handles::with_capacity(self.len() + fresh.len());
        let mut ins = fresh.iter().map(|(b, _)| b.raw()).peekable();
        for (a, af) in self.with_filters() {
            v.extend(std::iter::from_fn(|| ins.next_if(|&b| b < a.raw())));
            if !stale(a, af) {
                v.push(a.raw());
            }
        }
        v.extend(ins);
        Self::intern_handles(&v)
    }

    /// [`join_fresh`](Self::join_fresh) of a chunked antichain: the chunks up to the first
    /// that gains or loses a member are kept, members are cut into chunks again from there,
    /// and once the changes are behind and a cut falls where an old one did, the remaining
    /// chunks are kept too, since cuts depend only on the members since the last cut.
    fn rejoin_chunks(
        rec: &'static CondsRec,
        fresh: &[(Cond, u64)],
        stale: impl Fn(&Cond, u64) -> bool,
    ) -> Conds {
        let mut out: SmallVec<[u32; 64]> = SmallVec::with_capacity(rec.chunks().len() + 2);
        let mut cur: SmallVec<[Cond; CHUNK_MAX]> = SmallVec::new();
        let push =
            |out: &mut SmallVec<[u32; 64]>, cur: &mut SmallVec<[Cond; CHUNK_MAX]>, c: &Cond| {
                cur.push(c.clone());
                if chunk_ends_at(cur) {
                    out.push(Self::intern_flat(cur));
                    cur.clear();
                }
            };
        let (mut fi, mut removed) = (0, 0);
        let mut wide_changed = fresh.iter().any(|(b, _)| b.has_wide());
        for (i, &id) in rec.chunks().iter().enumerate() {
            let ch = CONDS_SETS.get(id);
            // The fresh members up to this chunk's last, or all that are left in the last one.
            let fend = if i + 1 == rec.chunks().len() {
                fresh.len()
            } else {
                let hi = ch.members()[ch.members().len() - 1].raw();
                fi + fresh[fi..].partition_point(|(b, _)| b.raw() < hi)
            };
            let members = || ch.members().iter().zip(ch.filters);
            // Whether some member's filter admits some fresh one: a pass over the filters
            // without an early exit, which vectorizes, before any member is read.
            let admits = || {
                fresh.iter().any(|(_, bf)| {
                    ch.filters
                        .iter()
                        .fold(false, |acc, af| acc | (bf & !af == 0))
                })
            };
            if cur.is_empty() && fend == fi && !(admits() && members().any(|(a, &af)| stale(a, af)))
            {
                // No cut is pending and nothing changes here.
                out.push(id);
                continue;
            }
            let mut ins = fresh[fi..fend].iter().map(|(b, _)| b).peekable();
            for (a, &af) in members() {
                while let Some(b) = ins.next_if(|b| b.raw() < a.raw()) {
                    push(&mut out, &mut cur, b);
                }
                if stale(a, af) {
                    removed += 1;
                    wide_changed |= a.has_wide();
                } else {
                    push(&mut out, &mut cur, a);
                }
            }
            for b in ins {
                push(&mut out, &mut cur, b);
            }
            fi = fend;
        }
        let len = rec.len as usize + fresh.len() - removed;
        if !cur.is_empty() {
            out.push(Self::intern_flat(&cur));
        }
        if len > CHUNKED_FROM {
            let r = Self::intern_chunks(&out, len, (!wide_changed).then_some(rec.wides));
            // The same record as cutting the members from the start (not on large antichains
            // or in the scale tests, where it would be most of the time).
            #[cfg(test)]
            if len < 1024 && !UNCHECKED.load(atomic::Ordering::Relaxed) {
                assert_eq!(r, Self::intern(&r.members().cloned().collect::<Vec<_>>()));
                let mut ws: Vec<u64> = r
                    .members()
                    .filter(|c| c.has_wide())
                    .map(wide_entry)
                    .collect();
                ws.sort_unstable();
                assert_eq!(r.rec().expect("chunked").wides, &ws[..]);
            }
            return r;
        }
        let flat: SmallVec<[Cond; CHUNKED_FROM]> = out
            .iter()
            .flat_map(|&id| CONDS_SETS.get(id).members())
            .cloned()
            .collect();
        Self::intern(&flat)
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
        // Two conditions compare by two implication tests, cheaper than a memo's miss and
        // not worth an entry.
        if let (Some(c), Some(d)) = (self.single_cond(), other.single_cond()) {
            return match (d.implied_by(&c), c.implied_by(&d)) {
                (true, true) => Some(Ordering::Equal),
                (true, false) => Some(Ordering::Less),
                (false, true) => Some(Ordering::Greater),
                (false, false) => None,
            };
        }
        let key = (self.0.get() as u64) << 32 | other.0.get() as u64;
        let decode = |v: u32| match v {
            1 => Some(Ordering::Less),
            2 => Some(Ordering::Equal),
            3 => Some(Ordering::Greater),
            _ => None,
        };
        if let Some(v) = OP_MEMO.get(Tag::PartialCmp, key) {
            return decode(v);
        }
        let (le, ge) = (self.all_covered_by(other), other.all_covered_by(self));
        let v = match (le, ge) {
            (true, true) => 2,
            (true, false) => 1,
            (false, true) => 3,
            (false, false) => 0,
        };
        OP_MEMO.put(Tag::PartialCmp, key, v);
        decode(v)
    }

    /// One direction of [`partial_cmp`](Self::partial_cmp): a relation's "already holds"
    /// check asks only this.
    #[inline]
    fn le(&self, other: &Self) -> bool {
        match (self.0.get(), other.0.get()) {
            (a, b) if a == b => true,
            (NEVER, _) | (_, ALWAYS) => true,
            (_, NEVER) | (ALWAYS, _) => false,
            // `{c} ≤ x` when `x` covers `c`.
            _ => match self.single_cond() {
                Some(c) => other.covers(&c),
                None => self.all_covered_by(other),
            },
        }
    }

    #[inline]
    fn ge(&self, other: &Self) -> bool {
        other.le(self)
    }

    /// Equal antichains are the same handle, so `<` is `<=` on different handles.
    #[inline]
    fn lt(&self, other: &Self) -> bool {
        self != other && self.le(other)
    }

    #[inline]
    fn gt(&self, other: &Self) -> bool {
        self != other && other.le(self)
    }
}

impl Lattice for Conds {
    fn meet_mut(&mut self, other: Self) -> bool {
        let m = self.and(&other);
        let changed = m != *self;
        *self = m;
        changed
    }

    #[inline]
    fn join_mut(&mut self, other: Self) -> bool {
        count(Count::Joins, 1);
        let (a, b) = (self.0.get(), other.0.get());
        if a == b || a == ALWAYS || b == NEVER {
            return false;
        }
        // The join covers a member of `other` that `self` did not, in either mode, exactly
        // when it is not `self`.
        let j = self.join_memo(&other);
        let changed = j != *self;
        *self = j;
        changed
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

    /// One join at a time, in order, each memoized; the join is associative, so the order
    /// does not matter. The whole list is memoized too.
    fn join_all(ls: Vec<Self>) -> Self {
        let n = ls.len();
        assert!(n > 0, "a value to join");
        if n == 1 {
            return ls.into_iter().next().expect("one value");
        }
        count(Count::Joins, n as u64 - 1);
        // Always absorbs, in either mode.
        if ls.iter().any(Conds::holds_always) {
            return Self::always();
        }
        let m = mode();
        if m == CondMode::Cartesian {
            // Each join of two conditions is one memoized lub: a list memo saves nothing.
            let mut l = ls[0].clone();
            for x in &ls[1..] {
                l = l.join_memo(x);
            }
            return l;
        }
        // Never is the unit and the join is idempotent, in DNF: drop both before the memo.
        let mut keys: SmallVec<[u32; LIST_MAX]> = SmallVec::new();
        for x in &ls {
            let raw = x.0.get();
            if raw != NEVER && !keys.contains(&raw) {
                keys.push(raw);
            }
        }
        match keys.as_slice() {
            [] => return Self::default(),
            &[x] => return Self::from_raw(x),
            &[x, y] => return Self::from_raw(x).join_memo(&Self::from_raw(y)),
            _ => {}
        }
        let t = ListTag::JoinAllDnf;
        let memo = keys.len() <= LIST_MAX;
        if memo && let Some(raw) = LIST_MEMO.get(t, &keys) {
            return Self::from_raw(raw);
        }
        let mut l = Self::from_raw(keys[0]);
        for &x in &keys[1..] {
            l = l.join_memo(&Self::from_raw(x));
        }
        if memo {
            LIST_MEMO.put(t, &keys, l.0.get());
        }
        l
    }
}

/// Each condition's guards sorted by name, and the conditions sorted by their guards, in
/// order ([`guard_cmp_in`]), as the order of names would sort them.
impl Show for Conds {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut cs: Vec<Vec<&Guard>> = self.members().map(|c| c.sorted_in(cx)).collect();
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
        Conds::fmt_conds(&self.members().collect::<Vec<_>>(), f, |c, f| {
            fmt::Debug::fmt(*c, f)
        })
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
mod scale;

#[cfg(test)]
mod scale_cart;

#[cfg(test)]
mod stress;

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

    /// A slot stores only part of its key: on a table of 16 slots, under heavy collision, a
    /// lookup returns the value of its own key or nothing, never another key's.
    #[test]
    fn compact_memo_never_answers_for_another_key() {
        let memo: Memo16<24> = Memo16::new();
        // A value that differs for keys that differ in any bit.
        let value =
            |t: Tag, k: u64| (k.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as u32 ^ t as u32;
        let ok =
            |t: Tag, k: u64| matches!(memo.get(t, k), None) || memo.get(t, k) == Some(value(t, k));
        let keys = (0..4096u64)
            .map(|i| i.wrapping_mul(0x1_0000_0001) ^ i << 40)
            .chain(0..4096);
        for k in keys {
            for t in [Tag::Lub, Tag::Covers] {
                assert!(memo.put(t, k, value(t, k)));
                assert_eq!(memo.get(t, k), Some(value(t, k)));
                for q in [k ^ 1, k ^ 1 << 20, k ^ 1 << 63, k.rotate_left(7)] {
                    assert!(ok(t, q), "{k:#x} answered for {q:#x}");
                }
            }
            assert_eq!(memo.get(Tag::PartialCmp, k), None);
        }
    }

    /// `is_subset` by merge and by galloping agrees with a set's, on sets of 1 to 300 drawn
    /// from 400 classes, sparse and dense.
    #[test]
    fn outcome_subsets_by_merge_and_gallop() {
        let all: Vec<CallTargetObject> = (0..400)
            .map(|i| CallTargetObjectKind::FunctionId(FunctionId::new(i)).into())
            .collect();
        let x = std::cell::Cell::new(0x2545_F491_4F6C_DD1Du64);
        let next = || {
            let mut y = x.get();
            y ^= y << 13;
            y ^= y >> 7;
            y ^= y << 17;
            x.set(y);
            y
        };
        for _ in 0..3000 {
            let set = |n: u64, span: u64| -> BTreeSet<CallTargetObject> {
                let base = next() % (400 - span);
                (0..n)
                    .map(|_| all[(base + next() % span) as usize])
                    .collect()
            };
            let small = next() % 8 + 1;
            let a = set(small, if next() % 2 == 0 { 20 } else { 399 });
            let b = set(next() % 300 + 1, 399);
            let mut b2 = b.clone();
            b2.extend(&a);
            for (a, b) in [(&a, &b), (&a, &b2), (&b, &a)] {
                let (oa, ob) = (
                    Classes::collect(a.iter().copied()),
                    Classes::collect(b.iter().copied()),
                );
                assert_eq!(oa.is_subset(&ob), a.is_subset(b), "{a:?} ⊆ {b:?}");
            }
        }
    }

    /// However a set of two or more is made, it is the interner's slice, so equal sets
    /// compare and hash by address.
    #[test]
    fn equal_outcome_sets_are_one_slice() {
        let c = |i| CallTargetObject::from(CallTargetObjectKind::FunctionId(FunctionId::new(i)));
        let hash = |o: &Classes| {
            let mut h = std::hash::DefaultHasher::new();
            o.hash(&mut h);
            h.finish()
        };
        let made = [
            Classes::collect([c(3), c(1), c(2)]),
            Classes::collect([c(1), c(2), c(3), c(2)]),
            Classes::collect([c(1), c(2)]).union_unordered(&Classes::collect([c(2), c(3)])),
            Classes::one(c(3)).union_unordered(&Classes::collect([c(1), c(2)])),
        ];
        for o in &made[1..] {
            assert!(ptr::eq(o.as_slice(), made[0].as_slice()));
            assert!(*o == made[0] && hash(o) == hash(&made[0]));
        }
        assert!(made[0] != Classes::collect([c(1), c(2), c(4)]));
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
