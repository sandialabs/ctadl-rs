//! Plain relations with one keyed index, kept once per relation version through Ascent's BYODS:
//! `#[ds(crate::grouped)] relation r(…);` behaves as `relation r(…);` does.
//!
//! Ascent's own provider keeps every row of a plain relation three times: in the relation's
//! field, in its full index, and in each other index with the row's other columns. This one keeps
//! it once, in the version's `ind_common` ([`Common`]), as [`crate::lat`] does for lattice
//! relations.
//!
//! # One store, and indices that are views of it
//!
//! [`Common`] holds the rows in *groups*, keyed by the columns of the relation's one keyed index
//! (`[0, 1]` for `key_prefix`, `[0, 2]` for `global_store`), or by its first column if it has
//! none but `[]` and the full index. A group holds the other columns of each of its rows as
//! [`crate::lat`]'s groups hold their keys: one inline, a short list, or a set.
//!
//! The indices hold nothing of their own: the keyed index is the group; `[]` walks every group;
//! the full index probes the group and then the row's other columns. The provider's macros pick
//! the group columns from the relation's list of indices, and a list they do not know is a compile
//! error, so a rule that adds an index is noticed.
//!
//! Each view reports what Ascent's own index would as its `len_estimate`, which steers its simple
//! joins: the groups for the keyed index, the rows for the full index, and one, or none when
//! empty, for `[]`.
//!
//! # How Ascent drives it
//!
//! A derived row reaches `new` only if neither `total` nor `delta` holds it, so the versions never
//! share a row. Between iterations only the store merges: `delta` moves into `total`, and `new`
//! becomes `delta`, as Ascent's own indices do. The merges of the views do nothing.
//!
//! The relation's field is [`crate::lat`]'s [`LatRel`](crate::lat::LatRel): it counts the rows
//! derived and holds the seeds put in before a run, which the run moves into the store; after a
//! run, the program's `collect_lat_rows` moves the store's rows into it.
//!
//! Under `ascent_par!` each store is split into shards by the hash of the group key. A write to
//! `new` (through `&self`) locks its shard's pending groups; `freeze` and the merge fold them in,
//! and the merge runs every shard on its own thread.

use std::hash::Hash;
use std::marker::PhantomData;
use std::sync::Mutex;

use ascent::hashbrown::hash_map::Entry;
use ascent::internal::{
    CRelFullIndexWrite, CRelIndexRead, CRelIndexReadAll, CRelIndexWrite, Freezable,
    RelFullIndexRead, RelFullIndexWrite, RelIndexMerge, RelIndexRead, RelIndexReadAll,
    RelIndexWrite, ToRelIndex,
};
use ascent::rayon::iter::plumbing::UnindexedConsumer;
use ascent::rayon::prelude::*;

pub use crate::lat::{C0, C01, C1};
use crate::lat::{Map, Mode, Noop, PAR_MIN, SeqPar, Small, SmallIter, shard_index};

/// The columns of a row that key its group, given as a marker type ([`C0`], [`C01`], …): which
/// columns they are, and how a row splits into them and the rest.
pub trait Split<R>: Send + Sync + 'static {
    /// The group key: the columns, as Ascent's index on them is keyed.
    type Key: Clone + Hash + Eq + Send + Sync;
    /// The other columns, as Ascent's index on the group key holds them.
    type Val: Clone + Hash + Eq + Send + Sync;
    /// The whole row, borrowed column by column.
    type Refs<'a>
    where
        R: 'a;
    fn split(row: R) -> (Self::Key, Self::Val);
    fn split_ref(row: &R) -> (Self::Key, Self::Val);
    fn join(k: &Self::Key, v: Self::Val) -> R;
    fn refs<'a>(k: &'a Self::Key, v: &'a Self::Val) -> Self::Refs<'a>
    where
        R: 'a;
}

/// Columns 0 and 2.
#[derive(Clone, Copy, Default)]
pub struct C02;

