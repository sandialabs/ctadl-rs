//! The parallel twin of [`super::locals_trie`], for `ascent_par!`.
//!
//! [`super::locals_trie`] holds `locals` in one shared store: a forward map `(F,V) -> {(P,M,Fp)}`
//! whose groups are [`PathGroup`]s. Every logical index is a lightweight *view* over that store.
//! This module keeps all of that and changes exactly one thing: the outer map becomes a `DashMap`,
//! so many rayon threads can insert at once.
//!
//! The groups stay [`PathGroup`]s, so the whole reason `locals_trie` exists survives: 24 B
//! packed leaves, one allocation per small group, and promotion above
//! [`SMALL_THRESHOLD`](super::hybrid_set::SMALL_THRESHOLD) that keeps the delta->total merge at
//! O(delta). `DashMap`'s own overhead is
//! per *shard* (`shards_count()` ~ 4x cores), which is nothing against a store measured in
//! gigabytes.
//!
//! ## What parallel Ascent asks for
//!
//! Ascent's parallel codegen runs each fixpoint iteration in three phases:
//!
//! 1. **Freeze.** `total` and `delta` (the ind_common *and* every index marker field) are
//!    `freeze()`d. A frozen store is a `dashmap::ReadOnlyView`, which hands out plain `&V`
//!    references, so reads need no locks at all.
//! 2. **Evaluate.** Rules run on rayon threads. They read frozen `total`/`delta` and write only
//!    to `new`, through `CRelFullIndexWrite::insert_if_not_present(&self, ..)` — a *shared*
//!    reference. The physical relation is pushed through `&self` too, returning the row index.
//! 3. **Unfreeze and merge.** Everything is `unfreeze()`d and `RelIndexMerge` runs
//!    single-threaded on `&mut`.
//!
//! The simplification that makes this store easy: during evaluation **`new` is only written and
//! `total`/`delta` are only read**. No store is concurrently read and written. So the only
//! concurrency to get right is "many threads inserting into `new`".
//!
//! ## Reads are frozen; writes take one shard lock
//!
//! A concurrent insert takes the `DashMap` entry for `(f, v)` — one shard write lock — and
//! inserts the leaf into that group's [`PathGroup`] under it. The lock makes the winner unique,
//! so exactly one thread sees `true`, pushes the physical row, and sets `changed`. That
//! uniqueness is what keeps semi-naive evaluation and the physical row count correct.
//!
//! Correctness note, same as the serial module: the *only* real `RelIndexMerge` lives on the
//! ind_common ([`CLocalsIndCommon`]). Every index write target has a no-op merge, so nothing is
//! merged twice per iteration.
//!
//! ## Parallel iterators
//!
//! Rules parallelize over their first clauses, which read through `CRelIndexRead::c_index_get`
//! and `CRelIndexReadAll::c_iter_all`. Those must return `ParallelIterator`s. Whole-store
//! iteration ([`CAllRowsParIter`] and friends) splits over `DashMap`'s shards via ascent's
//! `DashMapViewParIter`, which is where the real scaling has to come from. A *keyed* probe
//! (`0_1`, `0_1_2`) instead collects its matches into a [`CollectedParIter`]: the median group
//! holds one leaf, and the allocation only happens when a keyed clause drives a parallel loop. A native `PathGroup` par-iterator would remove those collects; do
//! that only if a profile asks for it.

use std::hash::{BuildHasherDefault, Hash};
use std::marker::PhantomData;
use std::ops::Index;
use std::sync::atomic::{AtomicUsize, Ordering};

use ascent::dashmap::{DashMap, ReadOnlyView};
use ascent::internal::{
    CRelFullIndexWrite, CRelIndexRead, CRelIndexReadAll, CRelIndexWrite, DashMapViewParIter,
    Freezable, RelFullIndexRead, RelFullIndexWrite, RelIndexMerge, RelIndexRead, RelIndexReadAll,
    RelIndexWrite, ToRelIndex, shards_count,
};
use ascent::rayon::iter::plumbing::UnindexedConsumer;
use ascent::rayon::iter::{IntoParallelIterator, ParallelIterator};
use ascent_base::util::update;
use rustc_hash::FxHasher;

use super::locals_trie::{DynIter, HeapReport, hb_bytes};
use super::path_group::PathGroup;

/// The store keys are trusted ids derived from the program, so we hash them with the fast,
/// deterministic `FxHasher` rather than the DoS-resistant SipHash the std collections use. This is
/// the same hasher ascent's own concurrent indices use, so shard counts line up.
pub type Hasher = BuildHasherDefault<FxHasher>;
/// The leaves of one `(F,V)` group. See [`super::locals_trie`] for why this is a [`PathGroup`].
type Group<P, M, Fp> = PathGroup<P, M, Fp>;

// ---------------------------------------------------------------------------
// A freezable concurrent map.
// ---------------------------------------------------------------------------

/// A `DashMap` that can be turned into a lock-free read-only snapshot and back.
///
/// This is ascent's `CRelFullIndex` pattern, factored out so both concurrent stores in this crate
/// can use it. Frozen is the read state: `ReadOnlyView` hands out `&V` with no guard, which is
/// what lets a rule hold a reference into a group while iterating it. Unfrozen is the write state.
/// Both conversions are O(shards), not O(entries).
pub enum CMap<K, V> {
    Unfrozen(DashMap<K, V, Hasher>),
    Frozen(ReadOnlyView<K, V, Hasher>),
}

impl<K: Clone + Eq + Hash, V> Default for CMap<K, V> {
    fn default() -> Self {
        // Match ascent's shard count so that our stores shard exactly like its own concurrent
        // indices, and so the count does not depend on how many threads happen to be alive.
        Self::Unfrozen(DashMap::with_hasher_and_shard_amount(
            Hasher::default(),
            shards_count(),
        ))
    }
}

impl<K: Clone + Eq + Hash, V: Clone> Clone for CMap<K, V> {
    fn clone(&self) -> Self {
        match self {
            CMap::Unfrozen(dm) => CMap::Unfrozen(dm.clone()),
            CMap::Frozen(v) => CMap::Frozen(v.clone()),
        }
    }
}

/// Total entry count extrapolated from the first few of `shards` shards, where `shard_len(i)`
/// gives shard `i`'s entry count. Shards are hashed independently and uniformly, so a small
/// sample tracks the whole map closely enough for a join-ordering decision.
#[inline]
fn extrapolate(shards: usize, shard_len: impl Fn(usize) -> usize) -> usize {
    const SAMPLE: usize = 4;
    let n = shards.min(SAMPLE);
    if n == 0 {
        return 0;
    }
    (0..n).map(shard_len).sum::<usize>() * shards / n
}

impl<K: Clone + Eq + Hash, V> CMap<K, V> {
    #[inline]
    pub fn freeze(&mut self) {
        update(self, |this| match this {
            CMap::Unfrozen(dm) => CMap::Frozen(dm.into_read_only()),
            CMap::Frozen(_) => this,
        })
    }

    #[inline]
    pub fn unfreeze(&mut self) {
        update(self, |this| match this {
            CMap::Frozen(v) => CMap::Unfrozen(v.into_inner()),
            CMap::Unfrozen(_) => this,
        })
    }

    #[inline]
    pub fn frozen(&self) -> &ReadOnlyView<K, V, Hasher> {
        match self {
            CMap::Frozen(v) => v,
            CMap::Unfrozen(_) => panic!("CMap::frozen() on an unfrozen map"),
        }
    }

