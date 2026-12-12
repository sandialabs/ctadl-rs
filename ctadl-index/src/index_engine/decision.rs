//! Decisions, decision sets and conditions: what the facts of the index engine hold under.
//!
//! A [`Decision`] names *what* a resolvent decided at a function -- "formal `n.p` holds call
//! target `t`" -- and never the route it arrived by. A [`Cond`] is what a fact holds under:
//! `Always`, or a [`DecisionSet`].
//!
//! Decisions are interned to a dense [`DecisionId`] and sets are interned as sorted slices, so
//! a set is a 4-byte `Copy` handle, equality is a handle compare, and rows that hold the same
//! set share one slice. The interners are process-global and never free: a decision or a set
//! lives as long as the process, which is the price of hash-consing and is measured by
//! [`stats`] and [`interner_stats`].

use std::fmt::{self, Display};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, RwLock};

use ascent::Lattice;
use hashbrown::HashMap;

use crate::facts::{CallTargetObject, FormalIndex, Path};

/// What a function's contextual flows are conditioned on: its formal `formal.path` holds the
/// call target `target`. A caller establishes it by passing the target there, directly or from
/// its own formal (rules 2.1 and 2.2); the function's conditional flows are keyed by it and
/// applied at every such caller (rule 3.2).
///
/// The key names *what* was decided, never the route it arrived by, so two routes that
/// establish the same decision share one closure and both get the result.
///
/// `Ord` compares the target by handle; sort with [`Decision::content_cmp`] wherever the order
/// is printed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Decision {
    pub formal: FormalIndex,
    pub path: Path,
    pub target: CallTargetObject,
}

impl Decision {
    /// Orders by content, not by handle, so a sort that feeds output is reproducible.
    pub fn content_cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.formal
            .cmp(&other.formal)
            .then_with(|| self.path.content_cmp(&other.path))
            .then_with(|| self.target.content_cmp(&other.target))
    }
}

impl Display for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[arg{}{} = {}]",
            self.formal,
            self.path.to_dot_string(),
            self.target
        )
    }
}

/// A dense, process-global identity for a [`Decision`]; see [`DecisionId::of`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DecisionId(u32);

#[derive(Default)]
struct DecisionTable {
    ids: HashMap<Decision, DecisionId>,
    decisions: Vec<Decision>,
}

static DECISIONS: LazyLock<RwLock<DecisionTable>> = LazyLock::new(Default::default);
/// `{d}` by id, interned once per decision: the rules ask for a decision's singleton once per
/// row they derive from it, and read it here without a lock (an append-only vector; pushed in
/// id order under the table's write lock).
static SINGLETONS: LazyLock<ascent::boxcar::Vec<DecisionSet>> =
    LazyLock::new(ascent::boxcar::Vec::new);

impl DecisionId {
    /// The id of `d`, minted on first use.
    pub fn of(d: Decision) -> DecisionId {
        {
            let table = DECISIONS.read().unwrap();
            if let Some(id) = table.ids.get(&d) {
                return *id;
            }
        }
        let mut table = DECISIONS.write().unwrap();
        if let Some(id) = table.ids.get(&d) {
            return *id;
        }
        let id = DecisionId(u32::try_from(table.decisions.len()).expect("decision ids exhausted"));
        table.decisions.push(d.clone());
        table.ids.insert(d, id);
        let slot = SINGLETONS.push(DecisionSet::intern(&[id]));
        debug_assert_eq!(slot, id.0 as usize);
        id
    }

    /// `{self}`; a lock-free read, not an interning.
    pub fn singleton(self) -> DecisionSet {
        SINGLETONS[self.0 as usize]
    }

    /// The decision this id was minted for.
    pub fn get(self) -> Decision {
        DECISIONS.read().unwrap().decisions[self.0 as usize].clone()
    }

    /// How many decisions have been minted in this process.
    pub fn count() -> usize {
        DECISIONS.read().unwrap().decisions.len()
    }
}

impl Display for DecisionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.get())
    }
}