macro_rules! split {
    ($m:ident for ($($t:ident $v:ident),*) key ($($kt:ident $kv:ident),*) val ($($vt:ident $vv:ident),*)) => {
        impl<$($t: Clone + Hash + Eq + Send + Sync + 'static,)*> Split<($($t,)*)> for $m {
            type Key = ($($kt,)*);
            type Val = ($($vt,)*);
            type Refs<'a> = ($(&'a $t,)*) where ($($t,)*): 'a;
            #[inline]
            fn split(row: ($($t,)*)) -> (Self::Key, Self::Val) {
                let ($($v,)*) = row;
                (($($kv,)*), ($($vv,)*))
            }
            #[inline]
            fn split_ref(row: &($($t,)*)) -> (Self::Key, Self::Val) {
                let ($($v,)*) = row;
                (($($kv.clone(),)*), ($($vv.clone(),)*))
            }
            #[inline]
            fn join(k: &Self::Key, v: Self::Val) -> ($($t,)*) {
                let ($($kv,)*) = k.clone();
                let ($($vv,)*) = v;
                ($($v,)*)
            }
            #[inline]
            fn refs<'a>(k: &'a Self::Key, v: &'a Self::Val) -> Self::Refs<'a>
            where
                ($($t,)*): 'a,
            {
                let ($($kv,)*) = k;
                let ($($vv,)*) = v;
                ($($v,)*)
            }
        }
    };
}
split!(C0 for (A a, B b) key (A a) val (B b));
split!(C0 for (A a, B b, C c) key (A a) val (B b, C c));
split!(C01 for (A a, B b, C c) key (A a, B b) val (C c));
split!(C01 for (A a, B b, C c, D d) key (A a, B b) val (C c, D d));
split!(C1 for (A a, B b) key (B b) val (A a));
split!(C02 for (A a, B b, C c) key (A a, C c) val (B b));

// ---------------------------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------------------------

/// Groups of rows, each group key with the other columns of its rows, and how many rows they hold.
pub struct Groups<GK, V> {
    map: Map<GK, Small<V>>,
    rows: usize,
}

impl<GK, V> Default for Groups<GK, V> {
    fn default() -> Self {
        Self {
            map: Map::default(),
            rows: 0,
        }
    }
}

impl<GK: Hash + Eq, V: Hash + Eq> Groups<GK, V> {
    /// Adds the row `(gk, v)`; whether it was new.
    #[inline]
    fn insert(&mut self, gk: GK, v: V) -> bool {
        let g = self.map.entry(gk).or_default();
        if g.contains(&v) {
            return false;
        }
        g.add(v);
        self.rows += 1;
        true
    }

    /// Moves every row of `from` in, the smaller map into the larger and the smaller group into
    /// the larger: at the start of an SCC `delta` holds every row so far and `total` none.
    fn absorb(&mut self, mut from: Self) {
        if from.map.len() > self.map.len() {
            std::mem::swap(self, &mut from);
        }
        let mut both = 0;
        for (gk, mut g) in from.map {
            match self.map.entry(gk) {
                Entry::Vacant(e) => {
                    e.insert(g);
                }
                Entry::Occupied(e) => {
                    let to = e.into_mut();
                    if g.len() > to.len() {
                        std::mem::swap(to, &mut g);
                    }
                    for v in g.into_vec() {
                        if to.contains(&v) {
                            both += 1;
                        } else {
                            to.add(v);
                        }
                    }
                }
            }
        }
        self.rows += from.rows - both;
    }
}

/// One shard of a [`Common`]: its groups, and the groups written through `&self` since the last
/// `freeze` or merge.
pub struct Shard<GK, V> {
    groups: Groups<GK, V>,
    pending: Mutex<Groups<GK, V>>,
}

impl<GK, V> Default for Shard<GK, V> {
    fn default() -> Self {
        Self {
            groups: Groups::default(),
            pending: Mutex::default(),
        }
    }
}

impl<GK: Hash + Eq, V: Hash + Eq> Shard<GK, V> {
    fn flush(&mut self) {
        let pending = self
            .pending
            .get_mut()
            .expect("no rule panicked holding a shard");
        if pending.rows > 0 {
            self.groups.absorb(std::mem::take(pending));
        }
    }
}

type ShardT<R, G> = Shard<<G as Split<R>>::Key, <G as Split<R>>::Val>;

