//! Lattice relations as plain Ascent relations, through Ascent's BYODS ("bring your own data
//! structure"): `#[ds(crate::lat)] relation r(K1, …, Kn, L);` behaves as `lattice r(K1, …, Kn, L);`
//! does.
//!
//! Ascent's own `lattice` relations take no data structure provider, so their indices are
//! Ascent's. A plain relation takes one, and this one gives it lattice semantics: a row is keyed
//! by every column but the last, and the last, a [`Lattice`], is the join of every value derived
//! for that key.
//!
//! # One store, and indices that are views of it
//!
//! Each version (`total`, `delta`, `new`) of a relation has one store, Ascent's `ind_common`
//! ([`Common`]). It holds the rows in *groups*, keyed by the columns of the relation's primary
//! index, the longest index a rule looks it up by (`[0, 1]` for `points`). A group holds the rest
//! of each row's key with its lattice value, in two halves: the keys whose value is the top of
//! the lattice ([`LatTop`], for [`crate::cond::Conds`] "always"), which store no value, and a side
//! map, made only when needed, from each other key to its value.
//!
//! The indices hold nothing of their own. The full index probes the group and then the key; the
//! primary index is the group; `[]` walks every group; and an index on the first column of a
//! two-column primary key (`points [0]`) walks that column's groups, which the store lists by
//! first column for it ([`ByFirst`]). Only an index whose columns are no prefix of the primary
//! key (`edge_at_offset [1]`) keeps its own copy ([`LatIndex`]); `edge` has a store of its own
//! ([`edge`]) that serves its two key orders. The
//! provider's macros pick the primary key and each index's kind from the relation's list of
//! indices, and a list they do not know is a compile error, so a rule that adds an index is
//! noticed.
//!
//! # How Ascent drives it
//!
//! A derived row `(k, l)` reaches `new` unless `total` or `delta` already holds a value at `k`
//! that covers `l`; the full index of `new` takes it and says whether it was news. A top `l` is
//! joined into the value at `k` at once. Any other is only added to the values `new` has for
//! `k`, which are joined once, when the merge flushes `new` ([`LatTop::join_all`]), so a row
//! that many rules reach in one iteration does not normalize its value once per rule. Ascent
//! then inserts the row into every other index of `new`, which here does nothing, except in an
//! index with its own copy, which joins it there too.
//!
//! Between iterations only the store merges ([`RelIndexMerge::merge_delta_to_total_new_to_delta`]
//! on [`Common`]); the merges of the views do nothing. It moves `delta` into `total` and then
//! each row of `new` onto `total`: a row `total` lacks becomes a row of `delta`; a row `total` has
//! is joined into it, and only if that changes it does `delta` get the joined value. So `delta`
//! holds exactly the rows that changed, each with its whole value, and a row `total` already had
//! is current in `total` too, as Ascent's lattice rows are (its indices name rows by position, so
//! every read sees the row's latest value).
//!
//! Each view reports the number of keys it has as its `len_estimate`, which steers Ascent's
//! simple joins: the groups for the primary index, the first columns for `[0]`, and one key, or
//! none when empty, for `[]`, as an index of its own did.
//!
//! The relation's own field ([`LatRel`]) only counts the rows derived. Rows put in it before a run
//! are seeds, which the run moves into the store; after a run, the program's `collect_lat_rows`
//! moves the store's rows into it, one row per key, so the relation reads as a `lattice` does.
//!
//! Under `ascent_par!` each store is split into shards by the hash of the group key. A write to
//! `new` (through `&self`) locks its shard's pending groups; `freeze` and the merge fold them in,
//! and the merge runs every shard on its own thread.

use std::hash::{BuildHasher, BuildHasherDefault, Hash};
use std::marker::PhantomData;
use std::ops::{Deref, Index};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use ascent::Lattice;
use ascent::hashbrown::hash_map::Entry;
use ascent::hashbrown::{HashMap, HashSet};
use ascent::internal::{
    CRelFullIndexWrite, CRelIndexRead, CRelIndexReadAll, CRelIndexWrite, Freezable,
    RelFullIndexRead, RelFullIndexWrite, RelIndexMerge, RelIndexRead, RelIndexReadAll,
    RelIndexWrite, ToRelIndex,
};
use ascent::rayon::iter::plumbing::{Folder, UnindexedConsumer};
use ascent::rayon::prelude::*;
use rustc_hash::FxHasher;

type Fx = BuildHasherDefault<FxHasher>;
pub(crate) type Map<K, V> = HashMap<K, V, Fx>;
type Set<K> = HashSet<K, Fx>;

/// A row of a lattice relation, or the tail of one an index holds: every column but the last is
/// the key, and the last is the lattice value.
pub trait LatRow: Sized {
    type Key: Clone + Hash + Eq;
    type Lat: Lattice + Clone;
    /// The row borrowed column by column, as Ascent binds a rule's variables.
    type Refs<'a>
    where
        Self: 'a;
    fn key(&self) -> Self::Key;
    fn lat_mut(&mut self) -> &mut Self::Lat;
    fn split(self) -> (Self::Key, Self::Lat);
    fn split_ref(&self) -> (Self::Key, &Self::Lat);
    fn refs<'a>(key: &'a Self::Key, lat: &'a Self::Lat) -> Self::Refs<'a>
    where
        Self: 'a;
}

macro_rules! lat_row {
    ($($t:ident $i:tt),*; $l:tt) => {
        impl<$($t: Clone + Hash + Eq,)* L: Lattice + Clone> LatRow for ($($t,)* L,) {
            type Key = ($($t,)*);
            type Lat = L;
            type Refs<'a> = ($(&'a $t,)* &'a L,) where Self: 'a;
            #[inline]
            #[allow(clippy::unused_unit)]
            fn key(&self) -> Self::Key {
                ($(self.$i.clone(),)*)
            }
            #[inline]
            fn lat_mut(&mut self) -> &mut L {
                &mut self.$l
            }
            #[inline]
            fn split(self) -> (Self::Key, L) {
                (($(self.$i,)*), self.$l)
            }
            #[inline]
            fn split_ref(&self) -> (Self::Key, &L) {
                (self.key(), &self.$l)
            }
            #[inline]
            fn refs<'a>(_key: &'a Self::Key, lat: &'a L) -> Self::Refs<'a> where Self: 'a {
                ($(&_key.$i,)* lat,)
            }
        }
    };
}
lat_row!(; 0);
lat_row!(A 0; 1);
lat_row!(A 0, B 1; 2);
lat_row!(A 0, B 1, C 2; 3);
lat_row!(A 0, B 1, C 2, D 3; 4);
lat_row!(A 0, B 1, C 2, D 3, E 4; 5);
lat_row!(A 0, B 1, C 2, D 3, E 4, F 5; 6);

/// Joins `l` into `map[k]`; whether that changed it.
#[inline]
fn join_at<K: Hash + Eq, L: Lattice>(map: &mut Map<K, L>, k: K, l: L) -> bool {
    match map.entry(k) {
        Entry::Occupied(mut e) => e.get_mut().join_mut(l),
        Entry::Vacant(e) => {
            e.insert(l);
            true
        }
    }
}

/// Joins every row of `from` into `to`, emptying `from`. The smaller map is the one drained:
/// at the start of an SCC `delta` holds every row so far and `total` none.
fn join_rows<K: Hash + Eq, L: Lattice>(from: &mut Map<K, L>, to: &mut Map<K, L>) {
    if from.len() > to.len() {
        std::mem::swap(from, to);
    }
    for (k, l) in from.drain() {
        join_at(to, k, l);
    }
}

// ---------------------------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------------------------

/// A lattice with a top that a provider can store as a flag: a row at the top needs no value.
pub trait LatTop: Lattice + Clone + Send + Sync + 'static {
    /// Whether `self` is the top, which no join changes.
    fn is_top(&self) -> bool;
    /// The top, which a read of a row at the top borrows.
    fn top() -> &'static Self;

    /// The join of `ls`, which is not empty, as joining them into the first one at a time
    /// would give it. `new` collects a row's values and joins them here once, at the merge.
    fn join_all(ls: Vec<Self>) -> Self {
        let mut ls = ls.into_iter();
        let mut l = ls.next().expect("a value to join");
        for x in ls {
            l.join_mut(x);
        }
        l
    }
}

/// The columns of a row that key its group in a [`Common`], given as a marker type ([`C0`],
/// [`C01`], …): which columns they are, and how a row splits into them and the rest.
pub trait Cols<R: LatRow> {
    /// The group key: the columns, as Ascent's index on them is keyed.
    type Key: Clone + Hash + Eq + Send + Sync;
    /// The other columns, the lattice value last, as Ascent's index on the columns holds them.
    type Val: LatRow<Lat = R::Lat, Key: Send + Sync>;
    fn split(row: R) -> (Self::Key, ValKey<R, Self>, R::Lat);
    fn split_ref(row: &R) -> (Self::Key, ValKey<R, Self>, &R::Lat);
    fn join(k: &Self::Key, v: ValKey<R, Self>, l: R::Lat) -> R;
    /// The whole row, borrowed column by column.
    fn refs<'a>(k: &'a Self::Key, v: &'a ValKey<R, Self>, l: &'a R::Lat) -> R::Refs<'a>
    where
        R: 'a;
}

type ValKey<R, G> = <<G as Cols<R>>::Val as LatRow>::Key;

/// No columns: one group holds every row.
#[derive(Clone, Copy, Default)]
pub struct CNone;
/// Column 0.
#[derive(Clone, Copy, Default)]
pub struct C0;
/// Columns 0 and 1.
#[derive(Clone, Copy, Default)]
pub struct C01;
/// Column 1.
#[derive(Clone, Copy, Default)]
pub struct C1;
/// Column 2.
#[derive(Clone, Copy, Default)]
pub struct C2;

macro_rules! cols {
    ($m:ident for ($($t:ident $v:ident),*) key ($($kt:ident $kv:ident),*) val ($($vt:ident $vv:ident),*)) => {
        impl<$($t: Clone + Hash + Eq + Send + Sync,)* L: LatTop> Cols<($($t,)* L,)> for $m {
            type Key = ($($kt,)*);
            type Val = ($($vt,)* L,);
            #[inline]
            fn split(row: ($($t,)* L,)) -> (Self::Key, ($($vt,)*), L) {
                let ($($v,)* l,) = row;
                (($($kv,)*), ($($vv,)*), l)
            }
            #[inline]
            fn split_ref(row: &($($t,)* L,)) -> (Self::Key, ($($vt,)*), &L) {
                let ($($v,)* l,) = row;
                (($($kv.clone(),)*), ($($vv.clone(),)*), l)
            }
            #[inline]
            #[allow(clippy::unused_unit)]
            fn join(k: &Self::Key, v: ($($vt,)*), l: L) -> ($($t,)* L,) {
                let ($($kv,)*) = k.clone();
                let ($($vv,)*) = v;
                ($($v,)* l,)
            }
            #[inline]
            fn refs<'a>(k: &'a Self::Key, v: &'a ($($vt,)*), l: &'a L) -> <($($t,)* L,) as LatRow>::Refs<'a>
            where
                ($($t,)* L,): 'a,
            {
                let ($($kv,)*) = k;
                let ($($vv,)*) = v;
                ($($v,)* l,)
            }
        }
    };
}
cols!(CNone for (A a, B b, C c) key () val (A a, B b, C c));
cols!(C0 for (A a, B b) key (A a) val (B b));
cols!(C0 for (A a, B b, C c) key (A a) val (B b, C c));
cols!(C0 for (A a, B b, C c, D d) key (A a) val (B b, C c, D d));
cols!(C01 for (A a, B b, C c) key (A a, B b) val (C c));
cols!(C01 for (A a, B b, C c, D d) key (A a, B b) val (C c, D d));
cols!(C1 for (A a, B b, C c) key (B b) val (A a, C c));
cols!(C2 for (A a, B b, C c) key (C c) val (A a, B b));