    #[inline]
    pub fn unfrozen(&self) -> &DashMap<K, V, Hasher> {
        match self {
            CMap::Unfrozen(dm) => dm,
            CMap::Frozen(_) => panic!("CMap::unfrozen() on a frozen map"),
        }
    }

    #[inline]
    pub fn unfrozen_mut(&mut self) -> &mut DashMap<K, V, Hasher> {
        match self {
            CMap::Unfrozen(dm) => dm,
            CMap::Frozen(_) => panic!("CMap::unfrozen_mut() on a frozen map"),
        }
    }

    /// Number of entries, in either state.
    #[inline]
    pub fn len(&self) -> usize {
        match self {
            CMap::Unfrozen(dm) => dm.len(),
            CMap::Frozen(v) => v.len(),
        }
    }

    /// Applies `f` to `k`'s value, in either state. Takes `k`'s shard read lock when unfrozen.
    #[inline]
    pub fn get_with<R>(&self, k: &K, f: impl FnOnce(&V) -> R) -> Option<R> {
        match self {
            CMap::Frozen(v) => v.get(k).map(f),
            CMap::Unfrozen(dm) => dm.get(k).map(|e| f(e.value())),
        }
    }

    /// Visits every entry, in either state. Takes each shard's read lock in turn when unfrozen.
    pub fn for_each(&self, mut f: impl FnMut(&K, &V)) {
        match self {
            CMap::Unfrozen(dm) => dm.iter().for_each(|e| f(e.key(), e.value())),
            CMap::Frozen(v) => v.iter().for_each(|(k, val)| f(k, val)),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Approximate entry count, from a sample of the shards.
    ///
    /// This is what the views report as `len_estimate`, which Ascent calls to order the two sides
    /// of a reorderable join — and calls from inside the outer loop, so it must not cost
    /// `shards_count()` lock acquisitions each time. Ascent's own `CRelIndex` samples four shards
    /// for the same reason.
    #[inline]
    pub fn len_estimate(&self) -> usize {
        match self {
            CMap::Frozen(v) => {
                let shards = v.shards();
                extrapolate(shards.len(), |i| shards[i].read().len())
            }
            CMap::Unfrozen(dm) => {
                let shards = dm.shards();
                extrapolate(shards.len(), |i| shards[i].read().len())
            }
        }
    }

    /// Estimated heap bytes of the shard hash tables, for an entry `elem` bytes wide.
    ///
    /// A `DashMap` is an array of independent hashbrown tables, and each one rounds its bucket
    /// count up on its own, so the whole map's bytes are the sum over shards rather than
    /// [`hb_bytes`] of a single capacity. Reading a shard's capacity takes its lock; this runs
    /// after the fixpoint, single-threaded.
    pub fn table_bytes(&self, elem: usize) -> usize {
        match self {
            CMap::Unfrozen(dm) => dm
                .shards()
                .iter()
                .map(|s| hb_bytes(s.read().capacity(), elem))
                .sum(),
            CMap::Frozen(v) => v
                .shards()
                .iter()
                .map(|s| hb_bytes(s.read().capacity(), elem))
                .sum(),
        }
    }
}

// ---------------------------------------------------------------------------
// Physical `rel!` storage.
// ---------------------------------------------------------------------------

/// The parallel [`super::locals_trie::CountingVec`]: it stores no tuples, only the row count.
///
/// Parallel codegen pushes through `&self` and uses the returned index as the synthetic row
/// index, so the counter is an `AtomicUsize` and `push` is one `fetch_add`. All the data lives in
/// the shared store; `prog.locals.len()` is the only thing that reads this after a run.
pub struct CCountingVec<T> {
    len: AtomicUsize,
    _p: PhantomData<T>,
}
impl<T> Default for CCountingVec<T> {
    fn default() -> Self {
        Self {
            len: AtomicUsize::new(0),
            _p: PhantomData,
        }
    }
}
impl<T> CCountingVec<T> {
    /// Count one row and return its index. Ascent calls this exactly once per newly inserted row.
    #[inline(always)]
    pub fn push(&self, _v: T) -> usize {
        self.len.fetch_add(1, Ordering::Relaxed)
    }
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.len.load(Ordering::Relaxed)
    }
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    #[inline(always)]
    pub fn iter(&self) -> std::iter::Empty<&T> {
        std::iter::empty()
    }
}
impl<T> Index<usize> for CCountingVec<T> {
    type Output = T;
    fn index(&self, _index: usize) -> &T {
        panic!("c_locals_trie::CCountingVec stores no tuples")
    }
}

// ---------------------------------------------------------------------------
// The shared store, which is Ascent's `ind_common`.
// ---------------------------------------------------------------------------

/// The concurrent `locals` store. See the module docs.
pub struct CLocalsIndCommon<F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    /// Forward map: `(F,V)` -> the set of `(P, M, Fp)` leaves for that group. It serves the
    /// `none`, `0_1`, `0_1_2`, and existence views.
    pub(crate) fwd: CMap<(F, V), Group<P, M, Fp>>,
    /// Row count. Bumped once per winning insert, so it stays exact under concurrency.
    len: AtomicUsize,
}

impl<F, V, P, M, Fp> Default for CLocalsIndCommon<F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    fn default() -> Self {
        Self {
            fwd: CMap::default(),
            len: AtomicUsize::new(0),
        }
    }
}

impl<F, V, P, M, Fp> Clone for CLocalsIndCommon<F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    fn clone(&self) -> Self {
        Self {
            fwd: self.fwd.clone(),
            len: AtomicUsize::new(self.len()),
        }
    }
}

impl<F, V, P, M, Fp> Freezable for CLocalsIndCommon<F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    fn freeze(&mut self) {
        self.fwd.freeze();
    }
    fn unfreeze(&mut self) {
        self.fwd.unfreeze();
    }
}