/// A relation version's rows: Ascent's `ind_common` for a `#[ds(crate::grouped)]` relation,
/// grouped by the columns `G`, in one shard ([`crate::lat::Ser`]) or many
/// ([`crate::lat::Par`]).
pub struct Common<R, G: Split<R>, M> {
    shards: Box<[ShardT<R, G>]>,
    _m: PhantomData<fn() -> M>,
}

impl<R, G: Split<R>, M: Mode> Default for Common<R, G, M> {
    fn default() -> Self {
        let n = if M::PAR {
            ascent::internal::shards_count()
        } else {
            1
        };
        debug_assert!(n.is_power_of_two());
        Self {
            shards: (0..n).map(|_| Shard::default()).collect(),
            _m: PhantomData,
        }
    }
}

impl<R, G: Split<R>, M: Mode> Common<R, G, M> {
    /// The shard of `gk`; with one shard, no hash.
    #[inline]
    fn shard_of(&self, gk: &G::Key) -> usize {
        if M::PAR {
            shard_index(gk, self.shards.len())
        } else {
            0
        }
    }

    #[inline]
    fn group(&self, gk: &G::Key) -> Option<&Small<G::Val>> {
        self.shards[self.shard_of(gk)].groups.map.get(gk)
    }

    /// The number of groups.
    #[inline]
    fn keys(&self) -> usize {
        self.shards.iter().map(|s| s.groups.map.len()).sum()
    }

    /// The number of rows.
    #[inline]
    fn rows(&self) -> usize {
        self.shards.iter().map(|s| s.groups.rows).sum()
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.shards.iter().all(|s| s.groups.map.is_empty())
    }

    /// Adds `row`; whether it was new.
    #[inline]
    fn insert(&mut self, row: R) -> bool {
        let (gk, v) = G::split(row);
        let i = self.shard_of(&gk);
        self.shards[i].groups.insert(gk, v)
    }

    /// Adds `row` to its shard's pending groups; whether it was new there. Under `ascent_par!` a
    /// version written through `&self` (`new`) is not read until the merge, and its groups are
    /// empty, so that says whether the row is news to it.
    #[inline]
    fn insert_shared(&self, row: &R) -> bool {
        let (gk, v) = G::split_ref(row);
        self.shards[self.shard_of(&gk)]
            .pending
            .lock()
            .expect("no rule panicked holding a shard")
            .insert(gk, v)
    }

    #[inline]
    fn contains(&self, row: &R) -> bool {
        let (gk, v) = G::split_ref(row);
        self.group(&gk).is_some_and(|g| g.contains(&v))
    }

    fn for_shards(&mut self, f: impl Fn(&mut ShardT<R, G>) + Sync + Send) {
        if M::PAR {
            self.shards.par_iter_mut().for_each(f);
        } else {
            self.shards.iter_mut().for_each(f);
        }
    }

    fn flush(&mut self) {
        self.for_shards(Shard::flush);
    }

    /// Moves every row out, leaving the store empty.
    pub fn take_rows(&mut self) -> Vec<R> {
        self.flush();
        let mut rows = Vec::with_capacity(self.rows());
        for s in self.shards.iter_mut() {
            for (gk, g) in std::mem::take(&mut s.groups).map {
                rows.extend(g.into_vec().into_iter().map(|v| G::join(&gk, v)));
            }
        }
        rows
    }
}

impl<R, G: Split<R>, M: Mode> RelIndexMerge for Common<R, G, M> {
    fn move_index_contents(from: &mut Self, to: &mut Self) {
        from.flush();
        to.flush();
        for (f, t) in from.shards.iter_mut().zip(to.shards.iter_mut()) {
            t.groups.absorb(std::mem::take(&mut f.groups));
        }
    }

    fn merge_delta_to_total_new_to_delta(new: &mut Self, delta: &mut Self, total: &mut Self) {
        let merge = |((n, d), t): ((&mut ShardT<R, G>, &mut ShardT<R, G>), &mut ShardT<R, G>)| {
            n.flush();
            d.flush();
            t.flush();
            t.groups.absorb(std::mem::take(&mut d.groups));
            d.groups = std::mem::take(&mut n.groups);
        };
        if M::PAR {
            new.shards
                .par_iter_mut()
                .zip(delta.shards.par_iter_mut())
                .zip(total.shards.par_iter_mut())
                .for_each(merge);
        } else {
            new.shards
                .iter_mut()
                .zip(delta.shards.iter_mut())
                .zip(total.shards.iter_mut())
                .for_each(merge);
        }
    }
}