/// Serial or parallel: how many shards a store has.
pub trait Mode: Send + Sync {
    const PAR: bool;
}
/// `ascent!`: one shard, written through `&mut`.
#[derive(Clone, Copy, Default)]
pub struct Ser;
/// `ascent_par!`: [`ascent::internal::shards_count`] shards, written through `&self`.
#[derive(Clone, Copy, Default)]
pub struct Par;
impl Mode for Ser {
    const PAR: bool = false;
}
impl Mode for Par {
    const PAR: bool = true;
}

/// The keys of a group that store no value, in the cheapest form for their number.
pub(crate) enum Small<K> {
    One(K),
    Few(Vec<K>),
    Many(Set<K>),
}

/// The most keys [`Small::Few`] holds, searched in order.
const FEW: usize = 16;

impl<K> Default for Small<K> {
    fn default() -> Self {
        Small::Few(Vec::new())
    }
}

impl<K: Hash + Eq> Small<K> {
    #[inline]
    pub(crate) fn contains(&self, k: &K) -> bool {
        match self {
            Small::One(x) => x == k,
            Small::Few(v) => v.contains(k),
            Small::Many(s) => s.contains(k),
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        match self {
            Small::One(_) => 1,
            Small::Few(v) => v.len(),
            Small::Many(s) => s.len(),
        }
    }

    /// Adds `k`, which it does not hold.
    pub(crate) fn add(&mut self, k: K) {
        match self {
            Small::One(_) => {
                let Small::One(x) = std::mem::take(self) else {
                    unreachable!()
                };
                *self = Small::Few(vec![x, k]);
            }
            Small::Few(v) if v.is_empty() => *self = Small::One(k),
            Small::Few(v) if v.len() < FEW => v.push(k),
            Small::Few(v) => {
                let mut s: Set<K> = std::mem::take(v).into_iter().collect();
                s.insert(k);
                *self = Small::Many(s);
            }
            Small::Many(s) => {
                s.insert(k);
            }
        }
    }

    pub(crate) fn iter(&self) -> SmallIter<'_, K> {
        match self {
            Small::One(x) => SmallIter::One(Some(x)),
            Small::Few(v) => SmallIter::Few(v.iter()),
            Small::Many(s) => SmallIter::Many(s.iter()),
        }
    }

    pub(crate) fn into_vec(self) -> Vec<K> {
        match self {
            Small::One(x) => vec![x],
            Small::Few(v) => v,
            Small::Many(s) => s.into_iter().collect(),
        }
    }
}

pub enum SmallIter<'a, K> {
    One(Option<&'a K>),
    Few(std::slice::Iter<'a, K>),
    Many(ascent::hashbrown::hash_set::Iter<'a, K>),
}

impl<K> Clone for SmallIter<'_, K> {
    fn clone(&self) -> Self {
        match self {
            SmallIter::One(x) => SmallIter::One(*x),
            SmallIter::Few(i) => SmallIter::Few(i.clone()),
            SmallIter::Many(i) => SmallIter::Many(i.clone()),
        }
    }
}

impl<'a, K> Iterator for SmallIter<'a, K> {
    type Item = &'a K;
    #[inline]
    fn next(&mut self) -> Option<&'a K> {
        match self {
            SmallIter::One(x) => x.take(),
            SmallIter::Few(i) => i.next(),
            SmallIter::Many(i) => i.next(),
        }
    }
}

/// The rows of one group: each key `K` (the row's columns outside the group key) with its value.
/// A key at the top is in `always`, any other in `cond`.
pub struct Group<K, L> {
    always: Small<K>,
    cond: Option<Box<Map<K, L>>>,
}

impl<K, L> Default for Group<K, L> {
    fn default() -> Self {
        Self {
            always: Small::default(),
            cond: None,
        }
    }
}

impl<K: Clone + Hash + Eq, L: LatTop> Group<K, L> {
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.always.len() + self.cond.as_ref().map_or(0, |c| c.len())
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub(crate) fn get(&self, k: &K) -> Option<&L> {
        if self.always.contains(k) {
            Some(L::top())
        } else {
            self.cond.as_ref()?.get(k)
        }
    }

    /// Joins `l` into the value at `k`; whether that changed it.
    pub(crate) fn join(&mut self, k: K, l: L) -> bool {
        if self.always.contains(&k) {
            return false;
        }
        if l.is_top() {
            if let Some(c) = &mut self.cond {
                c.remove(&k);
                if c.is_empty() {
                    self.cond = None;
                }
            }
            self.always.add(k);
            return true;
        }
        let c = self.cond.get_or_insert_with(Box::default);
        match c.entry(k) {
            Entry::Vacant(e) => {
                e.insert(l);
                true
            }
            Entry::Occupied(mut e) => {
                if !e.get_mut().join_mut(l) {
                    return false;
                }
                if e.get().is_top() {
                    let (k, _) = e.remove_entry();
                    if c.is_empty() {
                        self.cond = None;
                    }
                    self.always.add(k);
                }
                true
            }
        }
    }

    /// Adds `k` at `l`, which it does not hold.
    pub(crate) fn put(&mut self, k: K, l: L) {
        if l.is_top() {
            self.always.add(k);
        } else {
            self.cond.get_or_insert_with(Box::default).insert(k, l);
        }
    }

    /// Joins every row of `from` into `self`, the smaller group into the larger.
    fn absorb(&mut self, mut from: Self) {
        if from.len() > self.len() {
            std::mem::swap(self, &mut from);
        }
        for (k, l) in from.into_rows() {
            self.join(k, l);
        }
    }

    pub(crate) fn iter(&self) -> GroupIter<'_, K, L> {
        GroupIter {
            always: self.always.iter(),
            cond: self.cond.as_ref().map(|c| c.iter()),
        }
    }

    pub(crate) fn into_rows(self) -> impl Iterator<Item = (K, L)> {
        let always = self
            .always
            .into_vec()
            .into_iter()
            .map(|k| (k, L::top().clone()));
        always.chain(self.cond.into_iter().flat_map(|c| c.into_iter()))
    }
}

/// A group's rows, each key with its value.
pub struct GroupIter<'a, K, L> {
    always: SmallIter<'a, K>,
    cond: Option<ascent::hashbrown::hash_map::Iter<'a, K, L>>,
}

impl<K, L> Clone for GroupIter<'_, K, L> {
    fn clone(&self) -> Self {
        Self {
            always: self.always.clone(),
            cond: self.cond.clone(),
        }
    }
}

impl<'a, K, L: LatTop> Iterator for GroupIter<'a, K, L> {
    type Item = (&'a K, &'a L);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(k) = self.always.next() {
            return Some((k, L::top()));
        }
        self.cond.as_mut()?.next()
    }
}

/// One shard of a [`Common`]: its groups, the groups written through `&self` since the
/// last `freeze` or merge, and in `new`, each row's values below the top, which a rule derived
/// and which are joined only when the shard is flushed ([`LatTop::join_all`]).
pub struct Shard<GK, K, L> {
    pub(crate) groups: Map<GK, Group<K, L>>,
    pub(crate) pending: Mutex<Map<GK, Group<K, L>>>,
    pub(crate) batch: Mutex<Map<(GK, K), Vec<L>>>,
}

impl<GK, K, L> Default for Shard<GK, K, L> {
    fn default() -> Self {
        Self {
            groups: Map::default(),
            pending: Mutex::default(),
            batch: Mutex::default(),
        }
    }
}

impl<GK: Clone + Hash + Eq, K: Clone + Hash + Eq, L: LatTop> Shard<GK, K, L> {
    /// Folds the pending groups in; the group keys that are new, if `rec`.
    pub(crate) fn flush(&mut self, rec: bool) -> Vec<GK> {
        let pending = self
            .pending
            .get_mut()
            .expect("no rule panicked holding a shard");
        let mut added = Vec::new();
        for (gk, g) in pending.drain() {
            match self.groups.entry(gk) {
                Entry::Occupied(e) => e.into_mut().absorb(g),
                Entry::Vacant(e) => {
                    if rec {
                        added.push(e.key().clone());
                    }
                    e.insert(g);
                }
            }
        }
        let batch = self
            .batch
            .get_mut()
            .expect("no rule panicked holding a shard");
        for ((gk, k), ls) in batch.drain() {
            let g = match self.groups.entry(gk) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => {
                    if rec {
                        added.push(e.key().clone());
                    }
                    e.insert(Group::default())
                }
            };
            g.join(k, L::join_all(ls));
        }
        added
    }

    /// Adds `l` to the values of `(gk, k)` to join at the flush, unless the group holds `k` at
    /// the top or `l` is there already; whether it added it.
    pub(crate) fn defer(
        groups: &Map<GK, Group<K, L>>,
        batch: &mut Map<(GK, K), Vec<L>>,
        gk: GK,
        k: K,
        l: L,
    ) -> bool {
        if groups.get(&gk).is_some_and(|g| g.always.contains(&k)) {
            return false;
        }
        let ls = batch.entry((gk, k)).or_default();
        if ls.contains(&l) {
            return false;
        }
        ls.push(l);
        true
    }
}

/// What a shard's merge added: whether it swapped `delta` and `total` (so `total`'s keys must be
/// listed again), and, if asked, the group keys new to `total` and to `delta`.
struct Merged<GK> {
    swapped: bool,
    total: Vec<GK>,
    delta: Vec<GK>,
}

/// The merge of the module doc, on one shard of each version.
fn merge_shard<GK: Clone + Hash + Eq, K: Clone + Hash + Eq, L: LatTop>(
    n: &mut Shard<GK, K, L>,
    d: &mut Shard<GK, K, L>,
    t: &mut Shard<GK, K, L>,
    rec: bool,
) -> Merged<GK> {
    n.flush(false);
    d.flush(false);
    let mut out = Merged {
        swapped: false,
        total: t.flush(rec),
        delta: Vec::new(),
    };
    // `delta` into `total`, the smaller map into the larger: at the start of an SCC `delta`
    // holds every row so far and `total` none.
    if d.groups.len() > t.groups.len() {
        std::mem::swap(&mut d.groups, &mut t.groups);
        out.swapped = true;
    }
    for (gk, g) in d.groups.drain() {
        match t.groups.entry(gk) {
            Entry::Occupied(e) => e.into_mut().absorb(g),
            Entry::Vacant(e) => {
                if rec {
                    out.total.push(e.key().clone());
                }
                e.insert(g);
            }
        }
    }
    // `new` onto `total`, leaving in `delta` the rows that changed, each with its whole value.
    for (gk, ng) in n.groups.drain() {
        match t.groups.get_mut(&gk) {
            None => {
                if rec {
                    out.delta.push(gk.clone());
                }
                d.groups.insert(gk, ng);
            }
            Some(tg) => {
                let mut dg = Group::default();
                for (k, l) in ng.into_rows() {
                    if tg.join(k.clone(), l) {
                        let v = tg.get(&k).expect("a joined row is held").clone();
                        dg.put(k, v);
                    }
                }
                if !dg.is_empty() {
                    if rec {
                        out.delta.push(gk.clone());
                    }
                    d.groups.insert(gk, dg);
                }
            }
        }
    }
    out
}