impl<F, V, P, M, Fp> CLocalsIndCommon<F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    #[inline]
    pub fn len(&self) -> usize {
        self.len.load(Ordering::Relaxed)
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Visits every row.
    pub fn for_each_row(&self, mut f: impl FnMut((&F, &V, &P, &M, &Fp))) {
        self.fwd.for_each(|(fk, v), group| {
            for (p, m, fp) in group.iter() {
                f((fk, v, p, m, fp));
            }
        });
    }

    /// Existence probe, in either freeze state. Takes the `(f, v)` shard read lock when unfrozen.
    #[inline]
    pub(crate) fn contains(&self, f: &F, v: &V, p: &P, m: &M, fp: &Fp) -> bool {
        self.fwd
            .get_with(&(f.clone(), v.clone()), |group| group.contains(p, m, fp))
            .unwrap_or(false)
    }

    /// Insert a full tuple through a **shared** reference. Returns true if it was new to *this*
    /// store, and true for exactly one caller when several race on the same tuple.
    ///
    /// The `(f, v)` entry is one shard write lock, held across the group insert (including a
    /// possible promotion). That lock is the store's contention point: the pessimal shape is
    /// many threads hitting one huge group.
    pub(crate) fn c_insert(&self, key: &(F, V, P, M, Fp)) -> bool {
        let (f, v, p, m, fp) = key;
        let added = self
            .fwd
            .unfrozen()
            .entry((f.clone(), v.clone()))
            .or_default()
            .insert((p.clone(), m.clone(), fp.clone()));
        if added {
            self.len.fetch_add(1, Ordering::Relaxed);
        }
        added
    }

    /// Merge `from` into `self`, taking the union. This is the delta->total move, and Ascent runs
    /// it single-threaded on `&mut` with both sides unfrozen.
    ///
    /// Reusing [`PathGroup::merge`] keeps the merge O(delta) rather than O(accumulated total),
    /// which is the whole point of promoting large groups.
    pub(crate) fn absorb(&mut self, from: &mut Self) {
        use ascent::dashmap::mapref::entry::Entry;
        let mut added = 0usize;
        {
            // Single-threaded here, so `entry()` on `&DashMap` cannot deadlock against anyone.
            let fwd = self.fwd.unfrozen();
            // Drain `from`'s shard tables in place. Draining rather than replacing the whole map
            // matters: `from` becomes the next `new` store, and a fresh `DashMap` would allocate a
            // whole shard array (`shards_count()` locked tables) on *every* fixpoint iteration.
            // Groups move out of the drain, so no group is ever cloned.
            for shard in from.fwd.unfrozen_mut().shards_mut() {
                for ((f, v), group) in shard.get_mut().drain() {
                    let group = group.into_inner();
                    match fwd.entry((f, v)) {
                        Entry::Occupied(mut occ) => added += occ.get_mut().merge(group),
                        Entry::Vacant(vac) => {
                            added += group.len();
                            vac.insert(group);
                        }
                    }
                }
            }
        }
        *self.len.get_mut() += added;
        *from.len.get_mut() = 0;
    }

    /// Estimated heap bytes, broken down per structure. Same report as the serial store, with the
    /// outer-map figures summed over `DashMap`'s shard tables (see [`CMap::table_bytes`]).
    ///
    /// Runs in either freeze state, and takes one pass, O(rows).
    pub fn heap_report(&self) -> HeapReport {
        let sz_outer = std::mem::size_of::<((F, V), Group<P, M, Fp>)>();
        let sz_leaf = std::mem::size_of::<(P, M, Fp)>();

        let mut r = HeapReport {
            rows: self.len(),
            fv_groups: self.fwd.len(),
            p_entries: 0,
            leaf_elems: 0,
            fwd_bytes: self.fwd.table_bytes(sz_outer),
            elem_sizes: (sz_outer, sz_leaf),
            max_group: 0,
            large_groups: 0,
            group_hist: Vec::new(),
        };
        let mut visit_group = |group: &Group<P, M, Fp>| {
            r.leaf_elems += group.len();
            r.max_group = r.max_group.max(group.len());
            let bucket = usize::BITS as usize - 1 - group.len().max(1).leading_zeros() as usize;
            if r.group_hist.len() <= bucket {
                r.group_hist.resize(bucket + 1, 0);
            }
            r.group_hist[bucket] += 1;
            if group.is_large() {
                r.large_groups += 1;
            }
            r.fwd_bytes += group.heap_bytes();
            r.p_entries += group.num_paths();
        };
        match &self.fwd {
            CMap::Frozen(v) => v.iter().for_each(|(_, group)| visit_group(group)),
            CMap::Unfrozen(dm) => dm.iter().for_each(|e| visit_group(e.value())),
        }
        r
    }
}

// The one real merge lives here, on the ind_common.
impl<F, V, P, M, Fp> RelIndexMerge for CLocalsIndCommon<F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    fn move_index_contents(from: &mut Self, to: &mut Self) {
        to.absorb(from);
    }
    // We take the default `merge_delta_to_total_new_to_delta`: move delta into total, then swap
    // new and delta.
}

// ---------------------------------------------------------------------------
// Parallel iterator adaptors.
// ---------------------------------------------------------------------------

/// A `Vec` of already-collected items, exposed as a `ParallelIterator`.
///
/// This is how the *keyed* probes return their matches. A group is a `PathGroup`, which has no
/// native parallel iterator, and rayon needs a nameable `ParallelIterator + Clone` type. Since the
/// median group holds one leaf, collecting is cheap; and it only ever happens when a keyed clause
/// drives a parallel loop, which is rare.
pub struct CollectedParIter<T>(pub(crate) Vec<T>);

impl<T: Clone> Clone for CollectedParIter<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: Send> ParallelIterator for CollectedParIter<T> {
    type Item = T;
    fn drive_unindexed<C>(self, consumer: C) -> C::Result
    where
        C: UnindexedConsumer<Self::Item>,
    {
        self.0.into_par_iter().drive_unindexed(consumer)
    }
    fn opt_len(&self) -> Option<usize> {
        Some(self.0.len())
    }
}

/// Every row of the store, as `(&F, &V, &P, &M, &Fp)`.
///
/// Splitting happens over `DashMap`'s shards (ascent's `DashMapViewParIter`); within a shard entry
/// the group is walked serially with `flat_map_iter`, which does not require the inner iterator to
/// be `Send`. That is the granularity that matters: there are many more groups than threads.
pub struct CAllRowsParIter<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
{
    fwd: &'a ReadOnlyView<(F, V), Group<P, M, Fp>, Hasher>,
}

impl<F, V, P, M, Fp> Clone for CAllRowsParIter<'_, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
{
    fn clone(&self) -> Self {
        Self { fwd: self.fwd }
    }
}