impl<R, G: Split<R>, M: Mode> Freezable for Common<R, G, M> {
    fn freeze(&mut self) {
        self.flush();
    }
}

// ---------------------------------------------------------------------------------------------
// The views
// ---------------------------------------------------------------------------------------------

/// The full index of a [`Common`]: whether it holds a row, and the one way rows get in.
#[derive(Default)]
pub struct FullIdx;
/// The index on the group key: the group.
#[derive(Default)]
pub struct GroupIdx;
/// `[]`: every group.
#[derive(Default)]
pub struct AllIdx;

impl Freezable for FullIdx {}
impl Freezable for GroupIdx {}
impl Freezable for AllIdx {}

/// A view of a [`Common`], read or written through `&self`.
pub struct View<'a, I, C>(&'a C, PhantomData<I>);

/// The full index of a [`Common`], written through `&mut`.
pub struct FullMut<'a, C>(&'a mut C);

macro_rules! to_view {
    ($idx:ident, $wkey:ty, $wval:ty) => {
        impl<R, G: Split<R>, M: Mode> ToRelIndex<Common<R, G, M>> for $idx {
            type RelIndex<'a>
                = View<'a, $idx, Common<R, G, M>>
            where
                Self: 'a,
                Common<R, G, M>: 'a;
            #[inline(always)]
            fn to_rel_index<'a>(&'a self, c: &'a Common<R, G, M>) -> Self::RelIndex<'a> {
                View(c, PhantomData)
            }
            type RelIndexWrite<'a>
                = Noop<$wkey, $wval>
            where
                Self: 'a,
                Common<R, G, M>: 'a;
            #[inline(always)]
            fn to_rel_index_write<'a>(
                &'a mut self,
                _: &'a mut Common<R, G, M>,
            ) -> Self::RelIndexWrite<'a> {
                Noop(PhantomData)
            }
        }

        impl<R, G: Split<R>, M: Mode> CRelIndexWrite for View<'_, $idx, Common<R, G, M>> {
            type Key = $wkey;
            type Value = $wval;
            #[inline(always)]
            fn index_insert(&self, _: $wkey, _: $wval) {}
        }
    };
}
to_view!(GroupIdx, G::Key, G::Val);
to_view!(AllIdx, (), R);

// The full index.

impl<R, G: Split<R>, M: Mode> ToRelIndex<Common<R, G, M>> for FullIdx {
    type RelIndex<'a>
        = View<'a, FullIdx, Common<R, G, M>>
    where
        Self: 'a,
        Common<R, G, M>: 'a;
    #[inline(always)]
    fn to_rel_index<'a>(&'a self, c: &'a Common<R, G, M>) -> Self::RelIndex<'a> {
        View(c, PhantomData)
    }
    type RelIndexWrite<'a>
        = FullMut<'a, Common<R, G, M>>
    where
        Self: 'a,
        Common<R, G, M>: 'a;
    #[inline(always)]
    fn to_rel_index_write<'a>(&'a mut self, c: &'a mut Common<R, G, M>) -> Self::RelIndexWrite<'a> {
        FullMut(c)
    }
}

impl<'a, R, G: Split<R>, M: Mode> RelFullIndexRead<'a> for View<'a, FullIdx, Common<R, G, M>> {
    type Key = R;
    #[inline]
    fn contains_key(&'a self, row: &R) -> bool {
        self.0.contains(row)
    }
}

impl<R: Clone, G: Split<R>, M: Mode> CRelFullIndexWrite for View<'_, FullIdx, Common<R, G, M>> {
    type Key = R;
    type Value = ();
    #[inline]
    fn insert_if_not_present(&self, row: &R, _: ()) -> bool {
        self.0.insert_shared(row)
    }
}

impl<R, G: Split<R>, M: Mode> CRelIndexWrite for View<'_, FullIdx, Common<R, G, M>> {
    type Key = R;
    type Value = ();
    #[inline]
    fn index_insert(&self, row: R, _: ()) {
        self.0.insert_shared(&row);
    }
}