/// The store's list of group keys by their first column, for an index on that column alone.
pub trait Firsts<GK>: Default + Send + Sync {
    /// Whether the store keeps the list.
    const ON: bool;
    fn add(&mut self, gk: &GK);
    fn clear(&mut self);
}

/// No list: no index is on a proper prefix of the group key but `[]`.
#[derive(Default)]
pub struct NoFirsts;

impl<GK> Firsts<GK> for NoFirsts {
    const ON: bool = false;
    #[inline]
    fn add(&mut self, _: &GK) {}
    #[inline]
    fn clear(&mut self) {}
}

/// For a group key `(a, b)`: every `b` by its `a`.
pub struct ByFirst<A, B> {
    map: Map<A, Vec<B>>,
}

impl<A, B> Default for ByFirst<A, B> {
    fn default() -> Self {
        Self {
            map: Map::default(),
        }
    }
}

impl<A: Clone + Hash + Eq + Send + Sync, B: Clone + Send + Sync> Firsts<(A, B)> for ByFirst<A, B> {
    const ON: bool = true;
    #[inline]
    fn add(&mut self, (a, b): &(A, B)) {
        self.map.entry(a.clone()).or_default().push(b.clone());
    }
    fn clear(&mut self) {
        self.map.clear();
    }
}

/// A relation version's rows: Ascent's `ind_common` for a `#[ds(crate::lat)]` relation, grouped
/// by the columns `G`, listing the groups by first column if `P` is [`ByFirst`], in one shard
/// ([`Ser`]) or many ([`Par`]).
pub struct Common<R: LatRow, G: Cols<R>, P, M> {
    shards: Box<[Shard<G::Key, ValKey<R, G>, R::Lat>]>,
    firsts: P,
    _m: PhantomData<fn() -> M>,
}

impl<R: LatRow, G: Cols<R>, P: Default, M: Mode> Default for Common<R, G, P, M> {
    fn default() -> Self {
        let n = if M::PAR {
            ascent::internal::shards_count()
        } else {
            1
        };
        debug_assert!(n.is_power_of_two());
        Self {
            shards: (0..n).map(|_| Shard::default()).collect(),
            firsts: P::default(),
            _m: PhantomData,
        }
    }
}

impl<R, G, P, M> Common<R, G, P, M>
where
    R: LatRow<Lat: LatTop> + Clone,
    G: Cols<R>,
    P: Firsts<G::Key>,
    M: Mode,
{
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
    fn group(&self, gk: &G::Key) -> Option<&Group<ValKey<R, G>, R::Lat>> {
        self.shards[self.shard_of(gk)].groups.get(gk)
    }

    /// The number of groups.
    #[inline]
    fn keys(&self) -> usize {
        self.shards.iter().map(|s| s.groups.len()).sum()
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.shards.iter().all(|s| s.groups.is_empty())
    }

    /// Joins `row` in; whether its value grew.
    fn insert(&mut self, row: R) -> bool {
        let (gk, k, l) = G::split(row);
        let i = self.shard_of(&gk);
        match self.shards[i].groups.entry(gk) {
            Entry::Occupied(e) => e.into_mut().join(k, l),
            Entry::Vacant(e) => {
                self.firsts.add(e.key());
                e.insert(Group::default()).join(k, l)
            }
        }
    }

    /// A rule's row into `new`, which no rule reads before the merge: a value at the top is
    /// joined now, and any other is deferred to the flush ([`Shard::defer`]). Whether the row
    /// is news to `new`.
    fn insert_new(&mut self, mut row: R) -> bool {
        if row.lat_mut().is_top() {
            return self.insert(row);
        }
        let (gk, k, l) = G::split(row);
        let i = self.shard_of(&gk);
        let s = &mut self.shards[i];
        let batch = s.batch.get_mut().expect("no rule panicked holding a shard");
        Shard::defer(&s.groups, batch, gk, k, l)
    }

    /// [`Common::insert_new`] through `&self`, under `ascent_par!`, where `new`'s groups are
    /// empty and its rows at the top are pending.
    fn insert_shared_new(&self, row: &R) -> bool {
        let (gk, k, l) = G::split(row.clone());
        let s = &self.shards[self.shard_of(&gk)];
        let mut pending = s.pending.lock().expect("no rule panicked holding a shard");
        if l.is_top() {
            return pending.entry(gk).or_default().join(k, l);
        }
        let mut batch = s.batch.lock().expect("no rule panicked holding a shard");
        Shard::defer(&pending, &mut batch, gk, k, l)
    }

    /// Joins `row` into its shard's pending groups; whether its value there grew. Under
    /// `ascent_par!` a version written through `&self` (`new`) is not read until the merge, and
    /// its groups are empty, so that says whether the row is news to it.
    fn insert_shared(&self, row: &R) -> bool {
        let (gk, k, l) = G::split(row.clone());
        let mut p = self.shards[self.shard_of(&gk)]
            .pending
            .lock()
            .expect("no rule panicked holding a shard");
        p.entry(gk).or_default().join(k, l)
    }

    /// Whether the value held at `row`'s key covers its value.
    #[inline]
    fn covers(&self, row: &R) -> bool {
        let (gk, k, l) = G::split_ref(row);
        self.group(&gk)
            .and_then(|g| g.get(&k))
            .is_some_and(|t| l <= t)
    }

    fn for_shards<T: Send>(
        shards: &mut [Shard<G::Key, ValKey<R, G>, R::Lat>],
        f: impl Fn(&mut Shard<G::Key, ValKey<R, G>, R::Lat>) -> T + Sync + Send,
    ) -> Vec<T> {
        if M::PAR {
            shards.par_iter_mut().map(f).collect()
        } else {
            shards.iter_mut().map(f).collect()
        }
    }

    fn flush(&mut self) {
        if self.shards.iter_mut().all(|s| {
            s.pending.get_mut().expect("unpoisoned").is_empty()
                && s.batch.get_mut().expect("unpoisoned").is_empty()
        }) {
            return;
        }
        for gks in Self::for_shards(&mut self.shards, |s| s.flush(P::ON)) {
            for gk in &gks {
                self.firsts.add(gk);
            }
        }
    }

    fn list_firsts(&mut self) {
        if !P::ON {
            return;
        }
        self.firsts.clear();
        for s in self.shards.iter() {
            for gk in s.groups.keys() {
                self.firsts.add(gk);
            }
        }
    }

    /// Moves every row out, one per key, leaving the store empty.
    pub fn take_rows(&mut self) -> Vec<R> {
        self.flush();
        self.firsts.clear();
        let n = self
            .shards
            .iter()
            .flat_map(|s| s.groups.values())
            .map(Group::len)
            .sum();
        let mut rows = Vec::with_capacity(n);
        for s in self.shards.iter_mut() {
            for (gk, g) in std::mem::take(&mut s.groups) {
                rows.extend(g.into_rows().map(|(k, l)| G::join(&gk, k, l)));
            }
        }
        rows
    }
}

impl<R, G, P, M> RelIndexMerge for Common<R, G, P, M>
where
    R: LatRow<Lat: LatTop> + Clone,
    G: Cols<R>,
    P: Firsts<G::Key>,
    M: Mode,
{
    fn move_index_contents(from: &mut Self, to: &mut Self) {
        from.flush();
        to.flush();
        for (f, t) in from.shards.iter_mut().zip(to.shards.iter_mut()) {
            if f.groups.len() > t.groups.len() {
                std::mem::swap(&mut f.groups, &mut t.groups);
            }
            for (gk, g) in f.groups.drain() {
                match t.groups.entry(gk) {
                    Entry::Occupied(e) => e.into_mut().absorb(g),
                    Entry::Vacant(e) => {
                        e.insert(g);
                    }
                }
            }
        }
        from.firsts.clear();
        to.list_firsts();
    }

    fn merge_delta_to_total_new_to_delta(new: &mut Self, delta: &mut Self, total: &mut Self) {
        let shards = new
            .shards
            .iter_mut()
            .zip(delta.shards.iter_mut())
            .zip(total.shards.iter_mut());
        let merge = |((n, d), t): (
            (&mut Shard<_, _, _>, &mut Shard<_, _, _>),
            &mut Shard<_, _, _>,
        )| { merge_shard(n, d, t, P::ON) };
        let merged: Vec<Merged<G::Key>> = if M::PAR {
            new.shards
                .par_iter_mut()
                .zip(delta.shards.par_iter_mut())
                .zip(total.shards.par_iter_mut())
                .map(merge)
                .collect()
        } else {
            shards.map(merge).collect()
        };
        if !P::ON {
            return;
        }
        new.firsts.clear();
        delta.firsts.clear();
        let swapped = merged.iter().any(|m| m.swapped);
        for m in &merged {
            for gk in &m.delta {
                delta.firsts.add(gk);
            }
            if !swapped {
                for gk in &m.total {
                    total.firsts.add(gk);
                }
            }
        }
        if swapped {
            total.list_firsts();
        }
    }
}

impl<R, G, P, M> Freezable for Common<R, G, P, M>
where
    R: LatRow<Lat: LatTop> + Clone,
    G: Cols<R>,
    P: Firsts<G::Key>,
    M: Mode,
{
    fn freeze(&mut self) {
        self.flush();
    }
}

// ---------------------------------------------------------------------------------------------
// The views
// ---------------------------------------------------------------------------------------------

/// The full index of a [`Common`]: whether a row is covered, and the one way rows get in.
#[derive(Default)]
pub struct FullIdx;
/// The index on the group key: the group.
#[derive(Default)]
pub struct GroupIdx;
/// `[]`, when the group key has columns: every group.
#[derive(Default)]
pub struct AllIdx;
/// `[0]`, when the group key is two columns: the groups of the first, through [`ByFirst`].
#[derive(Default)]
pub struct FirstIdx;

impl Freezable for FullIdx {}
impl Freezable for GroupIdx {}
impl Freezable for AllIdx {}
impl Freezable for FirstIdx {}

/// A view of a [`Common`], read or written through `&self`.
pub struct View<'a, I, C>(&'a C, PhantomData<I>);

/// The full index of a [`Common`], written through `&mut`.
pub struct FullMut<'a, C>(&'a mut C);

/// A view written through `&mut`: Ascent's insert into it does nothing, and so does its merge.
pub struct Noop<K, V>(pub(crate) PhantomData<(K, V)>);