/// A set of decisions: a 4-byte handle to a sorted, duplicate-free slice. `Copy`; equal sets
/// have equal handles. The lattice order is inclusion and the join is union.
///
/// **Encoding.** The empty set takes a raw value below [`FIRST_INTERNED`], which the interner
/// never issues; every other set is the handle of its members.
///
/// `Eq` and `Hash` act on the handle alone. There is no `Ord`: the order is the lattice's
/// `PartialOrd`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct DecisionSet(NonZeroU32);

immortal::id_handle! {
    /// The members of a set with at least one member.
    struct Members([DecisionId]) in 256 shards;
}

const EMPTY: u32 = 1;
/// Raw values below this are reserved: the members interner has 256 shards, and an id is
/// `(local + 1) << 8 | shard`.
const FIRST_INTERNED: u32 = 256;

/// The interner's entries and heap bytes, for the profile.
pub fn interner_stats() -> [(&'static str, immortal::Stats); 1] {
    [("DecisionSet", Members::stats())]
}

/// Unions computed (both operands non-trivial), how many of those produced a new set, and how
/// many missed the union cache.
static UNIONS: AtomicUsize = AtomicUsize::new(0);
static UNIONS_GREW: AtomicUsize = AtomicUsize::new(0);
static UNION_CACHE_MISSES: AtomicUsize = AtomicUsize::new(0);
/// The union memo: a direct-mapped cache from an unordered pair of set handles to the union's
/// handle, shared by every thread without a lock. Each slot is a seqlock -- a writer takes the
/// slot by moving its sequence to odd, fills it, and releases it even; a reader accepts a slot
/// only if the sequence was even before and unchanged after -- so a torn entry is never
/// returned, and a writer that loses the race simply does not cache. Sets are interned, so the
/// same two handles meet again and again (every row's set against the set of every row that
/// feeds it), and the lookup is the hot path of the whole contextual closure: a thread-local
/// hash map here would cost more than the joins around it.
///
/// The key packs the smaller handle in the low half. No key is 0, so an unwritten slot never
/// matches.
struct UnionSlot {
    seq: AtomicU32,
    key: AtomicU64,
    result: AtomicU32,
}

// Rust puts `key` first, so the slot packs into 16 bytes.
const _: () = assert!(size_of::<UnionSlot>() == 16);

const UNION_CACHE_BITS: u32 = 20;
static UNION_CACHE: LazyLock<Box<[UnionSlot]>> = LazyLock::new(|| {
    (0..1usize << UNION_CACHE_BITS)
        .map(|_| UnionSlot {
            seq: AtomicU32::new(0),
            key: AtomicU64::new(0),
            result: AtomicU32::new(0),
        })
        .collect()
});

fn union_slot(key: u64) -> &'static UnionSlot {
    // Fibonacci hashing of the pair. A handle's low bits are its shard, which its interner
    // took from the set's hash, so every bit of the key carries information; the multiply
    // carries the high handle into the top bits.
    let h = key.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    &UNION_CACHE[(h >> (u64::BITS - UNION_CACHE_BITS)) as usize]
}

fn union_cache_get(key: u64) -> Option<u32> {
    let slot = union_slot(key);
    let s1 = slot.seq.load(Ordering::Acquire);
    if s1 & 1 == 1 {
        return None;
    }
    let (k, result) = (
        slot.key.load(Ordering::Relaxed),
        slot.result.load(Ordering::Relaxed),
    );
    std::sync::atomic::fence(Ordering::Acquire);
    if slot.seq.load(Ordering::Relaxed) != s1 || k != key {
        return None;
    }
    Some(result)
}