impl<R: Clone, G: Split<R>, M: Mode> RelFullIndexWrite for FullMut<'_, Common<R, G, M>> {
    type Key = R;
    type Value = ();
    #[inline]
    fn insert_if_not_present(&mut self, row: &R, _: ()) -> bool {
        self.0.insert(row.clone())
    }
}

impl<R, G: Split<R>, M: Mode> RelIndexWrite for FullMut<'_, Common<R, G, M>> {
    type Key = R;
    type Value = ();
    #[inline]
    fn index_insert(&mut self, row: R, _: ()) {
        self.0.insert(row);
    }
}

impl<C> RelIndexMerge for FullMut<'_, C> {
    #[inline(always)]
    fn move_index_contents(_: &mut Self, _: &mut Self) {}
    #[inline(always)]
    fn merge_delta_to_total_new_to_delta(_: &mut Self, _: &mut Self, _: &mut Self) {}
}

/// A full-index read: a rule that binds every column learns only whether the row is held.
impl<'a, R: 'a, G: Split<R>, M: Mode> RelIndexRead<'a> for View<'a, FullIdx, Common<R, G, M>> {
    type Key = R;
    type Value = &'a ();
    type IteratorType = std::iter::Once<&'a ()>;
    #[inline]
    fn index_get(&'a self, row: &R) -> Option<Self::IteratorType> {
        self.0.contains(row).then(|| std::iter::once(&()))
    }
    #[inline]
    fn len_estimate(&'a self) -> usize {
        self.0.rows()
    }
    #[inline]
    fn is_empty(&'a self) -> bool {
        self.0.is_empty()
    }
}

impl<'a, R: 'a, G: Split<R>, M: Mode> CRelIndexRead<'a> for View<'a, FullIdx, Common<R, G, M>> {
    type Key = R;
    type Value = &'a ();
    type IteratorType = ascent::rayon::iter::Once<&'a ()>;
    #[inline]
    fn c_index_get(&'a self, row: &R) -> Option<Self::IteratorType> {
        self.0.contains(row).then(|| ascent::rayon::iter::once(&()))
    }
}

/// Every row with the `()` the full index holds for it, for a rule that starts by walking it.
pub struct FullRows<'a, R, G: Split<R>>(AllRows<'a, R, G>);

impl<'a, R: 'a, G: Split<R>> Iterator for FullRows<'a, R, G> {
    type Item = (G::Refs<'a>, std::iter::Once<&'a ()>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        Some((self.0.next()?, std::iter::once(&())))
    }
}

impl<'a, R: 'a, G: Split<R>, M: Mode> RelIndexReadAll<'a> for View<'a, FullIdx, Common<R, G, M>> {
    type Key = G::Refs<'a>;
    type Value = &'a ();
    type ValueIteratorType = std::iter::Once<&'a ()>;
    type AllIteratorType = FullRows<'a, R, G>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        FullRows(all_rows(self.0))
    }
}

/// [`FullRows`] in parallel.
pub struct FullPar<'a, R, G: Split<R>>(AllPar<'a, R, G>);

impl<'a, R: 'a, G: Split<R>> ParallelIterator for FullPar<'a, R, G>
where
    G::Refs<'a>: Send,
{
    type Item = (G::Refs<'a>, ascent::rayon::iter::Once<&'a ()>);
    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        self.0
            .map(|r| (r, ascent::rayon::iter::once(&())))
            .drive_unindexed(consumer)
    }
}

impl<'a, R: 'a, G: Split<R>, M: Mode> CRelIndexReadAll<'a> for View<'a, FullIdx, Common<R, G, M>>
where
    G::Refs<'a>: Send,
{
    type Key = G::Refs<'a>;
    type Value = &'a ();
    type ValueIteratorType = ascent::rayon::iter::Once<&'a ()>;
    type AllIteratorType = FullPar<'a, R, G>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        FullPar(AllPar(&self.0.shards))
    }
}

// The index on the group key.

/// A group's rows, in parallel if it is large: the groups of a hub function hold hundreds.
pub struct SmallPar<'a, V>(&'a Small<V>);