impl<K, V> RelIndexWrite for Noop<K, V> {
    type Key = K;
    type Value = V;
    #[inline(always)]
    fn index_insert(&mut self, _: K, _: V) {}
}

impl<K, V> RelIndexMerge for Noop<K, V> {
    #[inline(always)]
    fn move_index_contents(_: &mut Self, _: &mut Self) {}
    #[inline(always)]
    fn merge_delta_to_total_new_to_delta(_: &mut Self, _: &mut Self, _: &mut Self) {}
}

macro_rules! to_view {
    ($idx:ident, [$($b:tt)*], $wkey:ty, $wval:ty) => {
        impl<R, G, P, M> ToRelIndex<Common<R, G, P, M>> for $idx
        where
            R: LatRow<Lat: LatTop> + Clone,
            G: Cols<R>,
            P: Firsts<G::Key>,
            M: Mode,
            $($b)*
        {
            type RelIndex<'a> = View<'a, $idx, Common<R, G, P, M>> where Self: 'a, Common<R, G, P, M>: 'a;
            #[inline(always)]
            fn to_rel_index<'a>(&'a self, c: &'a Common<R, G, P, M>) -> Self::RelIndex<'a> {
                View(c, PhantomData)
            }
            type RelIndexWrite<'a> = Noop<$wkey, $wval> where Self: 'a, Common<R, G, P, M>: 'a;
            #[inline(always)]
            fn to_rel_index_write<'a>(&'a mut self, _: &'a mut Common<R, G, P, M>) -> Self::RelIndexWrite<'a> {
                Noop(PhantomData)
            }
        }

        impl<R, G, P, M> CRelIndexWrite for View<'_, $idx, Common<R, G, P, M>>
        where
            R: LatRow<Lat: LatTop> + Clone,
            G: Cols<R>,
            P: Firsts<G::Key>,
            M: Mode,
            $($b)*
        {
            type Key = $wkey;
            type Value = $wval;
            #[inline(always)]
            fn index_insert(&self, _: $wkey, _: $wval) {}
        }
    };
}
to_view!(GroupIdx, [], G::Key, G::Val);
to_view!(AllIdx, [], (), R);

/// The [`ByFirst`] list of a row `(a, b, c, l)` grouped by `(a, b)`.
pub trait FirstOf {
    type ByFirst;
}

impl<A, B, C, L> FirstOf for (A, B, C, L) {
    type ByFirst = ByFirst<A, B>;
}

// The full index.

impl<R, G, P, M> ToRelIndex<Common<R, G, P, M>> for FullIdx
where
    R: LatRow<Lat: LatTop> + Clone,
    G: Cols<R>,
    P: Firsts<G::Key>,
    M: Mode,
{
    type RelIndex<'a>
        = View<'a, FullIdx, Common<R, G, P, M>>
    where
        Self: 'a,
        Common<R, G, P, M>: 'a;
    #[inline(always)]
    fn to_rel_index<'a>(&'a self, c: &'a Common<R, G, P, M>) -> Self::RelIndex<'a> {
        View(c, PhantomData)
    }
    type RelIndexWrite<'a>
        = FullMut<'a, Common<R, G, P, M>>
    where
        Self: 'a,
        Common<R, G, P, M>: 'a;
    #[inline(always)]
    fn to_rel_index_write<'a>(
        &'a mut self,
        c: &'a mut Common<R, G, P, M>,
    ) -> Self::RelIndexWrite<'a> {
        FullMut(c)
    }
}

impl<'a, R, G, P, M> RelFullIndexRead<'a> for View<'a, FullIdx, Common<R, G, P, M>>
where
    R: LatRow<Lat: LatTop> + Clone,
    G: Cols<R>,
    P: Firsts<G::Key>,
    M: Mode,
{
    type Key = R;
    #[inline]
    fn contains_key(&'a self, row: &R) -> bool {
        self.0.covers(row)
    }
}

impl<R, G, P, M> CRelFullIndexWrite for View<'_, FullIdx, Common<R, G, P, M>>
where
    R: LatRow<Lat: LatTop> + Clone,
    G: Cols<R>,
    P: Firsts<G::Key>,
    M: Mode,
{
    type Key = R;
    type Value = ();
    #[inline]
    fn insert_if_not_present(&self, row: &R, _: ()) -> bool {
        self.0.insert_shared_new(row)
    }
}

impl<R, G, P, M> CRelIndexWrite for View<'_, FullIdx, Common<R, G, P, M>>
where
    R: LatRow<Lat: LatTop> + Clone,
    G: Cols<R>,
    P: Firsts<G::Key>,
    M: Mode,
{
    type Key = R;
    type Value = ();
    #[inline]
    fn index_insert(&self, row: R, _: ()) {
        self.0.insert_shared(&row);
    }
}

impl<R, G, P, M> RelFullIndexWrite for FullMut<'_, Common<R, G, P, M>>
where
    R: LatRow<Lat: LatTop> + Clone,
    G: Cols<R>,
    P: Firsts<G::Key>,
    M: Mode,
{
    type Key = R;
    type Value = ();
    #[inline]
    fn insert_if_not_present(&mut self, row: &R, _: ()) -> bool {
        self.0.insert_new(row.clone())
    }
}

impl<R, G, P, M> RelIndexWrite for FullMut<'_, Common<R, G, P, M>>
where
    R: LatRow<Lat: LatTop> + Clone,
    G: Cols<R>,
    P: Firsts<G::Key>,
    M: Mode,
{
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

/// A sequential iterator as a parallel one that does not split: a small group's rows.
#[derive(Clone)]
pub struct SeqPar<I>(pub(crate) I);

impl<I> ParallelIterator for SeqPar<I>
where
    I: Iterator<Item: Send> + Send,
{
    type Item = I::Item;
    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        consumer.into_folder().consume_iter(self.0).complete()
    }
}

/// The fewest rows a group splits among threads at; a smaller one is read on one.
pub(crate) const PAR_MIN: usize = 64;

/// A group's rows, in parallel if it is large: the groups of a hub function hold hundreds.
pub(crate) fn group_par<'a, K: Clone + Hash + Eq + Sync, L: LatTop>(
    g: &'a Group<K, L>,
) -> impl ParallelIterator<Item = (&'a K, &'a L)> + 'a {
    use ascent::rayon::iter::Either;
    if g.len() < PAR_MIN {
        return Either::Left(SeqPar(g.iter()));
    }
    let always = match &g.always {
        Small::Many(s) => Either::Left(s.par_iter()),
        small => Either::Right(SeqPar(small.iter())),
    }
    .map(|k| (k, L::top()));
    let cond = match g.cond.as_deref() {
        Some(c) => Either::Left(c.par_iter()),
        None => Either::Right(ascent::rayon::iter::empty()),
    };
    Either::Right(always.chain(cond))
}

pub(crate) type GroupsParT<'a, T> =
    ascent::rayon::iter::Either<SeqPar<std::slice::Iter<'a, T>>, ascent::rayon::slice::Iter<'a, T>>;

/// The groups one key of a coarser index lists, in parallel if there are many: a keyed read
/// runs once per row of the clause before it, and rayon splits even a two-element slice.
pub(crate) fn groups_par<T: Sync>(s: &[T]) -> GroupsParT<'_, T> {
    use ascent::rayon::iter::Either;
    if s.len() < PAR_MIN {
        Either::Left(SeqPar(s.iter()))
    } else {
        Either::Right(s.par_iter())
    }
}

/// One group's rows, each mapped by `f`, in parallel if the group is large.
pub struct GroupPar<'a, K, L, O> {
    g: &'a Group<K, L>,
    f: fn((&'a K, &'a L)) -> O,
}

impl<K, L, O> Clone for GroupPar<'_, K, L, O> {
    fn clone(&self) -> Self {
        Self { g: self.g, f: self.f }
    }
}

impl<'a, K: Clone + Hash + Eq + Sync, L: LatTop, O: Send> ParallelIterator for GroupPar<'a, K, L, O> {
    type Item = O;
    fn drive_unindexed<C: UnindexedConsumer<O>>(self, consumer: C) -> C::Result {
        group_par(self.g).map(self.f).drive_unindexed(consumer)
    }
}

type ShardT<R, G> = Shard<<G as Cols<R>>::Key, ValKey<R, G>, <R as LatRow>::Lat>;
type GroupT<R, G> = Group<ValKey<R, G>, <R as LatRow>::Lat>;

/// Every group of a [`Common`], shard by shard.
pub struct Groups<'a, R: LatRow, G: Cols<R>> {
    shards: std::slice::Iter<'a, ShardT<R, G>>,
    cur: Option<ascent::hashbrown::hash_map::Iter<'a, G::Key, GroupT<R, G>>>,
}

impl<R: LatRow, G: Cols<R>> Clone for Groups<'_, R, G> {
    fn clone(&self) -> Self {
        Self {
            shards: self.shards.clone(),
            cur: self.cur.clone(),
        }
    }
}

impl<'a, R: LatRow, G: Cols<R>> Iterator for Groups<'a, R, G> {
    type Item = (&'a G::Key, &'a GroupT<R, G>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(g) = self.cur.as_mut().and_then(Iterator::next) {
                return Some(g);
            }
            self.cur = Some(self.shards.next()?.groups.iter());
        }
    }
}

fn groups<R: LatRow, G: Cols<R>, P, M>(c: &Common<R, G, P, M>) -> Groups<'_, R, G> {
    Groups {
        shards: c.shards.iter(),
        cur: None,
    }
}

/// A group's rows as Ascent's index on the group key gives them.
pub type ValIterG<'a, R, G> = std::iter::Map<
    GroupIter<'a, ValKey<R, G>, <R as LatRow>::Lat>,
    fn((&'a ValKey<R, G>, &'a <R as LatRow>::Lat)) -> <<G as Cols<R>>::Val as LatRow>::Refs<'a>,
>;

fn group_vals<'a, R: LatRow<Lat: LatTop> + 'a, G: Cols<R>>(
    g: &'a GroupT<R, G>,
) -> ValIterG<'a, R, G>
where
    ValKey<R, G>: Clone + Hash + Eq,
{
    g.iter().map(val_refs::<G::Val> as fn(_) -> _)
}

/// A group's rows as Ascent's index on the group key gives them, in parallel.
pub type ValParG<'a, R, G> = GroupPar<
    'a,
    ValKey<R, G>,
    <R as LatRow>::Lat,
    <<G as Cols<R>>::Val as LatRow>::Refs<'a>,
>;