fn union_cache_put(key: u64, result: u32) {
    let slot = union_slot(key);
    let s = slot.seq.load(Ordering::Relaxed);
    if s & 1 == 1
        || slot
            .seq
            .compare_exchange(s, s.wrapping_add(1), Ordering::Acquire, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    // Pairs with the reader's acquire fence: a reader that sees either store below also sees
    // the odd sequence, so its second load of `seq` rejects the slot. The Acquire on the claim
    // orders these stores after the previous writer's.
    std::sync::atomic::fence(Ordering::Release);
    slot.key.store(key, Ordering::Relaxed);
    slot.result.store(result, Ordering::Relaxed);
    slot.seq.store(s.wrapping_add(2), Ordering::Release);
}

impl DecisionSet {
    const fn reserved(raw: u32) -> DecisionSet {
        DecisionSet(NonZeroU32::new(raw).unwrap())
    }

    fn intern(sorted: &[DecisionId]) -> DecisionSet {
        debug_assert!(sorted.windows(2).all(|w| w[0] < w[1]));
        if sorted.is_empty() {
            return DecisionSet::empty();
        }
        DecisionSet(NonZeroU32::new(Members::intern(sorted).raw()).expect("ids are never 0"))
    }

    /// The members, read without a lock.
    #[inline]
    fn members(self) -> &'static [DecisionId] {
        let raw = self.0.get();
        if raw < FIRST_INTERNED {
            return &[];
        }
        // SAFETY: a set at or above `FIRST_INTERNED` was made by `intern`, which put the bits
        // of a handle in it, and the set's holder happens after that.
        unsafe { Members::from_raw_unchecked(raw).get() }
    }

    /// The empty set: the lattice bottom.
    pub const fn empty() -> DecisionSet {
        DecisionSet::reserved(EMPTY)
    }

    pub fn is_empty(self) -> bool {
        self == DecisionSet::empty()
    }

    pub fn len(self) -> usize {
        self.members().len()
    }

    pub fn ids(self) -> impl Iterator<Item = DecisionId> + 'static {
        self.members().iter().copied()
    }

    /// The decisions in the set, looked up once per element.
    pub fn decisions(self) -> Vec<Decision> {
        let table = DECISIONS.read().unwrap();
        self.ids()
            .map(|id| table.decisions[id.0 as usize].clone())
            .collect()
    }

    pub fn contains(self, d: DecisionId) -> bool {
        self.members().binary_search(&d).is_ok()
    }

    /// `self ⊆ other`, by a merge walk (both sorted).
    pub fn is_subset(self, other: DecisionSet) -> bool {
        if self == other || self.is_empty() {
            return true;
        }
        let (a, b) = (self.members(), other.members());
        if a.len() > b.len() {
            return false;
        }
        let mut j = 0;
        for x in a {
            while j < b.len() && b[j] < *x {
                j += 1;
            }
            if j == b.len() || b[j] != *x {
                return false;
            }
            j += 1;
        }
        true
    }

    /// `self ∪ other`, interned. Returns `self` itself when nothing is added.
    pub fn union(self, other: DecisionSet) -> DecisionSet {
        if self == other || other.is_empty() {
            return self;
        }
        if self.is_empty() {
            return other;
        }
        UNIONS.fetch_add(1, Ordering::Relaxed);
        // The key is unordered: union is commutative.
        let key = {
            let (a, b) = (self.0.get() as u64, other.0.get() as u64);
            if a < b { a | b << 32 } else { b | a << 32 }
        };
        let result = match union_cache_get(key) {
            // SAFETY: the seqlock returns only a result that `union_cache_put` stored whole,
            // and every result stored is a set's raw handle (never 0).
            Some(raw) => DecisionSet(unsafe { NonZeroU32::new_unchecked(raw) }),
            None => {
                UNION_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
                let result = self.union_uncached(other);
                union_cache_put(key, result.0.get());
                result
            }
        };
        if result != self {
            UNIONS_GREW.fetch_add(1, Ordering::Relaxed);
        }
        result
    }

    fn union_uncached(self, other: DecisionSet) -> DecisionSet {
        if other.is_subset(self) {
            return self;
        }
        if self.is_subset(other) {
            return other;
        }
        let (a, b) = (self.members(), other.members());
        let mut out = Vec::with_capacity(a.len() + b.len());
        let (mut i, mut j) = (0, 0);
        while i < a.len() && j < b.len() {
            match a[i].cmp(&b[j]) {
                std::cmp::Ordering::Less => {
                    out.push(a[i]);
                    i += 1;
                }
                std::cmp::Ordering::Greater => {
                    out.push(b[j]);
                    j += 1;
                }
                std::cmp::Ordering::Equal => {
                    out.push(a[i]);
                    i += 1;
                    j += 1;
                }
            }
        }
        out.extend_from_slice(&a[i..]);
        out.extend_from_slice(&b[j..]);
        DecisionSet::intern(&out)
    }

    /// `self ∩ other`, interned.
    pub fn intersection(self, other: DecisionSet) -> DecisionSet {
        if self == other {
            return self;
        }
        let out: Vec<DecisionId> = self.ids().filter(|d| other.contains(*d)).collect();
        DecisionSet::intern(&out)
    }
}