impl<V> Clone for SmallPar<'_, V> {
    fn clone(&self) -> Self {
        Self(self.0)
    }
}

impl<'a, V: Hash + Eq + Sync> ParallelIterator for SmallPar<'a, V> {
    type Item = &'a V;
    fn drive_unindexed<C: UnindexedConsumer<&'a V>>(self, consumer: C) -> C::Result {
        match self.0 {
            Small::Many(s) if s.len() >= PAR_MIN => s.par_iter().drive_unindexed(consumer),
            g => SeqPar(g.iter()).drive_unindexed(consumer),
        }
    }
}

/// Every group of a [`Common`], shard by shard, with its rows.
pub struct GroupsIter<'a, GK, V> {
    shards: std::slice::Iter<'a, Shard<GK, V>>,
    cur: Option<ascent::hashbrown::hash_map::Iter<'a, GK, Small<V>>>,
}

impl<GK, V> Clone for GroupsIter<'_, GK, V> {
    fn clone(&self) -> Self {
        Self {
            shards: self.shards.clone(),
            cur: self.cur.clone(),
        }
    }
}

impl<'a, GK: Hash + Eq, V: Hash + Eq> Iterator for GroupsIter<'a, GK, V> {
    type Item = (&'a GK, SmallIter<'a, V>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((gk, g)) = self.cur.as_mut().and_then(Iterator::next) {
                return Some((gk, g.iter()));
            }
            self.cur = Some(self.shards.next()?.groups.map.iter());
        }
    }
}

fn groups<R, G: Split<R>, M>(c: &Common<R, G, M>) -> GroupsIter<'_, G::Key, G::Val> {
    GroupsIter {
        shards: c.shards.iter(),
        cur: None,
    }
}

impl<'a, R, G: Split<R>, M: Mode> RelIndexRead<'a> for View<'a, GroupIdx, Common<R, G, M>> {
    type Key = G::Key;
    type Value = &'a G::Val;
    type IteratorType = SmallIter<'a, G::Val>;
    #[inline]
    fn index_get(&'a self, gk: &G::Key) -> Option<Self::IteratorType> {
        Some(self.0.group(gk)?.iter())
    }
    #[inline]
    fn len_estimate(&'a self) -> usize {
        self.0.keys()
    }
    #[inline]
    fn is_empty(&'a self) -> bool {
        self.0.is_empty()
    }
}

impl<'a, R, G: Split<R>, M: Mode> RelIndexReadAll<'a> for View<'a, GroupIdx, Common<R, G, M>> {
    type Key = &'a G::Key;
    type Value = &'a G::Val;
    type ValueIteratorType = SmallIter<'a, G::Val>;
    type AllIteratorType = GroupsIter<'a, G::Key, G::Val>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        groups(self.0)
    }
}

impl<'a, R, G: Split<R>, M: Mode> CRelIndexRead<'a> for View<'a, GroupIdx, Common<R, G, M>> {
    type Key = G::Key;
    type Value = &'a G::Val;
    type IteratorType = SmallPar<'a, G::Val>;
    #[inline]
    fn c_index_get(&'a self, gk: &G::Key) -> Option<Self::IteratorType> {
        Some(SmallPar(self.0.group(gk)?))
    }
}

/// Every group key with its rows, in parallel over the shards and their groups.
pub struct GroupsPar<'a, GK, V>(&'a [Shard<GK, V>]);

impl<'a, GK: Hash + Eq + Send + Sync, V: Hash + Eq + Send + Sync> ParallelIterator
    for GroupsPar<'a, GK, V>
{
    type Item = (&'a GK, SmallPar<'a, V>);
    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        self.0
            .par_iter()
            .flat_map(|s| s.groups.map.par_iter().map(|(gk, g)| (gk, SmallPar(g))))
            .drive_unindexed(consumer)
    }
}

impl<'a, R, G: Split<R>, M: Mode> CRelIndexReadAll<'a> for View<'a, GroupIdx, Common<R, G, M>> {
    type Key = &'a G::Key;
    type Value = &'a G::Val;
    type ValueIteratorType = SmallPar<'a, G::Val>;
    type AllIteratorType = GroupsPar<'a, G::Key, G::Val>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        GroupsPar(&self.0.shards)
    }
}