impl<'a, F, V, P, M, Fp> ParallelIterator for CAllRowsParIter<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash + Send + Sync,
    V: Clone + Eq + Hash + Send + Sync,
    P: Clone + Eq + Hash + Send + Sync,
    M: Clone + Eq + Hash + Send + Sync,
    Fp: Clone + Eq + Hash + Send + Sync,
{
    type Item = (&'a F, &'a V, &'a P, &'a M, &'a Fp);

    fn drive_unindexed<C>(self, consumer: C) -> C::Result
    where
        C: UnindexedConsumer<Self::Item>,
    {
        DashMapViewParIter::new(self.fwd)
            .flat_map_iter(|((f, v), group)| group.iter().map(move |(p, m, fp)| (f, v, p, m, fp)))
            .drive_unindexed(consumer)
    }
}

/// `iter_all` over the full existence index: every row keyed by itself.
pub struct CFullAllParIter<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
{
    fwd: &'a ReadOnlyView<(F, V), Group<P, M, Fp>, Hasher>,
}

impl<'a, F, V, P, M, Fp> ParallelIterator for CFullAllParIter<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash + Send + Sync,
    V: Clone + Eq + Hash + Send + Sync,
    P: Clone + Eq + Hash + Send + Sync,
    M: Clone + Eq + Hash + Send + Sync,
    Fp: Clone + Eq + Hash + Send + Sync,
{
    type Item = (
        (&'a F, &'a V, &'a P, &'a M, &'a Fp),
        ascent::rayon::iter::Once<&'a ()>,
    );

    fn drive_unindexed<C>(self, consumer: C) -> C::Result
    where
        C: UnindexedConsumer<Self::Item>,
    {
        DashMapViewParIter::new(self.fwd)
            .flat_map_iter(|((f, v), group)| {
                group
                    .iter()
                    .map(move |(p, m, fp)| ((f, v, p, m, fp), ascent::rayon::iter::once(&())))
            })
            .drive_unindexed(consumer)
    }
}

/// `iter_all` over `0_1`: one key per `(F,V)` group, with that group's leaves.
pub struct CView01AllParIter<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
{
    fwd: &'a ReadOnlyView<(F, V), Group<P, M, Fp>, Hasher>,
}

impl<'a, F, V, P, M, Fp> ParallelIterator for CView01AllParIter<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash + Send + Sync,
    V: Clone + Eq + Hash + Send + Sync,
    P: Clone + Eq + Hash + Send + Sync,
    M: Clone + Eq + Hash + Send + Sync,
    Fp: Clone + Eq + Hash + Send + Sync,
{
    type Item = ((&'a F, &'a V), CollectedParIter<(&'a P, &'a M, &'a Fp)>);

    fn drive_unindexed<C>(self, consumer: C) -> C::Result
    where
        C: UnindexedConsumer<Self::Item>,
    {
        DashMapViewParIter::new(self.fwd)
            .map(|((f, v), group)| ((f, v), CollectedParIter(group.iter().collect())))
            .drive_unindexed(consumer)
    }
}

/// `iter_all` over `0_1_2`: one key per distinct `(F,V,P)`.
///
/// Groups are unordered, so the leaves carrying one `P` have to be bucketed rather than sliced off
/// as a run. Not a hot path: the rules point-probe `0_1_2`.
pub struct CView012AllParIter<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
{
    fwd: &'a ReadOnlyView<(F, V), Group<P, M, Fp>, Hasher>,
}

impl<'a, F, V, P, M, Fp> ParallelIterator for CView012AllParIter<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash + Send + Sync,
    V: Clone + Eq + Hash + Send + Sync,
    P: Clone + Eq + Hash + Send + Sync,
    M: Clone + Eq + Hash + Send + Sync,
    Fp: Clone + Eq + Hash + Send + Sync,
{
    type Item = ((&'a F, &'a V, &'a P), CollectedParIter<(&'a M, &'a Fp)>);

    fn drive_unindexed<C>(self, consumer: C) -> C::Result
    where
        C: UnindexedConsumer<Self::Item>,
    {
        DashMapViewParIter::new(self.fwd)
            .flat_map_iter(|((f, v), group)| {
                let mut byp: hashbrown::HashMap<&P, Vec<(&M, &Fp)>, Hasher> =
                    hashbrown::HashMap::default();
                for (p, m, fp) in group.iter() {
                    byp.entry(p).or_default().push((m, fp));
                }
                byp.into_iter()
                    .map(move |(p, mfs)| ((f, v, p), CollectedParIter(mfs)))
            })
            .drive_unindexed(consumer)
    }
}

// ---------------------------------------------------------------------------
// Read views and their `ToRelIndex` markers.
//
// Under the blanket `ToRelIndex0` impl, `to_c_rel_index_write` hands back whatever `to_rel_index`
// returns. So the concurrent write traits live on the *views*: `CViewFull` is the one real writer,
// and the rest are no-ops. Every marker also needs `Freezable`, because codegen freezes the marker
// fields alongside the store.
// ---------------------------------------------------------------------------

/// Defines a zero-sized `ToRelIndex` marker over the concrete `CLocalsIndCommon` store. The read
/// view doubles as the write target, as it does in `ascent-byods-rels`' own parallel eqrel.
macro_rules! marker {
    ($to:ident, $view:ident) => {
        pub struct $to<F, V, P, M, Fp>(PhantomData<(F, V, P, M, Fp)>);
        impl<F, V, P, M, Fp> Default for $to<F, V, P, M, Fp> {
            fn default() -> Self {
                Self(PhantomData)
            }
        }
        impl<F, V, P, M, Fp> Freezable for $to<F, V, P, M, Fp> {}
        impl<F, V, P, M, Fp> ToRelIndex<CLocalsIndCommon<F, V, P, M, Fp>> for $to<F, V, P, M, Fp>
        where
            F: Clone + Eq + Hash,
            V: Clone + Eq + Hash,
            P: Clone + Eq + Hash,
            M: Clone + Eq + Hash,
            Fp: Clone + Eq + Hash,
        {
            type RelIndex<'a>
                = $view<'a, F, V, P, M, Fp>
            where
                Self: 'a,
                CLocalsIndCommon<F, V, P, M, Fp>: 'a;
            #[inline]
            fn to_rel_index<'a>(
                &'a self,
                rel: &'a CLocalsIndCommon<F, V, P, M, Fp>,
            ) -> Self::RelIndex<'a> {
                $view(rel)
            }
            type RelIndexWrite<'a>
                = $view<'a, F, V, P, M, Fp>
            where
                Self: 'a,
                CLocalsIndCommon<F, V, P, M, Fp>: 'a;
            #[inline]
            fn to_rel_index_write<'a>(
                &'a mut self,
                rel: &'a mut CLocalsIndCommon<F, V, P, M, Fp>,
            ) -> Self::RelIndexWrite<'a> {
                $view(rel)
            }
        }

        pub struct $view<'a, F, V, P, M, Fp>(&'a CLocalsIndCommon<F, V, P, M, Fp>)
        where
            F: Clone + Eq + Hash,
            V: Clone + Eq + Hash,
            P: Clone + Eq + Hash,
            M: Clone + Eq + Hash,
            Fp: Clone + Eq + Hash;

        // The real merge lives on the ind_common; a write target must never merge again, or
        // semi-naive evaluation sees each row twice. See the module docs.
        impl<F, V, P, M, Fp> RelIndexMerge for $view<'_, F, V, P, M, Fp>
        where
            F: Clone + Eq + Hash,
            V: Clone + Eq + Hash,
            P: Clone + Eq + Hash,
            M: Clone + Eq + Hash,
            Fp: Clone + Eq + Hash,
        {
            #[inline(always)]
            fn move_index_contents(_from: &mut Self, _to: &mut Self) {}
            #[inline(always)]
            fn merge_delta_to_total_new_to_delta(
                _new: &mut Self,
                _delta: &mut Self,
                _total: &mut Self,
            ) {
            }
        }
    };
}

/// A view index that holds no data of its own: the row is already in the shared store, put there
/// by the full index. Both write traits are no-ops.
macro_rules! noop_writes {
    ($view:ident, $key:ty, $val:ty) => {
        impl<F, V, P, M, Fp> RelIndexWrite for $view<'_, F, V, P, M, Fp>
        where
            F: Clone + Eq + Hash,
            V: Clone + Eq + Hash,
            P: Clone + Eq + Hash,
            M: Clone + Eq + Hash,
            Fp: Clone + Eq + Hash,
        {
            type Key = $key;
            type Value = $val;
            #[inline(always)]
            fn index_insert(&mut self, _key: Self::Key, _value: Self::Value) {}
        }
        impl<F, V, P, M, Fp> CRelIndexWrite for $view<'_, F, V, P, M, Fp>
        where
            F: Clone + Eq + Hash,
            V: Clone + Eq + Hash,
            P: Clone + Eq + Hash,
            M: Clone + Eq + Hash,
            Fp: Clone + Eq + Hash,
        {
            type Key = $key;
            type Value = $val;
            #[inline(always)]
            fn index_insert(&self, _key: Self::Key, _value: Self::Value) {}
        }
    };
}

marker!(CToNone, CViewNone);
marker!(CTo01, CView01);
marker!(CTo012, CView012);
marker!(CToFull, CViewFull);

noop_writes!(CViewNone, (), (F, V, P, M, Fp));
noop_writes!(CView01, (F, V), (P, M, Fp));
noop_writes!(CView012, (F, V, P), (M, Fp));

// ---- none: () -> (F,V,P,M,Fp) ---------------------------------------------
impl<'a, F, V, P, M, Fp> RelIndexRead<'a> for CViewNone<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = ();
    type Value = (&'a F, &'a V, &'a P, &'a M, &'a Fp);
    type IteratorType = DynIter<'a, Self::Value>;
    #[inline]
    fn index_get(&'a self, _key: &()) -> Option<Self::IteratorType> {
        let fwd = self.0.fwd.frozen();
        Some(DynIter::new(move || {
            fwd.iter()
                .flat_map(|((f, v), group)| group.iter().map(move |(p, m, fp)| (f, v, p, m, fp)))
        }))
    }
    #[inline]
    fn len_estimate(&self) -> usize {
        1
    }
    #[inline]
    fn is_empty(&'a self) -> bool {
        self.0.fwd.is_empty()
    }
}
impl<'a, F, V, P, M, Fp> RelIndexReadAll<'a> for CViewNone<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = ();
    type Value = (&'a F, &'a V, &'a P, &'a M, &'a Fp);
    type ValueIteratorType = DynIter<'a, Self::Value>;
    type AllIteratorType = std::iter::Once<((), Self::ValueIteratorType)>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        std::iter::once(((), RelIndexRead::index_get(self, &()).unwrap()))
    }
}
impl<'a, F, V, P, M, Fp> CRelIndexRead<'a> for CViewNone<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash + Send + Sync,
    V: Clone + Eq + Hash + Send + Sync,
    P: Clone + Eq + Hash + Send + Sync,
    M: Clone + Eq + Hash + Send + Sync,
    Fp: Clone + Eq + Hash + Send + Sync,
{
    type Key = ();
    type Value = (&'a F, &'a V, &'a P, &'a M, &'a Fp);
    type IteratorType = CAllRowsParIter<'a, F, V, P, M, Fp>;
    #[inline]
    fn c_index_get(&'a self, _key: &()) -> Option<Self::IteratorType> {
        Some(CAllRowsParIter {
            fwd: self.0.fwd.frozen(),
        })
    }
}
impl<'a, F, V, P, M, Fp> CRelIndexReadAll<'a> for CViewNone<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash + Send + Sync,
    V: Clone + Eq + Hash + Send + Sync,
    P: Clone + Eq + Hash + Send + Sync,
    M: Clone + Eq + Hash + Send + Sync,
    Fp: Clone + Eq + Hash + Send + Sync,
{
    type Key = ();
    type Value = (&'a F, &'a V, &'a P, &'a M, &'a Fp);
    type ValueIteratorType = CAllRowsParIter<'a, F, V, P, M, Fp>;
    type AllIteratorType = ascent::rayon::iter::Once<((), Self::ValueIteratorType)>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        ascent::rayon::iter::once((
            (),
            CAllRowsParIter {
                fwd: self.0.fwd.frozen(),
            },
        ))
    }
}

// ---- 0_1: (F,V) -> (P,M,Fp) -----------------------------------------------
impl<'a, F, V, P, M, Fp> RelIndexRead<'a> for CView01<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = (F, V);
    type Value = (&'a P, &'a M, &'a Fp);
    type IteratorType = DynIter<'a, Self::Value>;
    #[inline]
    fn index_get(&'a self, key: &(F, V)) -> Option<Self::IteratorType> {
        let group = self.0.fwd.frozen().get(key)?;
        Some(DynIter::new(move || group.iter()))
    }
    #[inline]
    fn len_estimate(&self) -> usize {
        self.0.fwd.len_estimate()
    }
}
impl<'a, F, V, P, M, Fp> RelIndexReadAll<'a> for CView01<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = (&'a F, &'a V);
    type Value = (&'a P, &'a M, &'a Fp);
    type ValueIteratorType = DynIter<'a, Self::Value>;
    type AllIteratorType = Box<dyn Iterator<Item = (Self::Key, Self::ValueIteratorType)> + 'a>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        Box::new(self.0.fwd.frozen().iter().map(|((f, v), group)| {
            let it = DynIter::new(move || group.iter());
            ((f, v), it)
        }))
    }
}
impl<'a, F, V, P, M, Fp> CRelIndexRead<'a> for CView01<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash + Send + Sync,
    V: Clone + Eq + Hash + Send + Sync,
    P: Clone + Eq + Hash + Send + Sync,
    M: Clone + Eq + Hash + Send + Sync,
    Fp: Clone + Eq + Hash + Send + Sync,
{
    type Key = (F, V);
    type Value = (&'a P, &'a M, &'a Fp);
    type IteratorType = CollectedParIter<Self::Value>;
    #[inline]
    fn c_index_get(&'a self, key: &(F, V)) -> Option<Self::IteratorType> {
        let group = self.0.fwd.frozen().get(key)?;
        Some(CollectedParIter(group.iter().collect()))
    }
}
impl<'a, F, V, P, M, Fp> CRelIndexReadAll<'a> for CView01<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash + Send + Sync,
    V: Clone + Eq + Hash + Send + Sync,
    P: Clone + Eq + Hash + Send + Sync,
    M: Clone + Eq + Hash + Send + Sync,
    Fp: Clone + Eq + Hash + Send + Sync,
{
    type Key = (&'a F, &'a V);
    type Value = (&'a P, &'a M, &'a Fp);
    type ValueIteratorType = CollectedParIter<Self::Value>;
    type AllIteratorType = CView01AllParIter<'a, F, V, P, M, Fp>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        CView01AllParIter {
            fwd: self.0.fwd.frozen(),
        }
    }
}