/// Inclusion order, as [`Lattice`] requires; not total.
impl PartialOrd for DecisionSet {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        use std::cmp::Ordering::*;
        if self == other {
            Some(Equal)
        } else if self.is_subset(*other) {
            Some(Less)
        } else if other.is_subset(*self) {
            Some(Greater)
        } else {
            None
        }
    }
}

impl Lattice for DecisionSet {
    fn join_mut(&mut self, other: Self) -> bool {
        let joined = self.union(other);
        if joined == *self {
            false
        } else {
            *self = joined;
            true
        }
    }

    fn meet_mut(&mut self, other: Self) -> bool {
        let met = self.intersection(other);
        if met == *self {
            false
        } else {
            *self = met;
            true
        }
    }
}

impl Default for DecisionSet {
    fn default() -> Self {
        DecisionSet::empty()
    }
}

impl fmt::Debug for DecisionSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.ids()).finish()
    }
}

impl Display for DecisionSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ds = self.decisions();
        write!(f, "{{")?;
        for (i, d) in ds.iter().enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{d}")?;
        }
        write!(f, "}}")
    }
}

/// The condition a fact holds under: in every calling context, or only under the decisions in
/// a set. It is the lattice column of `locals`, `assign_like` and `summary`, so a fact derived
/// both ways is one row, `Always`, and nothing is copied under a decision that it already holds
/// without. `Always` is above every set.
///
/// Two operations: [`Lattice::join_mut`], for one fact derived several ways (union), and
/// [`Cond::and`], for a fact composed of two (intersection, with `Always` as its identity).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cond {
    Under(DecisionSet),
    Always,
}

impl Cond {
    pub fn is_always(self) -> bool {
        self == Cond::Always
    }

    /// The set a conditional fact holds under; `None` for `Always`.
    pub fn set(self) -> Option<DecisionSet> {
        match self {
            Cond::Under(ds) => Some(ds),
            Cond::Always => None,
        }
    }

    /// The condition of a fact composed of one under `self` and one under `other`: it holds
    /// where both do. `None` when no decision is in both. A composition that needs two
    /// decisions at once is a conjunction, which a set cannot hold, so it is not derived.
    pub fn and(self, other: Cond) -> Option<Cond> {
        match (self, other) {
            (Cond::Always, c) | (c, Cond::Always) => Some(c),
            (Cond::Under(a), Cond::Under(b)) => {
                let ds = a.intersection(b);
                (!ds.is_empty()).then_some(Cond::Under(ds))
            }
        }
    }
}

impl PartialOrd for Cond {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        use std::cmp::Ordering::*;
        match (self, other) {
            (Cond::Always, Cond::Always) => Some(Equal),
            (Cond::Always, _) => Some(Greater),
            (_, Cond::Always) => Some(Less),
            (Cond::Under(a), Cond::Under(b)) => a.partial_cmp(b),
        }
    }
}

impl Lattice for Cond {
    fn join_mut(&mut self, other: Self) -> bool {
        let joined = match (*self, other) {
            (Cond::Always, _) | (_, Cond::Always) => Cond::Always,
            (Cond::Under(a), Cond::Under(b)) => Cond::Under(a.union(b)),
        };
        let changed = joined != *self;
        *self = joined;
        changed
    }

    fn meet_mut(&mut self, other: Self) -> bool {
        let met = match (*self, other) {
            (Cond::Always, c) | (c, Cond::Always) => c,
            (Cond::Under(a), Cond::Under(b)) => Cond::Under(a.intersection(b)),
        };
        let changed = met != *self;
        *self = met;
        changed
    }
}