// `[]`.

/// Every row of a [`Common`], borrowed column by column.
pub struct AllRows<'a, R, G: Split<R>> {
    groups: GroupsIter<'a, G::Key, G::Val>,
    cur: Option<(&'a G::Key, SmallIter<'a, G::Val>)>,
}

impl<R, G: Split<R>> Clone for AllRows<'_, R, G> {
    fn clone(&self) -> Self {
        Self {
            groups: self.groups.clone(),
            cur: self.cur.clone(),
        }
    }
}

impl<'a, R: 'a, G: Split<R>> Iterator for AllRows<'a, R, G> {
    type Item = G::Refs<'a>;
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((gk, it)) = &mut self.cur
                && let Some(v) = it.next()
            {
                return Some(G::refs(gk, v));
            }
            self.cur = Some(self.groups.next()?);
        }
    }
}

fn all_rows<R, G: Split<R>, M>(c: &Common<R, G, M>) -> AllRows<'_, R, G> {
    AllRows {
        groups: groups(c),
        cur: None,
    }
}

impl<'a, R: 'a, G: Split<R>, M: Mode> RelIndexRead<'a> for View<'a, AllIdx, Common<R, G, M>> {
    type Key = ();
    type Value = G::Refs<'a>;
    type IteratorType = AllRows<'a, R, G>;
    #[inline]
    fn index_get(&'a self, (): &()) -> Option<Self::IteratorType> {
        (!self.0.is_empty()).then(|| all_rows(self.0))
    }
    #[inline]
    fn len_estimate(&'a self) -> usize {
        usize::from(!self.0.is_empty())
    }
    #[inline]
    fn is_empty(&'a self) -> bool {
        self.0.is_empty()
    }
}

impl<'a, R: 'a, G: Split<R>, M: Mode> RelIndexReadAll<'a> for View<'a, AllIdx, Common<R, G, M>> {
    type Key = ();
    type Value = G::Refs<'a>;
    type ValueIteratorType = AllRows<'a, R, G>;
    type AllIteratorType = std::option::IntoIter<((), AllRows<'a, R, G>)>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        self.index_get(&()).map(|rows| ((), rows)).into_iter()
    }
}

/// Every row of a [`Common`], in parallel over the shards and their groups.
pub struct AllPar<'a, R, G: Split<R>>(&'a [ShardT<R, G>]);

impl<R, G: Split<R>> Clone for AllPar<'_, R, G> {
    fn clone(&self) -> Self {
        Self(self.0)
    }
}

impl<'a, R: 'a, G: Split<R>> ParallelIterator for AllPar<'a, R, G>
where
    G::Refs<'a>: Send,
{
    type Item = G::Refs<'a>;
    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        self.0
            .par_iter()
            .flat_map(|s| {
                s.groups
                    .map
                    .par_iter()
                    .flat_map(|(gk, g)| SmallPar(g).map(move |v| G::refs(gk, v)))
            })
            .drive_unindexed(consumer)
    }
}

impl<'a, R: 'a, G: Split<R>, M: Mode> CRelIndexRead<'a> for View<'a, AllIdx, Common<R, G, M>>
where
    G::Refs<'a>: Send,
{
    type Key = ();
    type Value = G::Refs<'a>;
    type IteratorType = AllPar<'a, R, G>;
    #[inline]
    fn c_index_get(&'a self, (): &()) -> Option<Self::IteratorType> {
        (!self.0.is_empty()).then_some(AllPar(&self.0.shards))
    }
}

impl<'a, R: 'a, G: Split<R>, M: Mode> CRelIndexReadAll<'a> for View<'a, AllIdx, Common<R, G, M>>
where
    G::Refs<'a>: Send,
{
    type Key = ();
    type Value = G::Refs<'a>;
    type ValueIteratorType = AllPar<'a, R, G>;
    type AllIteratorType = ascent::rayon::option::IntoIter<((), AllPar<'a, R, G>)>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        self.c_index_get(&()).map(|rows| ((), rows)).into_par_iter()
    }
}