// ---- 0_1_2: (F,V,P) -> (M,Fp) ---------------------------------------------
impl<'a, F, V, P, M, Fp> RelIndexRead<'a> for CView012<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = (F, V, P);
    type Value = (&'a M, &'a Fp);
    type IteratorType = super::path_group::Get<'a, P, M, Fp>;
    #[inline]
    fn index_get(&'a self, key: &(F, V, P)) -> Option<Self::IteratorType> {
        let group = self.0.fwd.frozen().get(&(key.0.clone(), key.1.clone()))?;
        // `PathGroup::get` answers `None` for a `P` the group does not hold, which cuts the
        // caller's whole join. On a large group the probe is one hash lookup.
        group.get(&key.2)
    }
    #[inline]
    fn len_estimate(&self) -> usize {
        self.0.fwd.len_estimate()
    }
}
impl<'a, F, V, P, M, Fp> RelIndexReadAll<'a> for CView012<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = (&'a F, &'a V, &'a P);
    type Value = (&'a M, &'a Fp);
    type ValueIteratorType = DynIter<'a, Self::Value>;
    type AllIteratorType = Box<dyn Iterator<Item = (Self::Key, Self::ValueIteratorType)> + 'a>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        Box::new(self.0.fwd.frozen().iter().flat_map(|((f, v), group)| {
            let mut byp: hashbrown::HashMap<&'a P, Vec<(&'a M, &'a Fp)>, Hasher> =
                hashbrown::HashMap::default();
            for (p, m, fp) in group.iter() {
                byp.entry(p).or_default().push((m, fp));
            }
            byp.into_iter().map(move |(p, mfs)| {
                let it = DynIter::new(move || mfs.clone().into_iter());
                ((f, v, p), it)
            })
        }))
    }
}
impl<'a, F, V, P, M, Fp> CRelIndexRead<'a> for CView012<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash + Send + Sync,
    V: Clone + Eq + Hash + Send + Sync,
    P: Clone + Eq + Hash + Send + Sync,
    M: Clone + Eq + Hash + Send + Sync,
    Fp: Clone + Eq + Hash + Send + Sync,
{
    type Key = (F, V, P);
    type Value = (&'a M, &'a Fp);
    type IteratorType = CollectedParIter<Self::Value>;
    #[inline]
    fn c_index_get(&'a self, key: &(F, V, P)) -> Option<Self::IteratorType> {
        let group = self.0.fwd.frozen().get(&(key.0.clone(), key.1.clone()))?;
        let matches: Vec<_> = group.get(&key.2)?.collect();
        // A miss must be `None`, not an empty iterator: `None` cuts the caller's join.
        if matches.is_empty() {
            return None;
        }
        Some(CollectedParIter(matches))
    }
}
impl<'a, F, V, P, M, Fp> CRelIndexReadAll<'a> for CView012<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash + Send + Sync,
    V: Clone + Eq + Hash + Send + Sync,
    P: Clone + Eq + Hash + Send + Sync,
    M: Clone + Eq + Hash + Send + Sync,
    Fp: Clone + Eq + Hash + Send + Sync,
{
    type Key = (&'a F, &'a V, &'a P);
    type Value = (&'a M, &'a Fp);
    type ValueIteratorType = CollectedParIter<Self::Value>;
    type AllIteratorType = CView012AllParIter<'a, F, V, P, M, Fp>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        CView012AllParIter {
            fwd: self.0.fwd.frozen(),
        }
    }
}