impl Default for Cond {
    fn default() -> Self {
        Cond::Under(DecisionSet::empty())
    }
}

impl fmt::Debug for Cond {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Cond::Always => write!(f, "always"),
            Cond::Under(ds) => write!(f, "{ds:?}"),
        }
    }
}

impl Display for Cond {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Cond::Always => write!(f, "always"),
            Cond::Under(ds) => write!(f, "{ds}"),
        }
    }
}

/// Process-wide counters for the decision interners, for the debug log.
pub fn stats() -> String {
    format!(
        "decisions={} set unions={} (grew {}, union cache misses {})",
        DecisionId::count(),
        UNIONS.load(Ordering::Relaxed),
        UNIONS_GREW.load(Ordering::Relaxed),
        UNION_CACHE_MISSES.load(Ordering::Relaxed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(i: u32) -> DecisionId {
        DecisionId(i)
    }

    #[test]
    fn union_is_sorted_and_interned() {
        let a = DecisionSet::intern(&[d(1), d(3)]);
        let b = DecisionSet::intern(&[d(2), d(3), d(9)]);
        let u = a.union(b);
        assert_eq!(u.ids().collect::<Vec<_>>(), vec![d(1), d(2), d(3), d(9)]);
        assert_eq!(u, b.union(a));
        assert_eq!(a.union(a), a);
        assert_eq!(a.union(DecisionSet::empty()), a);
        assert!(a.is_subset(u) && b.is_subset(u) && !u.is_subset(a));
        assert_eq!(a.partial_cmp(&u), Some(std::cmp::Ordering::Less));
        assert_eq!(a.partial_cmp(&b), None);
        let mut x = a;
        assert!(x.join_mut(b));
        assert_eq!(x, u);
        assert!(!x.join_mut(a));
        assert_eq!(a.intersection(b).ids().collect::<Vec<_>>(), vec![d(3)]);
    }

    #[test]
    fn a_set_is_a_handle() {
        assert_eq!(size_of::<DecisionSet>(), 4);
        assert_eq!(size_of::<Option<DecisionSet>>(), 4);
        let one = DecisionSet::intern(&[d(5)]);
        assert_eq!(one.ids().collect::<Vec<_>>(), [d(5)]);
        assert_eq!(one.union(DecisionSet::intern(&[d(6)])).len(), 2);
        assert!(DecisionSet::empty().is_empty() && DecisionSet::empty().ids().next().is_none());
        assert_eq!(DecisionSet::intern(&[]), DecisionSet::empty());
        assert_eq!(
            one.intersection(DecisionSet::intern(&[d(6)])),
            DecisionSet::empty()
        );
    }

    /// Two keys that share a union-cache slot, written in turn while readers look both up: a
    /// hit must return the result stored for the key it matched, never the other's. Each key
    /// pairs the empty set with another handle, a pair `union` never caches.
    #[test]
    fn union_cache_never_returns_a_torn_entry() {
        use std::sync::atomic::AtomicBool;

        let results = [0x1111_1111u32, 0x2222_2222];
        let mut by_slot = HashMap::new();
        let keys = (EMPTY as u64 + 1..)
            .map(|b| EMPTY as u64 | b << 32)
            .find_map(|k| {
                let slot = std::ptr::from_ref(union_slot(k)) as usize;
                by_slot.insert(slot, k).map(|other| [other, k])
            })
            .unwrap();
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            for w in 0..2 {
                let stop = &stop;
                s.spawn(move || {
                    for i in 0..1_000_000 {
                        let j = (i + w) % 2;
                        union_cache_put(keys[j], results[j]);
                    }
                    stop.store(true, Ordering::Relaxed);
                });
            }
            for _ in 0..2 {
                let stop = &stop;
                s.spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        for (j, &key) in keys.iter().enumerate() {
                            if let Some(r) = union_cache_get(key) {
                                assert_eq!(r, results[j], "key {j}: torn entry");
                            }
                        }
                    }
                });
            }
        });
    }
}