// ---------------------------------------------------------------------------------------------
// The provider's macros, as `#[ds(crate::grouped)]` calls them. A relation's list of indices is
// sorted, the full index among them.
// ---------------------------------------------------------------------------------------------

macro_rules! grouped_rel_codegen {
    ($($tt:tt)*) => {};
}
pub(crate) use grouped_rel_codegen as rel_codegen;

macro_rules! grouped_rel {
    ($name:ident, $ft:ty, $indices:tt, ser, ()) => {
        $crate::lat::LatRel<$ft>
    };
    ($name:ident, $ft:ty, $indices:tt, par, ()) => {
        $crate::lat::CLatRel<$ft>
    };
}
pub(crate) use grouped_rel as rel;

macro_rules! grouped_rel_ind_common {
    (@ $ft:ty, $cols:ident, $par:ident) => {
        $crate::grouped::Common<$ft, $crate::grouped::$cols, $crate::lat::mode!($par)>
    };
    // One keyed index on the first columns: the group key.
    ($name:ident, $ft:ty, [[0], [0, 1]], $par:ident, ()) => {
        $crate::grouped::rel_ind_common!(@ $ft, C0, $par)
    };
    ($name:ident, $ft:ty, [[], [0], [0, 1]], $par:ident, ()) => {
        $crate::grouped::rel_ind_common!(@ $ft, C0, $par)
    };
    ($name:ident, $ft:ty, [[0], [0, 1, 2]], $par:ident, ()) => {
        $crate::grouped::rel_ind_common!(@ $ft, C0, $par)
    };
    ($name:ident, $ft:ty, [[0, 1], [0, 1, 2]], $par:ident, ()) => {
        $crate::grouped::rel_ind_common!(@ $ft, C01, $par)
    };
    ($name:ident, $ft:ty, [[], [0, 1], [0, 1, 2]], $par:ident, ()) => {
        $crate::grouped::rel_ind_common!(@ $ft, C01, $par)
    };
    ($name:ident, $ft:ty, [[0, 1], [0, 1, 2, 3]], $par:ident, ()) => {
        $crate::grouped::rel_ind_common!(@ $ft, C01, $par)
    };
    ($name:ident, $ft:ty, [[], [0, 1], [0, 1, 2, 3]], $par:ident, ()) => {
        $crate::grouped::rel_ind_common!(@ $ft, C01, $par)
    };
    // One keyed index on other columns.
    ($name:ident, $ft:ty, [[0, 1], [1]], $par:ident, ()) => {
        $crate::grouped::rel_ind_common!(@ $ft, C1, $par)
    };
    ($name:ident, $ft:ty, [[0, 1, 2], [0, 2]], $par:ident, ()) => {
        $crate::grouped::rel_ind_common!(@ $ft, C02, $par)
    };
    ($name:ident, $ft:ty, [[], [0, 1, 2], [0, 2]], $par:ident, ()) => {
        $crate::grouped::rel_ind_common!(@ $ft, C02, $par)
    };
    // No keyed index but the full one: grouped by the first column.
    ($name:ident, $ft:ty, [[0, 1]], $par:ident, ()) => {
        $crate::grouped::rel_ind_common!(@ $ft, C0, $par)
    };
    ($name:ident, $ft:ty, [[], [0, 1]], $par:ident, ()) => {
        $crate::grouped::rel_ind_common!(@ $ft, C0, $par)
    };
    ($name:ident, $ft:ty, [[], [0, 1, 2]], $par:ident, ()) => {
        $crate::grouped::rel_ind_common!(@ $ft, C0, $par)
    };
}
pub(crate) use grouped_rel_ind_common as rel_ind_common;

macro_rules! grouped_rel_full_ind {
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), $key:ty, $val:ty) => {
        $crate::grouped::FullIdx
    };
}
pub(crate) use grouped_rel_full_ind as rel_full_ind;

macro_rules! grouped_rel_ind {
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), [], $key:ty, $val:ty) => {
        $crate::grouped::AllIdx
    };
    // The one keyed index, which `rel_ind_common` made the group key.
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), $ind:tt, $key:ty, $val:ty) => {
        $crate::grouped::GroupIdx
    };
}
pub(crate) use grouped_rel_ind as rel_ind;