fn group_vals_par<'a, R: LatRow<Lat: LatTop> + 'a, G: Cols<R>>(g: &'a GroupT<R, G>) -> ValParG<'a, R, G> {
    GroupPar { g, f: val_refs::<G::Val> as fn(_) -> _ }
}

// The index on the group key.

impl<'a, R, G, P, M> RelIndexRead<'a> for View<'a, GroupIdx, Common<R, G, P, M>>
where
    R: LatRow<Lat: LatTop> + Clone + 'a,
    G: Cols<R> + 'a,
    P: Firsts<G::Key>,
    M: Mode,
{
    type Key = G::Key;
    type Value = <G::Val as LatRow>::Refs<'a>;
    type IteratorType = ValIterG<'a, R, G>;
    #[inline]
    fn index_get(&'a self, gk: &G::Key) -> Option<Self::IteratorType> {
        Some(group_vals::<R, G>(self.0.group(gk)?))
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

/// Every group key with its rows, for [`RelIndexReadAll`] on the group index.
pub struct GroupsVals<'a, R: LatRow, G: Cols<R>>(Groups<'a, R, G>);

impl<'a, R: LatRow<Lat: LatTop> + 'a, G: Cols<R> + 'a> Iterator for GroupsVals<'a, R, G> {
    type Item = (&'a G::Key, ValIterG<'a, R, G>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let (gk, g) = self.0.next()?;
        Some((gk, group_vals::<R, G>(g)))
    }
}

impl<'a, R, G, P, M> RelIndexReadAll<'a> for View<'a, GroupIdx, Common<R, G, P, M>>
where
    R: LatRow<Lat: LatTop> + Clone + 'a,
    G: Cols<R> + 'a,
    P: Firsts<G::Key>,
    M: Mode,
{
    type Key = &'a G::Key;
    type Value = <G::Val as LatRow>::Refs<'a>;
    type ValueIteratorType = ValIterG<'a, R, G>;
    type AllIteratorType = GroupsVals<'a, R, G>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        GroupsVals(groups(self.0))
    }
}

impl<'a, R, G, P, M> CRelIndexRead<'a> for View<'a, GroupIdx, Common<R, G, P, M>>
where
    R: LatRow<Lat: LatTop, Key: Sync> + Clone + Sync + 'a,
    G: Cols<R> + 'a,
    <G::Val as LatRow>::Refs<'a>: Send,
    P: Firsts<G::Key>,
    M: Mode,
{
    type Key = G::Key;
    type Value = <G::Val as LatRow>::Refs<'a>;
    type IteratorType = ValParG<'a, R, G>;
    #[inline]
    fn c_index_get(&'a self, gk: &G::Key) -> Option<Self::IteratorType> {
        Some(group_vals_par::<R, G>(self.0.group(gk)?))
    }
}

/// Every group key with its rows, in parallel over the shards and their groups.
pub struct GroupsPar<'a, R: LatRow, G: Cols<R>>(&'a [ShardT<R, G>]);

impl<'a, R, G> ParallelIterator for GroupsPar<'a, R, G>
where
    R: LatRow<Lat: LatTop> + 'a,
    G: Cols<R> + 'a,
    <G::Val as LatRow>::Refs<'a>: Send,
{
    type Item = (&'a G::Key, ValParG<'a, R, G>);
    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        self.0
            .par_iter()
            .flat_map(|s| {
                s.groups
                    .par_iter()
                    .map(|(gk, g)| (gk, group_vals_par::<R, G>(g)))
            })
            .drive_unindexed(consumer)
    }
}

impl<'a, R, G, P, M> CRelIndexReadAll<'a> for View<'a, GroupIdx, Common<R, G, P, M>>
where
    R: LatRow<Lat: LatTop> + Clone + Sync + 'a,
    G: Cols<R> + 'a,
    <G::Val as LatRow>::Refs<'a>: Send,
    P: Firsts<G::Key>,
    M: Mode,
{
    type Key = &'a G::Key;
    type Value = <G::Val as LatRow>::Refs<'a>;
    type ValueIteratorType = ValParG<'a, R, G>;
    type AllIteratorType = GroupsPar<'a, R, G>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        GroupsPar(&self.0.shards)
    }
}

// `[]`, over groups keyed by some columns.

/// Every row of a [`Common`], borrowed column by column.
pub struct AllRows<'a, R: LatRow, G: Cols<R>> {
    groups: Groups<'a, R, G>,
    cur: Option<(&'a G::Key, GroupIter<'a, ValKey<R, G>, R::Lat>)>,
}

impl<R: LatRow, G: Cols<R>> Clone for AllRows<'_, R, G> {
    fn clone(&self) -> Self {
        Self {
            groups: self.groups.clone(),
            cur: self.cur.clone(),
        }
    }
}

impl<'a, R: LatRow<Lat: LatTop> + 'a, G: Cols<R>> Iterator for AllRows<'a, R, G> {
    type Item = R::Refs<'a>;
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((gk, it)) = &mut self.cur
                && let Some((k, l)) = it.next()
            {
                return Some(G::refs(gk, k, l));
            }
            let (gk, g) = self.groups.next()?;
            self.cur = Some((gk, g.iter()));
        }
    }
}

impl<'a, R, G, P, M> RelIndexRead<'a> for View<'a, AllIdx, Common<R, G, P, M>>
where
    R: LatRow<Lat: LatTop> + Clone + 'a,
    G: Cols<R> + 'a,
    P: Firsts<G::Key>,
    M: Mode,
{
    type Key = ();
    type Value = R::Refs<'a>;
    type IteratorType = AllRows<'a, R, G>;
    #[inline]
    fn index_get(&'a self, (): &()) -> Option<Self::IteratorType> {
        (!self.0.is_empty()).then(|| AllRows {
            groups: groups(self.0),
            cur: None,
        })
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

impl<'a, R, G, P, M> RelIndexReadAll<'a> for View<'a, AllIdx, Common<R, G, P, M>>
where
    R: LatRow<Lat: LatTop> + Clone + 'a,
    G: Cols<R> + 'a,
    P: Firsts<G::Key>,
    M: Mode,
{
    type Key = ();
    type Value = R::Refs<'a>;
    type ValueIteratorType = AllRows<'a, R, G>;
    type AllIteratorType = std::option::IntoIter<((), AllRows<'a, R, G>)>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        self.index_get(&()).map(|rows| ((), rows)).into_iter()
    }
}

/// Every row of a [`Common`], in parallel over the shards and their groups.
pub struct AllPar<'a, R: LatRow, G: Cols<R>>(&'a [ShardT<R, G>]);

impl<R: LatRow, G: Cols<R>> Clone for AllPar<'_, R, G> {
    fn clone(&self) -> Self {
        Self(self.0)
    }
}

impl<'a, R, G> ParallelIterator for AllPar<'a, R, G>
where
    R: LatRow<Lat: LatTop> + 'a,
    G: Cols<R> + 'a,
    R::Refs<'a>: Send,
{
    type Item = R::Refs<'a>;
    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        self.0
            .par_iter()
            .flat_map(|s| {
                s.groups
                    .par_iter()
                    .flat_map(|(gk, g)| group_par(g).map(move |(k, l)| G::refs(gk, k, l)))
            })
            .drive_unindexed(consumer)
    }
}

impl<'a, R, G, P, M> CRelIndexRead<'a> for View<'a, AllIdx, Common<R, G, P, M>>
where
    R: LatRow<Lat: LatTop> + Clone + Sync + 'a,
    G: Cols<R> + 'a,
    R::Refs<'a>: Send,
    P: Firsts<G::Key>,
    M: Mode,
{
    type Key = ();
    type Value = R::Refs<'a>;
    type IteratorType = AllPar<'a, R, G>;
    #[inline]
    fn c_index_get(&'a self, (): &()) -> Option<Self::IteratorType> {
        (!self.0.is_empty()).then_some(AllPar(&self.0.shards))
    }
}

impl<'a, R, G, P, M> CRelIndexReadAll<'a> for View<'a, AllIdx, Common<R, G, P, M>>
where
    R: LatRow<Lat: LatTop> + Clone + Sync + 'a,
    G: Cols<R> + 'a,
    R::Refs<'a>: Send,
    P: Firsts<G::Key>,
    M: Mode,
{
    type Key = ();
    type Value = R::Refs<'a>;
    type ValueIteratorType = AllPar<'a, R, G>;
    type AllIteratorType = ascent::rayon::option::IntoIter<((), AllPar<'a, R, G>)>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        self.c_index_get(&()).map(|rows| ((), rows)).into_par_iter()
    }
}

// `[0]`, over groups keyed by two columns.

/// A group's value `(V, L)` with a column `B` put first: the rows of `[0]` over groups keyed by
/// `(A, B)`.
pub trait Prepend<B>: LatRow {
    type Out: LatRow;
    fn refs<'a>(b: &'a B, k: &'a Self::Key, l: &'a Self::Lat) -> <Self::Out as LatRow>::Refs<'a>
    where
        Self: 'a,
        B: 'a;
}

impl<B: Clone + Hash + Eq, V: Clone + Hash + Eq, L: Lattice + Clone> Prepend<B> for (V, L) {
    type Out = (B, V, L);
    #[inline]
    fn refs<'a>(b: &'a B, (v,): &'a (V,), l: &'a L) -> (&'a B, &'a V, &'a L)
    where
        Self: 'a,
        B: 'a,
    {
        (b, v, l)
    }
}

/// The rows of the groups `(a, b)` of one `a`, each with its `b` first.
pub struct FirstRows<'a, R: LatRow, G: Cols<R>, A, B, M> {
    c: &'a Common<R, G, ByFirst<A, B>, M>,
    a: &'a A,
    bs: std::slice::Iter<'a, B>,
    cur: Option<(&'a B, GroupIter<'a, ValKey<R, G>, R::Lat>)>,
}

impl<R: LatRow, G: Cols<R>, A, B, M> Clone for FirstRows<'_, R, G, A, B, M> {
    fn clone(&self) -> Self {
        Self {
            c: self.c,
            a: self.a,
            bs: self.bs.clone(),
            cur: self.cur.clone(),
        }
    }
}

type FirstOut<R, G, B> = <<G as Cols<R>>::Val as Prepend<B>>::Out;

impl<'a, R, G, A, B, M> Iterator for FirstRows<'a, R, G, A, B, M>
where
    R: LatRow<Lat: LatTop> + Clone + 'a,
    G: Cols<R, Key = (A, B), Val: Prepend<B>> + 'a,
    A: Clone + Hash + Eq + Send + Sync + 'a,
    B: Clone + Hash + Eq + Send + Sync + 'a,
    M: Mode,
{
    type Item = <FirstOut<R, G, B> as LatRow>::Refs<'a>;
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((b, it)) = &mut self.cur
                && let Some((k, l)) = it.next()
            {
                return Some(<G::Val as Prepend<B>>::refs(b, k, l));
            }
            let b = self.bs.next()?;
            let g = self
                .c
                .group(&(self.a.clone(), b.clone()))
                .expect("a listed group is held");
            self.cur = Some((b, g.iter()));
        }
    }
}

impl<R, G, A, B, M> ToRelIndex<Common<R, G, ByFirst<A, B>, M>> for FirstIdx
where
    R: LatRow<Lat: LatTop> + Clone,
    G: Cols<R, Key = (A, B), Val: Prepend<B>>,
    A: Clone + Hash + Eq + Send + Sync,
    B: Clone + Hash + Eq + Send + Sync,
    M: Mode,
{
    type RelIndex<'a>
        = View<'a, FirstIdx, Common<R, G, ByFirst<A, B>, M>>
    where
        Self: 'a,
        Common<R, G, ByFirst<A, B>, M>: 'a;
    #[inline(always)]
    fn to_rel_index<'a>(&'a self, c: &'a Common<R, G, ByFirst<A, B>, M>) -> Self::RelIndex<'a> {
        View(c, PhantomData)
    }
    type RelIndexWrite<'a>
        = Noop<(A,), FirstOut<R, G, B>>
    where
        Self: 'a,
        Common<R, G, ByFirst<A, B>, M>: 'a;
    #[inline(always)]
    fn to_rel_index_write<'a>(
        &'a mut self,
        _: &'a mut Common<R, G, ByFirst<A, B>, M>,
    ) -> Self::RelIndexWrite<'a> {
        Noop(PhantomData)
    }
}