// ---- full 0_1_2_3_4: existence and the one real writer ---------------------
impl<'a, F, V, P, M, Fp> RelFullIndexRead<'a> for CViewFull<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = (F, V, P, M, Fp);
    #[inline]
    fn contains_key(&'a self, key: &Self::Key) -> bool {
        self.0.contains(&key.0, &key.1, &key.2, &key.3, &key.4)
    }
}
impl<'a, F, V, P, M, Fp> RelIndexRead<'a> for CViewFull<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = (F, V, P, M, Fp);
    type Value = &'a ();
    type IteratorType = std::iter::Once<&'a ()>;
    #[inline]
    fn index_get(&'a self, key: &Self::Key) -> Option<Self::IteratorType> {
        self.0
            .contains(&key.0, &key.1, &key.2, &key.3, &key.4)
            .then(|| std::iter::once(&()))
    }
    #[inline]
    fn len_estimate(&self) -> usize {
        self.0.len()
    }
}
impl<'a, F, V, P, M, Fp> RelIndexReadAll<'a> for CViewFull<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = (&'a F, &'a V, &'a P, &'a M, &'a Fp);
    type Value = &'a ();
    type ValueIteratorType = std::iter::Once<&'a ()>;
    type AllIteratorType = Box<dyn Iterator<Item = (Self::Key, Self::ValueIteratorType)> + 'a>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        Box::new(self.0.fwd.frozen().iter().flat_map(|((f, v), group)| {
            group
                .iter()
                .map(move |(p, m, fp)| ((f, v, p, m, fp), std::iter::once(&())))
        }))
    }
}
impl<'a, F, V, P, M, Fp> CRelIndexRead<'a> for CViewFull<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = (F, V, P, M, Fp);
    type Value = &'a ();
    type IteratorType = ascent::rayon::iter::Once<&'a ()>;
    #[inline]
    fn c_index_get(&'a self, key: &Self::Key) -> Option<Self::IteratorType> {
        self.0
            .contains(&key.0, &key.1, &key.2, &key.3, &key.4)
            .then(|| ascent::rayon::iter::once(&()))
    }
}
impl<'a, F, V, P, M, Fp> CRelIndexReadAll<'a> for CViewFull<'a, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash + Send + Sync,
    V: Clone + Eq + Hash + Send + Sync,
    P: Clone + Eq + Hash + Send + Sync,
    M: Clone + Eq + Hash + Send + Sync,
    Fp: Clone + Eq + Hash + Send + Sync,
{
    type Key = (&'a F, &'a V, &'a P, &'a M, &'a Fp);
    type Value = &'a ();
    type ValueIteratorType = ascent::rayon::iter::Once<&'a ()>;
    type AllIteratorType = CFullAllParIter<'a, F, V, P, M, Fp>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        CFullAllParIter {
            fwd: self.0.fwd.frozen(),
        }
    }
}

// The full index is where rows actually enter the store. Both the concurrent path (rule
// evaluation) and the `&mut` path (index build, and any serial caller) route to the same
// shared-reference insert.
impl<F, V, P, M, Fp> CRelFullIndexWrite for CViewFull<'_, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = (F, V, P, M, Fp);
    type Value = ();
    #[inline]
    fn insert_if_not_present(&self, key: &Self::Key, _v: ()) -> bool {
        self.0.c_insert(key)
    }
}
impl<F, V, P, M, Fp> RelFullIndexWrite for CViewFull<'_, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = (F, V, P, M, Fp);
    type Value = ();
    #[inline]
    fn insert_if_not_present(&mut self, key: &Self::Key, _v: ()) -> bool {
        self.0.c_insert(key)
    }
}
impl<F, V, P, M, Fp> CRelIndexWrite for CViewFull<'_, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = (F, V, P, M, Fp);
    type Value = ();
    #[inline]
    fn index_insert(&self, key: Self::Key, _value: ()) {
        self.0.c_insert(&key);
    }
}
impl<F, V, P, M, Fp> RelIndexWrite for CViewFull<'_, F, V, P, M, Fp>
where
    F: Clone + Eq + Hash,
    V: Clone + Eq + Hash,
    P: Clone + Eq + Hash,
    M: Clone + Eq + Hash,
    Fp: Clone + Eq + Hash,
{
    type Key = (F, V, P, M, Fp);
    type Value = ();
    #[inline]
    fn index_insert(&mut self, key: Self::Key, _value: ()) {
        self.0.c_insert(&key);
    }
}

impl<F, V, P, M, Fp> super::c_cond_trie::CAlwaysSet<F, V, P, M, Fp>
    for CLocalsIndCommon<F, V, P, M, Fp>