impl<R, G, A, B, M> CRelIndexWrite for View<'_, FirstIdx, Common<R, G, ByFirst<A, B>, M>>
where
    R: LatRow<Lat: LatTop> + Clone,
    G: Cols<R, Key = (A, B), Val: Prepend<B>>,
    A: Clone + Hash + Eq + Send + Sync,
    B: Clone + Hash + Eq + Send + Sync,
    M: Mode,
{
    type Key = (A,);
    type Value = FirstOut<R, G, B>;
    #[inline(always)]
    fn index_insert(&self, _: (A,), _: FirstOut<R, G, B>) {}
}

impl<'a, R, G, A, B, M> View<'a, FirstIdx, Common<R, G, ByFirst<A, B>, M>>
where
    R: LatRow<Lat: LatTop> + Clone + 'a,
    G: Cols<R, Key = (A, B), Val: Prepend<B>> + 'a,
    A: Clone + Hash + Eq + Send + Sync + 'a,
    B: Clone + Hash + Eq + Send + Sync + 'a,
    M: Mode,
{
    #[inline]
    fn rows(&self, a: &'a A, bs: &'a [B]) -> FirstRows<'a, R, G, A, B, M> {
        FirstRows {
            c: self.0,
            a,
            bs: bs.iter(),
            cur: None,
        }
    }
}

impl<'a, R, G, A, B, M> RelIndexRead<'a> for View<'a, FirstIdx, Common<R, G, ByFirst<A, B>, M>>
where
    R: LatRow<Lat: LatTop> + Clone + 'a,
    G: Cols<R, Key = (A, B), Val: Prepend<B>> + 'a,
    A: Clone + Hash + Eq + Send + Sync + 'a,
    B: Clone + Hash + Eq + Send + Sync + 'a,
    M: Mode,
{
    type Key = (A,);
    type Value = <FirstOut<R, G, B> as LatRow>::Refs<'a>;
    type IteratorType = FirstRows<'a, R, G, A, B, M>;
    #[inline]
    fn index_get(&'a self, (a,): &(A,)) -> Option<Self::IteratorType> {
        let (a, bs) = self.0.firsts.map.get_key_value(a)?;
        Some(self.rows(a, bs))
    }
    #[inline]
    fn len_estimate(&'a self) -> usize {
        self.0.firsts.map.len()
    }
    #[inline]
    fn is_empty(&'a self) -> bool {
        self.0.firsts.map.is_empty()
    }
}

/// Every first column with the rows of its groups.
pub struct FirstsAll<'a, R: LatRow, G: Cols<R>, A, B, M> {
    view: View<'a, FirstIdx, Common<R, G, ByFirst<A, B>, M>>,
    it: ascent::hashbrown::hash_map::Iter<'a, A, Vec<B>>,
}

impl<'a, R, G, A, B, M> Iterator for FirstsAll<'a, R, G, A, B, M>
where
    R: LatRow<Lat: LatTop> + Clone + 'a,
    G: Cols<R, Key = (A, B), Val: Prepend<B>> + 'a,
    A: Clone + Hash + Eq + Send + Sync + 'a,
    B: Clone + Hash + Eq + Send + Sync + 'a,
    M: Mode,
{
    type Item = ((&'a A,), FirstRows<'a, R, G, A, B, M>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let (a, bs) = self.it.next()?;
        Some(((a,), self.view.rows(a, bs)))
    }
}

impl<'a, R, G, A, B, M> RelIndexReadAll<'a> for View<'a, FirstIdx, Common<R, G, ByFirst<A, B>, M>>
where
    R: LatRow<Lat: LatTop> + Clone + 'a,
    G: Cols<R, Key = (A, B), Val: Prepend<B>> + 'a,
    A: Clone + Hash + Eq + Send + Sync + 'a,
    B: Clone + Hash + Eq + Send + Sync + 'a,
    M: Mode,
{
    type Key = (&'a A,);
    type Value = <FirstOut<R, G, B> as LatRow>::Refs<'a>;
    type ValueIteratorType = FirstRows<'a, R, G, A, B, M>;
    type AllIteratorType = FirstsAll<'a, R, G, A, B, M>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        FirstsAll {
            view: View(self.0, PhantomData),
            it: self.0.firsts.map.iter(),
        }
    }
}

impl<'a, R, G, A, B, M> CRelIndexRead<'a> for View<'a, FirstIdx, Common<R, G, ByFirst<A, B>, M>>
where
    R: LatRow<Lat: LatTop> + Clone + Sync + 'a,
    G: Cols<R, Key = (A, B), Val: Prepend<B>> + 'a,
    A: Clone + Hash + Eq + Send + Sync + 'a,
    B: Clone + Hash + Eq + Send + Sync + 'a,
    M: Mode,
    <FirstOut<R, G, B> as LatRow>::Refs<'a>: Send,
{
    type Key = (A,);
    type Value = <FirstOut<R, G, B> as LatRow>::Refs<'a>;
    type IteratorType = FirstPar<'a, R, G, A, B, M>;
    #[inline]
    fn c_index_get(&'a self, (a,): &(A,)) -> Option<Self::IteratorType> {
        let (a, bs) = self.0.firsts.map.get_key_value(a)?;
        Some(FirstPar { c: self.0, a, bs })
    }
}

/// The rows of the groups `(a, b)` of one `a`, each with its `b` first, in parallel over the
/// groups and over the rows of a large one.
pub struct FirstPar<'a, R: LatRow, G: Cols<R>, A, B, M> {
    c: &'a Common<R, G, ByFirst<A, B>, M>,
    a: &'a A,
    bs: &'a [B],
}

impl<R: LatRow, G: Cols<R>, A, B, M> Clone for FirstPar<'_, R, G, A, B, M> {
    fn clone(&self) -> Self {
        Self { c: self.c, a: self.a, bs: self.bs }
    }
}

impl<'a, R, G, A, B, M> ParallelIterator for FirstPar<'a, R, G, A, B, M>
where
    R: LatRow<Lat: LatTop> + Clone + Sync + 'a,
    G: Cols<R, Key = (A, B), Val: Prepend<B>> + 'a,
    A: Clone + Hash + Eq + Send + Sync + 'a,
    B: Clone + Hash + Eq + Send + Sync + 'a,
    M: Mode,
    <FirstOut<R, G, B> as LatRow>::Refs<'a>: Send,
{
    type Item = <FirstOut<R, G, B> as LatRow>::Refs<'a>;
    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        let (c, a) = (self.c, self.a);
        groups_par(self.bs)
            .flat_map(|b| {
                let g = c.group(&(a.clone(), b.clone())).expect("a listed group is held");
                group_par(g).map(move |(k, l)| <G::Val as Prepend<B>>::refs(b, k, l))
            })
            .drive_unindexed(consumer)
    }
}

/// Every first column with the rows of its groups, in parallel over the first columns.
pub struct FirstsPar<'a, R: LatRow, G: Cols<R>, A, B, M>(&'a Common<R, G, ByFirst<A, B>, M>);

impl<'a, R, G, A, B, M> ParallelIterator for FirstsPar<'a, R, G, A, B, M>
where
    R: LatRow<Lat: LatTop> + Clone + Sync + 'a,
    G: Cols<R, Key = (A, B), Val: Prepend<B>> + 'a,
    A: Clone + Hash + Eq + Send + Sync + 'a,
    B: Clone + Hash + Eq + Send + Sync + 'a,
    M: Mode,
    <FirstOut<R, G, B> as LatRow>::Refs<'a>: Send,
{
    type Item = ((&'a A,), FirstPar<'a, R, G, A, B, M>);
    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        let c = self.0;
        c.firsts
            .map
            .par_iter()
            .map(|(a, bs)| {
((a,), FirstPar { c, a, bs })
            })
            .drive_unindexed(consumer)
    }
}

impl<'a, R, G, A, B, M> CRelIndexReadAll<'a> for View<'a, FirstIdx, Common<R, G, ByFirst<A, B>, M>>
where
    R: LatRow<Lat: LatTop> + Clone + Sync + 'a,
    G: Cols<R, Key = (A, B), Val: Prepend<B>> + 'a,
    A: Clone + Hash + Eq + Send + Sync + 'a,
    B: Clone + Hash + Eq + Send + Sync + 'a,
    M: Mode,
    <FirstOut<R, G, B> as LatRow>::Refs<'a>: Send,
{
    type Key = (&'a A,);
    type Value = <FirstOut<R, G, B> as LatRow>::Refs<'a>;
    type ValueIteratorType = FirstPar<'a, R, G, A, B, M>;
    type AllIteratorType = FirstsPar<'a, R, G, A, B, M>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        FirstsPar(self.0)
    }
}

// ---------------------------------------------------------------------------------------------
// The relation's field
// ---------------------------------------------------------------------------------------------

/// The field of a `#[ds(crate::lat)]` relation under `ascent!`. A run's insertions only count
/// here ([`LatRel::derived`]); the rows are the seeds put in before a run, and after one, the
/// rows its program's `collect_lat_rows` moves out of the store, one per key. Reads as a slice.
pub struct LatRel<T> {
    rows: Vec<T>,
    derived: usize,
}

impl<T> Default for LatRel<T> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            derived: 0,
        }
    }
}

impl<T> LatRel<T> {
    /// Ascent's push of a derived row: counts it. The row is in the store.
    #[inline(always)]
    pub fn push(&mut self, _: T) {
        self.derived += 1;
    }

    /// How many times a run found a row news.
    pub fn derived(&self) -> usize {
        self.derived
    }

    /// The rows, to seed more before a run.
    pub fn rows_mut(&mut self) -> &mut Vec<T> {
        &mut self.rows
    }

    /// Takes the rows a run left in the store, if it left any: a run moves the seeds into
    /// the store too, so they are among them.
    pub fn collect(&mut self, rows: Vec<T>) {
        if !rows.is_empty() {
            self.rows = rows;
        }
    }
}

impl<T> Deref for LatRel<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.rows
    }
}

impl<'a, T> IntoIterator for &'a LatRel<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.rows.iter()
    }
}

impl<T> IntoIterator for LatRel<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;
    fn into_iter(self) -> Self::IntoIter {
        self.rows.into_iter()
    }
}

/// Seeds rows.
impl<T> Extend<T> for LatRel<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, rows: I) {
        self.rows.extend(rows);
    }
}

impl<T> FromIterator<T> for LatRel<T> {
    fn from_iter<I: IntoIterator<Item = T>>(rows: I) -> Self {
        Self {
            rows: rows.into_iter().collect(),
            derived: 0,
        }
    }
}

impl<T> ctadl_index::index_engine::Rows<T> for LatRel<T> {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn stream(&self) -> Box<dyn streaming_iterator::StreamingIterator<Item = T> + '_> {
        Box::new(streaming_iterator::convert_ref(self.rows.iter()))
    }
}

impl<T: std::fmt::Debug> std::fmt::Debug for LatRel<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.rows.iter()).finish()
    }
}

/// [`LatRel`] for `ascent_par!`, whose push goes through `&self`, and whose seeds Ascent reads
/// by position.
pub struct CLatRel<T> {
    rows: Vec<T>,
    derived: AtomicUsize,
}

impl<T> Default for CLatRel<T> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            derived: AtomicUsize::new(0),
        }
    }
}

impl<T> CLatRel<T> {
    /// Ascent's push of a derived row: counts it, and returns the count before.
    #[inline(always)]
    pub fn push(&self, _: T) -> usize {
        self.derived.fetch_add(1, Ordering::Relaxed)
    }

    /// The number of seeds, or of rows collected after a run.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// [`LatRel::collect`].
    pub fn collect(&mut self, rows: Vec<T>) {
        if !rows.is_empty() {
            self.rows = rows;
        }
    }
}

impl<T> Index<usize> for CLatRel<T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        &self.rows[i]
    }
}

impl<T> IntoIterator for CLatRel<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;
    fn into_iter(self) -> Self::IntoIter {
        self.rows.into_iter()
    }
}

impl<T> FromIterator<T> for CLatRel<T> {
    fn from_iter<I: IntoIterator<Item = T>>(rows: I) -> Self {
        Self {
            rows: rows.into_iter().collect(),
            derived: AtomicUsize::new(0),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// An index with a copy of its own, for columns that are no prefix of the group key: the rows by
// those columns, each row's other columns `V` (the lattice value last) by the rest of its key.
// ---------------------------------------------------------------------------------------------

/// An index on some of the key columns: the rows by those columns, each row's other columns `V`
/// (the lattice value last) by the rest of its key.
pub struct LatIndex<IK, V: LatRow> {
    map: Map<IK, Map<V::Key, V::Lat>>,
}

impl<IK, V: LatRow> Default for LatIndex<IK, V> {
    fn default() -> Self {
        Self {
            map: Map::default(),
        }
    }
}

impl<IK: Clone + Hash + Eq, V: LatRow> LatIndex<IK, V> {
    #[inline]
    fn insert(&mut self, ik: IK, v: V) {
        let (k, l) = v.split();
        join_at(self.map.entry(ik).or_default(), k, l);
    }
}

impl<IK: Clone + Hash + Eq, V: LatRow> RelIndexWrite for LatIndex<IK, V> {
    type Key = IK;
    type Value = V;
    #[inline]
    fn index_insert(&mut self, ik: IK, v: V) {
        self.insert(ik, v);
    }
}

impl<IK: Clone + Hash + Eq, V: LatRow> RelIndexMerge for LatIndex<IK, V> {
    fn move_index_contents(from: &mut Self, to: &mut Self) {
        if from.map.len() > to.map.len() {
            std::mem::swap(&mut from.map, &mut to.map);
        }
        for (ik, mut rows) in from.map.drain() {
            match to.map.entry(ik) {
                Entry::Occupied(mut e) => join_rows(&mut rows, e.get_mut()),
                Entry::Vacant(e) => {
                    e.insert(rows);
                }
            }
        }
    }
    fn merge_delta_to_total_new_to_delta(new: &mut Self, delta: &mut Self, total: &mut Self) {
        Self::move_index_contents(delta, total);
        for (ik, rows) in new.map.drain() {
            let t = total.map.get_mut(&ik);
            match t {
                None => {
                    delta.map.insert(ik, rows);
                }
                Some(t) => {
                    let mut changed = Map::default();
                    for (k, l) in rows {
                        match t.get_mut(&k) {
                            Some(tl) => {
                                if tl.join_mut(l) {
                                    changed.insert(k, tl.clone());
                                }
                            }
                            None => {
                                changed.insert(k, l);
                            }
                        }
                    }
                    if !changed.is_empty() {
                        delta.map.insert(ik, changed);
                    }
                }
            }
        }
    }
}

impl<IK, V: LatRow> Freezable for LatIndex<IK, V> {}

type ValIter<'a, V> = std::iter::Map<
    ascent::hashbrown::hash_map::Iter<'a, <V as LatRow>::Key, <V as LatRow>::Lat>,
    fn((&'a <V as LatRow>::Key, &'a <V as LatRow>::Lat)) -> <V as LatRow>::Refs<'a>,
>;

fn val_refs<'a, V: LatRow + 'a>((k, l): (&'a V::Key, &'a V::Lat)) -> V::Refs<'a> {
    V::refs(k, l)
}

impl<'a, IK: Hash + Eq + 'a, V: LatRow + 'a> RelIndexRead<'a> for LatIndex<IK, V>
where
    V::Refs<'a>: 'a,
{
    type Key = IK;
    type Value = V::Refs<'a>;
    type IteratorType = ValIter<'a, V>;

    #[inline]
    fn index_get(&'a self, ik: &IK) -> Option<Self::IteratorType> {
        let rows = self.map.get(ik)?;
        Some(rows.iter().map(val_refs::<V> as fn(_) -> _))
    }

    #[inline]
    fn len_estimate(&'a self) -> usize {
        self.map.len()
    }

    #[inline]
    fn is_empty(&'a self) -> bool {
        self.map.is_empty()
    }
}

type AllIter<'a, IK, V> = std::iter::Map<
    ascent::hashbrown::hash_map::Iter<'a, IK, Map<<V as LatRow>::Key, <V as LatRow>::Lat>>,
    fn((&'a IK, &'a Map<<V as LatRow>::Key, <V as LatRow>::Lat>)) -> (&'a IK, ValIter<'a, V>),
>;

fn key_rows<'a, IK, V: LatRow + 'a>(
    (ik, rows): (&'a IK, &'a Map<V::Key, V::Lat>),
) -> (&'a IK, ValIter<'a, V>) {
    (ik, rows.iter().map(val_refs::<V> as fn(_) -> _))
}

impl<'a, IK: Hash + Eq + 'a, V: LatRow + 'a> RelIndexReadAll<'a> for LatIndex<IK, V>
where
    V::Refs<'a>: 'a,
{
    type Key = &'a IK;
    type Value = V::Refs<'a>;
    type ValueIteratorType = ValIter<'a, V>;
    type AllIteratorType = AllIter<'a, IK, V>;

    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        self.map.iter().map(key_rows::<IK, V> as fn(_) -> _)
    }
}

macro_rules! to_rel_index_self {
    ([$($g:tt)*] $ty:ty) => {
        impl<R, $($g)*> ToRelIndex<R> for $ty {
            type RelIndex<'a> = &'a Self where Self: 'a, R: 'a;
            #[inline(always)]
            fn to_rel_index<'a>(&'a self, _rel: &'a R) -> Self::RelIndex<'a> {
                self
            }
            type RelIndexWrite<'a> = &'a mut Self where Self: 'a, R: 'a;
            #[inline(always)]
            fn to_rel_index_write<'a>(&'a mut self, _rel: &'a mut R) -> Self::RelIndexWrite<'a> {
                self
            }
        }
    };
}
to_rel_index_self!([IK, V: LatRow] LatIndex<IK, V>);
to_rel_index_self!([IK, V: LatRow] CLatIndex<IK, V>);

/// The shard of `k` among `n`, a power of two: the bits just below the top 7, which
/// hashbrown keeps for its control bytes, so a shard's keys still spread over its buckets.
#[inline]
pub(crate) fn shard_index<K: Hash>(k: &K, n: usize) -> usize {
    let h = Fx::default().hash_one(k);
    (h << 7).checked_shr(64 - n.trailing_zeros()).unwrap_or(0) as usize
}

fn shards<S: Default>() -> Box<[S]> {
    let n = ascent::internal::shards_count();
    debug_assert!(n.is_power_of_two());
    (0..n).map(|_| S::default()).collect()
}

/// One shard of a [`CLatIndex`]: its rows, and the rows written this iteration.
pub struct IndexShard<IK, V: LatRow> {
    rows: LatIndex<IK, V>,
    pending: Mutex<Vec<(IK, V)>>,
}

impl<IK, V: LatRow> Default for IndexShard<IK, V> {
    fn default() -> Self {
        Self {
            rows: LatIndex::default(),
            pending: Mutex::default(),
        }
    }
}

impl<IK: Clone + Hash + Eq, V: LatRow> IndexShard<IK, V> {
    fn flush(&mut self) {
        let pending = self
            .pending
            .get_mut()
            .expect("no rule panicked holding a shard");
        for (ik, v) in pending.drain(..) {
            self.rows.insert(ik, v);
        }
    }
}

/// [`LatIndex`] for `ascent_par!`.
pub struct CLatIndex<IK, V: LatRow> {
    shards: Box<[IndexShard<IK, V>]>,
}

impl<IK, V: LatRow> Default for CLatIndex<IK, V> {
    fn default() -> Self {
        Self { shards: shards() }
    }
}

impl<IK: Hash, V: LatRow> CLatIndex<IK, V> {
    #[inline]
    fn shard(&self, ik: &IK) -> &IndexShard<IK, V> {
        &self.shards[shard_index(ik, self.shards.len())]
    }
}

impl<IK: Clone + Hash + Eq + Send, V: LatRow + Send> CLatIndex<IK, V>
where
    V::Key: Send,
    V::Lat: Send,
{
    fn flush(&mut self) {
        self.shards.par_iter_mut().for_each(IndexShard::flush);
    }
}

impl<IK: Clone + Hash + Eq, V: LatRow> CRelIndexWrite for CLatIndex<IK, V> {
    type Key = IK;
    type Value = V;
    #[inline]
    fn index_insert(&self, ik: IK, v: V) {
        self.shard(&ik)
            .pending
            .lock()
            .expect("no rule panicked holding a shard")
            .push((ik, v));
    }
}

impl<IK: Clone + Hash + Eq, V: LatRow> RelIndexWrite for CLatIndex<IK, V> {
    type Key = IK;
    type Value = V;
    #[inline]
    fn index_insert(&mut self, ik: IK, v: V) {
        let i = shard_index(&ik, self.shards.len());
        self.shards[i].rows.insert(ik, v);
    }
}

impl<IK: Clone + Hash + Eq + Send, V: LatRow + Send> RelIndexMerge for CLatIndex<IK, V>
where
    V::Key: Send,
    V::Lat: Send,
{
    fn move_index_contents(from: &mut Self, to: &mut Self) {
        from.shards
            .par_iter_mut()
            .zip(to.shards.par_iter_mut())
            .for_each(|(f, t)| {
                f.flush();
                t.flush();
                LatIndex::move_index_contents(&mut f.rows, &mut t.rows);
            });
    }
    fn merge_delta_to_total_new_to_delta(new: &mut Self, delta: &mut Self, total: &mut Self) {
        new.shards
            .par_iter_mut()
            .zip(delta.shards.par_iter_mut())
            .zip(total.shards.par_iter_mut())
            .for_each(|((n, d), t)| {
                n.flush();
                d.flush();
                t.flush();
                LatIndex::merge_delta_to_total_new_to_delta(&mut n.rows, &mut d.rows, &mut t.rows);
            });
    }
}

impl<IK: Clone + Hash + Eq + Send, V: LatRow + Send> Freezable for CLatIndex<IK, V>
where
    V::Key: Send,
    V::Lat: Send,
{
    fn freeze(&mut self) {
        self.flush();
    }
}

impl<'a, IK: Hash + Eq + 'a, V: LatRow + 'a> RelIndexRead<'a> for CLatIndex<IK, V>
where
    V::Refs<'a>: 'a,
{
    type Key = IK;
    type Value = V::Refs<'a>;
    type IteratorType = ValIter<'a, V>;

    #[inline]
    fn index_get(&'a self, ik: &IK) -> Option<Self::IteratorType> {
        self.shard(ik).rows.index_get(ik)
    }
    #[inline]
    fn len_estimate(&'a self) -> usize {
        self.shards.iter().map(|s| s.rows.map.len()).sum()
    }
    #[inline]
    fn is_empty(&'a self) -> bool {
        self.shards.iter().all(|s| s.rows.map.is_empty())
    }
}

type ShardAllIter<'a, IK, V> = std::iter::FlatMap<
    std::slice::Iter<'a, IndexShard<IK, V>>,
    AllIter<'a, IK, V>,
    fn(&'a IndexShard<IK, V>) -> AllIter<'a, IK, V>,
>;

fn shard_iter_all<'a, IK: Hash + Eq + 'a, V: LatRow + 'a>(
    s: &'a IndexShard<IK, V>,
) -> AllIter<'a, IK, V>
where
    V::Refs<'a>: 'a,
{
    s.rows.iter_all()
}

impl<'a, IK: Hash + Eq + 'a, V: LatRow + 'a> RelIndexReadAll<'a> for CLatIndex<IK, V>
where
    V::Refs<'a>: 'a,
{
    type Key = &'a IK;
    type Value = V::Refs<'a>;
    type ValueIteratorType = ValIter<'a, V>;
    type AllIteratorType = ShardAllIter<'a, IK, V>;

    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        self.shards
            .iter()
            .flat_map(shard_iter_all::<IK, V> as fn(_) -> _)
    }
}