where
    F: super::c_cond_trie::CCol,
    V: super::c_cond_trie::CCol,
    P: super::c_cond_trie::CCol,
    M: super::c_cond_trie::CCol,
    Fp: super::c_cond_trie::CCol,
{
    const UNIQUE_KEYS: bool = true;
    type Group<'a>
        = super::path_group::Iter<'a, P, M, Fp>
    where
        Self: 'a,
        P: 'a,
        M: 'a,
        Fp: 'a;
    type Get<'a>
        = super::path_group::Get<'a, P, M, Fp>
    where
        Self: 'a,
        M: 'a,
        Fp: 'a;

    #[inline]
    fn len(&self) -> usize {
        CLocalsIndCommon::len(self)
    }
    #[inline]
    fn contains(&self, f: &F, v: &V, p: &P, m: &M, fp: &Fp) -> bool {
        CLocalsIndCommon::contains(self, f, v, p, m, fp)
    }
    #[inline]
    fn c_insert(&self, row: &(F, V, P, M, Fp)) -> bool {
        CLocalsIndCommon::c_insert(self, row)
    }
    fn absorb(&mut self, from: &mut Self) {
        CLocalsIndCommon::absorb(self, from)
    }
    #[inline]
    fn has_group(&self, key: &(F, V)) -> bool {
        self.fwd.get_with(key, |_| ()).is_some()
    }
    fn for_each_row(&self, f: impl FnMut((&F, &V, &P, &M, &Fp))) {
        CLocalsIndCommon::for_each_row(self, f)
    }
    fn rows(&self) -> Box<dyn Iterator<Item = (F, V, P, M, Fp)> + '_> {
        let collect = |(f, v): &(F, V), group: &Group<P, M, Fp>| {
            group
                .iter()
                .map(|(p, m, fp)| (f.clone(), v.clone(), p.clone(), m.clone(), fp.clone()))
                .collect::<Vec<_>>()
        };
        match &self.fwd {
            CMap::Frozen(view) => Box::new(view.iter().flat_map(move |(k, g)| collect(k, g))),
            CMap::Unfrozen(map) => {
                Box::new(map.iter().flat_map(move |e| collect(e.key(), e.value())))
            }
        }
    }
    fn frozen_rows(&self) -> impl Iterator<Item = (&F, &V, &P, &M, &Fp)> + '_ {
        self.fwd
            .frozen()
            .iter()
            .flat_map(|((f, v), group)| group.iter().map(move |(p, m, fp)| (f, v, p, m, fp)))
    }
    #[inline]
    fn group(&self, key: &(F, V)) -> Option<Self::Group<'_>> {
        self.fwd.frozen().get(key).map(PathGroup::iter)
    }
    #[inline]
    fn get(&self, key: &(F, V, P)) -> Option<Self::Get<'_>> {
        self.fwd
            .frozen()
            .get(&(key.0.clone(), key.1.clone()))
            .and_then(|group| group.get(&key.2))
    }
    fn groups(&self) -> impl Iterator<Item = ((&F, &V), Self::Group<'_>)> + '_ {
        self.fwd
            .frozen()
            .iter()
            .map(|((f, v), group)| ((f, v), group.iter()))
    }
    fn par_rows(&self) -> impl ParallelIterator<Item = (&F, &V, &P, &M, &Fp)> + '_ {
        DashMapViewParIter::new(self.fwd.frozen())
            .flat_map_iter(|((f, v), group)| group.iter().map(move |(p, m, fp)| (f, v, p, m, fp)))
    }
    fn par_groups<'a, R: Send + 'a>(
        &'a self,
        f: impl Fn((&'a F, &'a V), Self::Group<'a>) -> R + Send + Sync + 'a,
    ) -> impl ParallelIterator<Item = R> + 'a {
        DashMapViewParIter::new(self.fwd.frozen())
            .map(move |((k1, k2), group)| f((k1, k2), group.iter()))
    }
    #[inline]
    fn num_groups(&self) -> usize {
        self.fwd.len()
    }
    fn group_lens(&self, mut f: impl FnMut(&F, usize)) {
        self.fwd.for_each(|(fk, _), group| f(fk, group.len()));
    }
    fn heap(&self) -> Option<HeapReport> {
        Some(self.heap_report())
    }
    #[inline]
    fn groups_estimate(&self) -> usize {
        self.fwd.len_estimate()
    }
    fn drain_groups(mut self, mut f: impl FnMut(&F, &V, &mut dyn Iterator<Item = (P, M, Fp)>)) {
        self.fwd.unfreeze();
        for shard in self.fwd.unfrozen_mut().shards_mut() {
            for ((fk, v), group) in shard.get_mut().drain() {
                f(&fk, &v, &mut group.into_inner().into_iter());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ascent::internal::{RelFullIndexRead, RelIndexRead, RelIndexReadAll};
    use ascent::rayon;

    use super::super::hybrid_set::SMALL_THRESHOLD;
    use super::*;

    type Store = CLocalsIndCommon<u32, u64, u64, i16, u64>;
    type Row = (u32, u64, u64, i16, u64);

    fn build(rows: &[Row]) -> Store {
        let store = Store::default();
        for row in rows {
            store.c_insert(row);
        }
        store
    }

    /// Builds a store from `rows` and checks every read view, serial and parallel, against those
    /// rows. Views read the *frozen* state, which is the only state a rule ever sees.
    fn check_views(rows: &[Row]) {
        let mut store = build(rows);
        let mut want: Vec<_> = rows.to_vec();
        want.sort_unstable();
        want.dedup();
        assert_eq!(store.len(), want.len(), "row count");
        assert_eq!(store.heap_report().rows, want.len(), "unfrozen heap_report");
        for &(f, v, p, m, fp) in &want {
            assert!(
                store.contains(&f, &v, &p, &m, &fp),
                "missing {f:?} unfrozen"
            );
        }
        assert!(!store.contains(&999, &0, &0, &0, &0));

        store.freeze();

        // Existence, both present and absent.
        for &(f, v, p, m, fp) in &want {
            assert!(store.contains(&f, &v, &p, &m, &fp), "missing {f:?}");
        }
        assert!(!store.contains(&999, &0, &0, &0, &0));
        for &(f, v, p, m, fp) in &want {
            assert!(!store.contains(&f, &v, &p, &m, &(fp + 1_000_000)));
        }

        // `none`: () -> every row, serially and in parallel.
        let view = CViewNone(&store);
        let mut got: Vec<_> = RelIndexRead::index_get(&view, &())
            .unwrap()
            .map(|(f, v, p, m, fp)| (*f, *v, *p, *m, *fp))
            .collect();
        got.sort_unstable();
        assert_eq!(got, want, "`none` view");
        let mut got: Vec<Row> = CRelIndexRead::c_index_get(&view, &())
            .unwrap()
            .map(|(f, v, p, m, fp)| (*f, *v, *p, *m, *fp))
            .collect();
        got.sort_unstable();
        assert_eq!(got, want, "`none` c_index_get");
        let mut got: Vec<Row> = view
            .c_iter_all()
            .flat_map(|((), vals)| vals.map(|(f, v, p, m, fp)| (*f, *v, *p, *m, *fp)))
            .collect();
        got.sort_unstable();
        assert_eq!(got, want, "`none` c_iter_all");

        // `0_1`: (F,V) -> (P,M,Fp).
        let view = CView01(&store);
        for &(f, v, ..) in &want {
            let expect: Vec<_> = want
                .iter()
                .copied()
                .filter(|r| r.0 == f && r.1 == v)
                .collect();
            let mut got: Vec<_> = view
                .index_get(&(f, v))
                .unwrap()
                .map(|(p, m, fp)| (f, v, *p, *m, *fp))
                .collect();
            got.sort_unstable();
            assert_eq!(got, expect, "`0_1` view at {:?}", (f, v));
            let mut got: Vec<Row> = view
                .c_index_get(&(f, v))
                .unwrap()
                .map(|(p, m, fp)| (f, v, *p, *m, *fp))
                .collect();
            got.sort_unstable();
            assert_eq!(got, expect, "`0_1` c_index_get at {:?}", (f, v));
        }
        assert!(RelIndexRead::index_get(&view, &(999, 0)).is_none());
        assert!(CRelIndexRead::c_index_get(&view, &(999, 0)).is_none());
        let mut got: Vec<Row> = view
            .c_iter_all()
            .flat_map(|((f, v), vals)| {
                let (f, v) = (*f, *v);
                vals.map(move |(p, m, fp)| (f, v, *p, *m, *fp))
            })
            .collect();
        got.sort_unstable();
        assert_eq!(got, want, "`0_1` c_iter_all");

        // `0_1_2`: (F,V,P) -> (M,Fp). A miss must give `None`, not an empty iterator.
        let view = CView012(&store);
        for &(f, v, p, ..) in &want {
            let expect: Vec<_> = want
                .iter()
                .copied()
                .filter(|r| r.0 == f && r.1 == v && r.2 == p)
                .collect();
            let mut got: Vec<_> = view
                .index_get(&(f, v, p))
                .unwrap()
                .map(|(m, fp)| (f, v, p, *m, *fp))
                .collect();
            got.sort_unstable();
            assert_eq!(got, expect, "`0_1_2` view at {:?}", (f, v, p));
            let mut got: Vec<Row> = view
                .c_index_get(&(f, v, p))
                .unwrap()
                .map(|(m, fp)| (f, v, p, *m, *fp))
                .collect();
            got.sort_unstable();
            assert_eq!(got, expect, "`0_1_2` c_index_get at {:?}", (f, v, p));
            assert!(
                RelIndexRead::index_get(&view, &(f, v, p + 1_000_000)).is_none(),
                "`0_1_2` must report a missing P as None"
            );
            assert!(
                CRelIndexRead::c_index_get(&view, &(f, v, p + 1_000_000)).is_none(),
                "`0_1_2` c_index_get must report a missing P as None"
            );
        }
        let mut got: Vec<_> = view
            .iter_all()
            .flat_map(|((f, v, p), vals)| vals.map(move |(m, fp)| (*f, *v, *p, *m, *fp)))
            .collect();
        got.sort_unstable();
        assert_eq!(got, want, "`0_1_2` iter_all");
        let mut got: Vec<Row> = view
            .c_iter_all()
            .flat_map(|((f, v, p), vals)| {
                let (f, v, p) = (*f, *v, *p);
                vals.map(move |(m, fp)| (f, v, p, *m, *fp))
            })
            .collect();
        got.sort_unstable();
        assert_eq!(got, want, "`0_1_2` c_iter_all");

        // The full existence index.
        let view = CViewFull(&store);
        for &(f, v, p, m, fp) in &want {
            assert!(view.contains_key(&(f, v, p, m, fp)));
        }
        let mut got: Vec<_> = RelIndexReadAll::iter_all(&view)
            .map(|((f, v, p, m, fp), _)| (*f, *v, *p, *m, *fp))
            .collect();
        got.sort_unstable();
        assert_eq!(got, want, "full-index iter_all");
        let mut got: Vec<Row> = view
            .c_iter_all()
            .map(|((f, v, p, m, fp), _)| (*f, *v, *p, *m, *fp))
            .collect();
        got.sort_unstable();
        assert_eq!(got, want, "full-index c_iter_all");

        // Frozen is the read state; the store must survive a round trip back to writable.
        store.unfreeze();
        assert_eq!(store.len(), want.len(), "row count after unfreeze");
        assert_eq!(store.heap_report().leaf_elems, want.len());
    }

    /// Builds `groups` groups over two functions. Each group holds `group` leaves, spread over
    /// `paths` distinct `P`.
    fn rows(groups: usize, group: usize, paths: usize) -> Vec<Row> {
        (0..groups)
            .flat_map(|g| {
                (0..group).map(move |i| {
                    (
                        (g % 2) as u32,
                        g as u64,
                        (i % paths) as u64,
                        (i / paths) as i16,
                        i as u64,
                    )
                })
            })
            .collect()
    }

    #[test]
    fn views_agree_with_their_rows() {
        check_views(&[]);
        check_views(&rows(1, 1, 1));
        check_views(&rows(3, 5, 2));
        // Inserting a row twice must change nothing.
        let mut dup = rows(2, 4, 2);
        dup.extend_from_slice(&dup.clone());
        check_views(&dup);
        // Straddle the small -> by-path transition inside a group.
        for group in [
            SMALL_THRESHOLD - 1,
            SMALL_THRESHOLD,
            SMALL_THRESHOLD + 1,
            SMALL_THRESHOLD * 3,
        ] {
            check_views(&rows(2, group, 3));
        }
    }

    /// `absorb` is the delta->total merge. It has to keep `len` and the groups consistent,
    /// whichever representation the two sides are in.
    #[test]
    fn absorb_unions_the_stores() {
        for (a_group, b_group) in [
            (2usize, 3usize),
            (SMALL_THRESHOLD, 2),
            (2, SMALL_THRESHOLD + 1),
            (SMALL_THRESHOLD + 1, SMALL_THRESHOLD + 1),
        ] {
            let a_rows = rows(4, a_group, 2);
            // Keys that overlap `a`'s but carry different leaves, plus one key `a` lacks.
            let b_rows: Vec<_> = rows(6, b_group, 2)
                .into_iter()
                .map(|(f, v, p, m, fp)| (f, v, p, m, fp + 7))
                .collect();

            let mut total = build(&a_rows);
            let mut delta = build(&b_rows);
            total.absorb(&mut delta);

            assert_eq!(delta.len(), 0, "absorbed delta must be empty");
            assert_eq!(delta.fwd.len(), 0, "absorbed delta must drop its groups");

            let mut want: Vec<_> = a_rows.iter().chain(b_rows.iter()).copied().collect();
            want.sort_unstable();
            want.dedup();
            assert_eq!(total.len(), want.len(), "union row count");

            let report = total.heap_report();
            assert_eq!(report.rows, total.len());
            assert_eq!(report.leaf_elems, total.len(), "heap_report leaf count");

            total.freeze();
            for &(f, v, p, m, fp) in &want {
                assert!(total.contains(&f, &v, &p, &m, &fp));
            }
        }
    }

    /// The property the whole design rests on: under concurrency, `insert_if_not_present` returns
    /// `true` exactly once per distinct row. Ascent pushes the physical row and sets `changed` on
    /// that `true`, so a duplicate `true` would inflate the row count and break semi-naive
    /// evaluation, and a missing one would drop the row.
    #[test]
    fn concurrent_inserts_have_exactly_one_winner() {
        use rayon::prelude::*;

        // Keys chosen so threads collide: few groups, many overlapping leaves, and group sizes
        // that straddle the promotion.
        let base: Vec<Row> = rows(8, SMALL_THRESHOLD + 5, 3);
        // Every row is offered by 4 different "threads' worth" of work, in different orders.
        let batches: Vec<Vec<Row>> = (0..4)
            .map(|k| {
                let mut b = base.clone();
                let n = b.len().max(1);
                b.rotate_left(k * 37 % n);
                b
            })
            .collect();

        let store = Store::default();
        let wins: usize = batches
            .par_iter()
            .map(|batch| {
                batch
                    .par_iter()
                    .filter(|row| {
                        CRelFullIndexWrite::insert_if_not_present(&CViewFull(&store), row, ())
                    })
                    .count()
            })
            .sum();

        let mut want = base.clone();
        want.sort_unstable();
        want.dedup();
        assert_eq!(wins, want.len(), "exactly one winner per distinct row");
        assert_eq!(store.len(), want.len(), "store row count");

        // The same rows through the serial store must give the same contents.
        let mut serial =
            super::super::locals_trie::LocalsIndCommon::<u32, u64, u64, i16, u64>::default();
        for row in &base {
            RelFullIndexWrite::insert_if_not_present(
                &mut super::super::locals_trie::ToFull::default().to_rel_index_write(&mut serial),
                row,
                (),
            );
        }
        assert_eq!(store.len(), serial.len(), "par and ser row counts agree");

        let mut store = store;
        store.freeze();
        let mut got: Vec<Row> = CViewNone(&store)
            .c_index_get(&())
            .unwrap()
            .map(|(f, v, p, m, fp)| (*f, *v, *p, *m, *fp))
            .collect();
        got.sort_unstable();
        assert_eq!(got, want, "concurrent store contents");
    }
}