type ParValIter<'a, V> = ascent::rayon::iter::Map<
    ascent::hashbrown::hash_map::rayon::ParIter<'a, <V as LatRow>::Key, <V as LatRow>::Lat>,
    fn((&'a <V as LatRow>::Key, &'a <V as LatRow>::Lat)) -> <V as LatRow>::Refs<'a>,
>;

impl<'a, IK: Hash + Eq + 'a, V: LatRow + 'a> CRelIndexRead<'a> for CLatIndex<IK, V>
where
    V::Key: Sync,
    V::Lat: Sync,
    V::Refs<'a>: Send + 'a,
{
    type Key = IK;
    type Value = V::Refs<'a>;
    type IteratorType = ParValIter<'a, V>;

    #[inline]
    fn c_index_get(&'a self, ik: &IK) -> Option<Self::IteratorType> {
        let rows = self.shard(ik).rows.map.get(ik)?;
        Some(rows.par_iter().map(val_refs::<V> as fn(_) -> _))
    }
}

type ParAllIter<'a, IK, V> = ascent::rayon::iter::Map<
    ascent::hashbrown::hash_map::rayon::ParIter<
        'a,
        IK,
        Map<<V as LatRow>::Key, <V as LatRow>::Lat>,
    >,
    fn((&'a IK, &'a Map<<V as LatRow>::Key, <V as LatRow>::Lat>)) -> (&'a IK, ParValIter<'a, V>),
>;

fn par_key_rows<'a, IK, V: LatRow + 'a>(
    (ik, rows): (&'a IK, &'a Map<V::Key, V::Lat>),
) -> (&'a IK, ParValIter<'a, V>)
where
    V::Key: Sync,
    V::Lat: Sync,
    V::Refs<'a>: Send,
{
    (ik, rows.par_iter().map(val_refs::<V> as fn(_) -> _))
}

fn par_shard_iter_all<'a, IK: Hash + Eq + Sync + 'a, V: LatRow + 'a>(
    s: &'a IndexShard<IK, V>,
) -> ParAllIter<'a, IK, V>
where
    V::Key: Sync + Send,
    V::Lat: Sync + Send,
    V::Refs<'a>: Send,
{
    s.rows
        .map
        .par_iter()
        .map(par_key_rows::<IK, V> as fn(_) -> _)
}

type ParShardAllIter<'a, IK, V> = ascent::rayon::iter::FlatMap<
    ascent::rayon::slice::Iter<'a, IndexShard<IK, V>>,
    fn(&'a IndexShard<IK, V>) -> ParAllIter<'a, IK, V>,
>;

impl<'a, IK: Hash + Eq + Sync + Send + 'a, V: LatRow + Send + 'a> CRelIndexReadAll<'a>
    for CLatIndex<IK, V>
where
    V::Key: Sync + Send,
    V::Lat: Sync + Send,
    V::Refs<'a>: Send + 'a,
{
    type Key = &'a IK;
    type Value = V::Refs<'a>;
    type ValueIteratorType = ParValIter<'a, V>;
    type AllIteratorType = ParShardAllIter<'a, IK, V>;

    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        self.shards
            .par_iter()
            .flat_map(par_shard_iter_all::<IK, V> as fn(_) -> _)
    }
}

// ---------------------------------------------------------------------------------------------
// The provider's macros, as `#[ds(crate::lat)]` calls them. Each relation's list of indices
// (sorted, the full index among them) picks its store; a list not here is a compile error.
// ---------------------------------------------------------------------------------------------

/// `collect_rows!(self; r, …)` moves the rows of each `#[ds(crate::lat)]` relation `r` of an
/// Ascent program out of its store (`__r_ind_common`, private to the module that declares the
/// program) into its field, after a run.
macro_rules! lat_collect_rows {
    ($s:ident; $($rel:ident $common:ident),* $(,)?) => {
        $($s.$rel.collect($s.$common.take_rows());)*
    };
}
pub(crate) use lat_collect_rows as collect_rows;

macro_rules! lat_rel_codegen {
    ($($tt:tt)*) => {};
}
pub(crate) use lat_rel_codegen as rel_codegen;

macro_rules! lat_rel {
    ($name:ident, $field_types:ty, $indices:tt, ser, ()) => {
        $crate::lat::LatRel<$field_types>
    };
    ($name:ident, $field_types:ty, $indices:tt, par, ()) => {
        $crate::lat::CLatRel<$field_types>
    };
}
pub(crate) use lat_rel as rel;

macro_rules! lat_mode {
    (ser) => {
        $crate::lat::Ser
    };
    (par) => {
        $crate::lat::Par
    };
}
pub(crate) use lat_mode as mode;

macro_rules! lat_rel_ind_common {
    (@ $ft:ty, $cols:ident, $firsts:ty, $par:ident) => {
        $crate::lat::Common<$ft, $crate::lat::$cols, $firsts, $crate::lat::mode!($par)>
    };
    // Every index but `[]` is the full one: one group.
    ($name:ident, $ft:ty, [[], [$($f:tt),*]], $par:ident, ()) => {
        $crate::lat::rel_ind_common!(@ $ft, CNone, $crate::lat::NoFirsts, $par)
    };
    // `points`: `[0]` walks the groups `(p, a)` of `p`.
    ($name:ident, $ft:ty, [[], [0], [0, 1], [$($f:tt),*]], $par:ident, ()) => {
        $crate::lat::rel_ind_common!(@ $ft, C01, <$ft as $crate::lat::FirstOf>::ByFirst, $par)
    };
    ($name:ident, $ft:ty, [[0], [$($f:tt),*]], $par:ident, ()) => {
        $crate::lat::rel_ind_common!(@ $ft, C0, $crate::lat::NoFirsts, $par)
    };
    ($name:ident, $ft:ty, [[], [0], [$($f:tt),*]], $par:ident, ()) => {
        $crate::lat::rel_ind_common!(@ $ft, C0, $crate::lat::NoFirsts, $par)
    };
    // `edge_at_offset` keeps `[1]` as a copy.
    ($name:ident, $ft:ty, [[0, 1], [$($f:tt),*]], $par:ident, ()) => {
        $crate::lat::rel_ind_common!(@ $ft, C01, $crate::lat::NoFirsts, $par)
    };
    ($name:ident, $ft:ty, [[], [0, 1], [$($f:tt),*]], $par:ident, ()) => {
        $crate::lat::rel_ind_common!(@ $ft, C01, $crate::lat::NoFirsts, $par)
    };
    ($name:ident, $ft:ty, [[0, 1], [0, 1, 2, 3, 4], [1]], $par:ident, ()) => {
        $crate::lat::rel_ind_common!(@ $ft, C01, $crate::lat::NoFirsts, $par)
    };
    ($name:ident, $ft:ty, [[0, 1, 2, 3], [1]], $par:ident, ()) => {
        $crate::lat::rel_ind_common!(@ $ft, C1, $crate::lat::NoFirsts, $par)
    };
    ($name:ident, $ft:ty, [[0, 1, 2, 3], [2]], $par:ident, ()) => {
        $crate::lat::rel_ind_common!(@ $ft, C2, $crate::lat::NoFirsts, $par)
    };
}
pub(crate) use lat_rel_ind_common as rel_ind_common;

macro_rules! lat_rel_full_ind {
    ($name:ident, $field_types:ty, $indices:tt, $par:ident, (), $key:ty, $val:ty) => {
        $crate::lat::FullIdx
    };
}
pub(crate) use lat_rel_full_ind as rel_full_ind;

macro_rules! lat_rel_ind {
    // The group key, whichever it is.
    ($name:ident, $ft:ty, [[], [$($f:tt),*]], $par:ident, (), [], $key:ty, $val:ty) => {
        $crate::lat::GroupIdx
    };
    ($name:ident, $ft:ty, [[0, 1, 2, 3], [$c:tt]], $par:ident, (), [$c2:tt], $key:ty, $val:ty) => {
        $crate::lat::GroupIdx
    };
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), [0, 1], $key:ty, $val:ty) => {
        $crate::lat::GroupIdx
    };
    // `[0]` of `points`, over the groups `(p, a)`; elsewhere the group key.
    ($name:ident, $ft:ty, [[], [0], [0, 1], [$($f:tt),*]], $par:ident, (), [0], $key:ty, $val:ty) => {
        $crate::lat::FirstIdx
    };
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), [0], $key:ty, $val:ty) => {
        $crate::lat::GroupIdx
    };
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), [], $key:ty, $val:ty) => {
        $crate::lat::AllIdx
    };
    // An index on columns that are no prefix of the group key: a copy of its own.
    ($name:ident, $ft:ty, $indices:tt, ser, (), $ind:tt, $key:ty, $val:ty) => {
        $crate::lat::LatIndex<$key, $val>
    };
    ($name:ident, $ft:ty, $indices:tt, par, (), $ind:tt, $key:ty, $val:ty) => {
        $crate::lat::CLatIndex<$key, $val>
    };
}
pub(crate) use lat_rel_ind as rel_ind;

pub mod edge;
