//! Lattice relations as plain Ascent relations, through Ascent's BYODS ("bring your own data
//! structure"): `#[ds(crate::lat)] relation r(K1, …, Kn, L);` behaves as `lattice r(K1, …, Kn, L);`
//! does.
//!
//! Ascent's own `lattice` relations take no data structure provider, so their indices are
//! Ascent's. A plain relation takes one, and this one gives it lattice semantics: a row is keyed
//! by every column but the last, and the last, a [`Lattice`], is the join of every value derived
//! for that key.
//!
//! # How Ascent drives it
//!
//! Each relation has, per version (`total`, `delta`, `new`), one *full index* ([`LatFull`]),
//! which decides whether a derived row is news, and one *index* ([`LatIndex`]) per set of columns
//! a rule looks the relation up by. Each stores, per row key, the row's lattice value. A derived
//! row `(k, l)` reaches `new` unless `total` or `delta` already holds a value at `k` that covers
//! `l`; the full index of `new` joins `l` into its value at `k` and says whether it grew, and if
//! it did Ascent inserts the row into every index of `new`, which joins it there too.
//!
//! Between iterations [`RelIndexMerge::merge_delta_to_total_new_to_delta`] moves `delta` into
//! `total` and then each row of `new` onto `total`: a row `total` lacks becomes a row of `delta`;
//! a row `total` has is joined into it, and only if that changes it does `delta` get the joined
//! value. So `delta` holds exactly the rows that changed, each with its whole value, and a row
//! `total` already had is current in `total` too, as Ascent's lattice rows are (its indices name
//! rows by position, so every read sees the row's latest value).
//!
//! The relation's own field ([`LatVec`]) keeps one row per key, joined, so the relation reads after
//! a run as a `lattice` does. Under `ascent_par!` the field is an append-only log instead, every
//! value derived for a key in the order derived; collecting it into a [`LatVec`] joins them.

use std::hash::{BuildHasher, BuildHasherDefault, Hash};
use std::ops::Deref;
use std::sync::Mutex;

use ascent::Lattice;
use ascent::hashbrown::HashMap;
use ascent::hashbrown::hash_map::Entry;
use ascent::internal::{
    CRelFullIndexWrite, CRelIndexRead, CRelIndexReadAll, CRelIndexWrite, Freezable,
    RelFullIndexRead, RelFullIndexWrite, RelIndexMerge, RelIndexRead, RelIndexReadAll,
    RelIndexWrite, ToRelIndex,
};
use ascent::rayon::prelude::*;
use rustc_hash::FxHasher;

type Fx = BuildHasherDefault<FxHasher>;
type Map<K, V> = HashMap<K, V, Fx>;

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

/// Whether `map[k]` covers `l`.
#[inline]
fn covers<K: Hash + Eq, L: Lattice>(map: &Map<K, L>, k: &K, l: &L) -> bool {
    map.get(k).is_some_and(|t| l <= t)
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

/// The merge of the module doc, on one map of rows: `delta` into `total`, then `new` onto
/// `total`, leaving in `delta` the rows that changed.
fn merge_rows<K: Clone + Hash + Eq, L: Lattice + Clone>(
    new: &mut Map<K, L>,
    delta: &mut Map<K, L>,
    total: &mut Map<K, L>,
) {
    join_rows(delta, total);
    for (k, l) in new.drain() {
        match total.get_mut(&k) {
            Some(t) => {
                if t.join_mut(l) {
                    delta.insert(k, t.clone());
                }
            }
            None => {
                delta.insert(k, l);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Serial
// ---------------------------------------------------------------------------------------------

/// The full index: each row's lattice value by its key.
pub struct LatFull<T: LatRow> {
    map: Map<T::Key, T::Lat>,
}

impl<T: LatRow> Default for LatFull<T> {
    fn default() -> Self {
        Self { map: Map::default() }
    }
}

impl<T: LatRow + Clone> RelFullIndexWrite for LatFull<T> {
    type Key = T;
    type Value = ();
    #[inline]
    fn insert_if_not_present(&mut self, row: &T, _: ()) -> bool {
        let (k, l) = row.clone().split();
        join_at(&mut self.map, k, l)
    }
}

impl<T: LatRow> RelIndexWrite for LatFull<T> {
    type Key = T;
    type Value = ();
    #[inline]
    fn index_insert(&mut self, row: T, _: ()) {
        let (k, l) = row.split();
        join_at(&mut self.map, k, l);
    }
}

impl<'a, T: LatRow> RelFullIndexRead<'a> for LatFull<T> {
    type Key = T;
    #[inline]
    fn contains_key(&'a self, row: &T) -> bool {
        let (k, l) = row.split_ref();
        covers(&self.map, &k, l)
    }
}

impl<T: LatRow> RelIndexMerge for LatFull<T> {
    fn move_index_contents(from: &mut Self, to: &mut Self) {
        join_rows(&mut from.map, &mut to.map);
    }
    fn merge_delta_to_total_new_to_delta(new: &mut Self, delta: &mut Self, total: &mut Self) {
        merge_rows(&mut new.map, &mut delta.map, &mut total.map);
    }
}

impl<T: LatRow> Freezable for LatFull<T> {}

/// An index on some of the key columns: the rows by those columns, each row's other columns `V`
/// (the lattice value last) by the rest of its key.
pub struct LatIndex<IK, V: LatRow> {
    map: Map<IK, Map<V::Key, V::Lat>>,
}

impl<IK, V: LatRow> Default for LatIndex<IK, V> {
    fn default() -> Self {
        Self { map: Map::default() }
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
to_rel_index_self!([T: LatRow] LatFull<T>);
to_rel_index_self!([IK, V: LatRow] LatIndex<IK, V>);
to_rel_index_self!([T: LatRow] CLatFull<T>);
to_rel_index_self!([IK, V: LatRow] CLatIndex<IK, V>);

/// A lattice relation's rows after a serial run: one per key, its value the join of every value
/// derived for that key, in the order the keys were first derived. Reads as a slice.
#[derive(Clone)]
pub struct LatVec<T: LatRow> {
    rows: Vec<T>,
    at: Map<T::Key, usize>,
}

impl<T: LatRow> Default for LatVec<T> {
    fn default() -> Self {
        Self { rows: Vec::new(), at: Map::default() }
    }
}

impl<T: LatRow> LatVec<T> {
    /// Joins `row` into the row of its key, or adds it.
    pub fn push(&mut self, row: T) {
        match self.at.entry(row.key()) {
            Entry::Occupied(e) => {
                let (_, l) = row.split();
                self.rows[*e.get()].lat_mut().join_mut(l);
            }
            Entry::Vacant(e) => {
                e.insert(self.rows.len());
                self.rows.push(row);
            }
        }
    }

    pub fn into_vec(self) -> Vec<T> {
        self.rows
    }
}

impl<T: LatRow> Deref for LatVec<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.rows
    }
}

impl<'a, T: LatRow> IntoIterator for &'a LatVec<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.rows.iter()
    }
}

impl<T: LatRow> IntoIterator for LatVec<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;
    fn into_iter(self) -> Self::IntoIter {
        self.rows.into_iter()
    }
}

impl<T: LatRow> Extend<T> for LatVec<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, rows: I) {
        for row in rows {
            self.push(row);
        }
    }
}

impl<T: LatRow> FromIterator<T> for LatVec<T> {
    fn from_iter<I: IntoIterator<Item = T>>(rows: I) -> Self {
        let mut v = Self::default();
        v.extend(rows);
        v
    }
}

impl<T: LatRow> ctadl_index::index_engine::Rows<T> for LatVec<T> {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn stream(&self) -> Box<dyn streaming_iterator::StreamingIterator<Item = T> + '_> {
        Box::new(streaming_iterator::convert_ref(self.rows.iter()))
    }
}

impl<T: LatRow + std::fmt::Debug> std::fmt::Debug for LatVec<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.rows.iter()).finish()
    }
}

// ---------------------------------------------------------------------------------------------
// Parallel. A version is written (`new`, through `&self`) or read (`delta`, `total`), never
// both in one iteration. Each version is split into shards by the hash of the key a row is
// found by; a write locks its shard's pending rows, and `freeze` and the merge fold them in,
// every shard on its own thread.
// ---------------------------------------------------------------------------------------------

/// The shard of `k` among `n`, a power of two: the bits just below the top 7, which
/// hashbrown keeps for its control bytes, so a shard's keys still spread over its buckets.
#[inline]
fn shard_index<K: Hash>(k: &K, n: usize) -> usize {
    let h = Fx::default().hash_one(k);
    (h << 7).checked_shr(64 - n.trailing_zeros()).unwrap_or(0) as usize
}

fn shards<S: Default>() -> Box<[S]> {
    let n = ascent::internal::shards_count();
    debug_assert!(n.is_power_of_two());
    (0..n).map(|_| S::default()).collect()
}

/// One shard of a [`CLatFull`]: its rows, and the rows written this iteration.
pub struct FullShard<T: LatRow> {
    rows: LatFull<T>,
    pending: Mutex<Map<T::Key, T::Lat>>,
}

impl<T: LatRow> Default for FullShard<T> {
    fn default() -> Self {
        Self { rows: LatFull::default(), pending: Mutex::default() }
    }
}

impl<T: LatRow> FullShard<T> {
    fn flush(&mut self) {
        let pending = self.pending.get_mut().expect("no rule panicked holding a shard");
        join_rows(pending, &mut self.rows.map);
    }
}

/// [`LatFull`] for `ascent_par!`.
pub struct CLatFull<T: LatRow> {
    shards: Box<[FullShard<T>]>,
}

impl<T: LatRow> Default for CLatFull<T> {
    fn default() -> Self {
        Self { shards: shards() }
    }
}

impl<T: LatRow> CLatFull<T> {
    #[inline]
    fn shard(&self, k: &T::Key) -> &FullShard<T> {
        &self.shards[shard_index(k, self.shards.len())]
    }

    fn insert(&self, k: T::Key, l: T::Lat) -> bool {
        let mut p = self.shard(&k).pending.lock().expect("no rule panicked holding a shard");
        join_at(&mut p, k, l)
    }
}

impl<T: LatRow + Send> CLatFull<T>
where
    T::Key: Send,
    T::Lat: Send,
{
    fn flush(&mut self) {
        self.shards.par_iter_mut().for_each(FullShard::flush);
    }
}

impl<T: LatRow + Clone> CRelFullIndexWrite for CLatFull<T> {
    type Key = T;
    type Value = ();
    #[inline]
    fn insert_if_not_present(&self, row: &T, _: ()) -> bool {
        let (k, l) = row.clone().split();
        self.insert(k, l)
    }
}

impl<T: LatRow> CRelIndexWrite for CLatFull<T> {
    type Key = T;
    type Value = ();
    #[inline]
    fn index_insert(&self, row: T, _: ()) {
        let (k, l) = row.split();
        self.insert(k, l);
    }
}

impl<T: LatRow> RelIndexWrite for CLatFull<T> {
    type Key = T;
    type Value = ();
    #[inline]
    fn index_insert(&mut self, row: T, _: ()) {
        let (k, l) = row.split();
        let i = shard_index(&k, self.shards.len());
        join_at(&mut self.shards[i].rows.map, k, l);
    }
}

impl<'a, T: LatRow> RelFullIndexRead<'a> for CLatFull<T> {
    type Key = T;
    #[inline]
    fn contains_key(&'a self, row: &T) -> bool {
        let (k, l) = row.split_ref();
        covers(&self.shard(&k).rows.map, &k, l)
    }
}

impl<T: LatRow + Send> RelIndexMerge for CLatFull<T>
where
    T::Key: Send,
    T::Lat: Send,
{
    fn move_index_contents(from: &mut Self, to: &mut Self) {
        from.shards.par_iter_mut().zip(to.shards.par_iter_mut()).for_each(|(f, t)| {
            f.flush();
            t.flush();
            LatFull::move_index_contents(&mut f.rows, &mut t.rows);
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
                LatFull::merge_delta_to_total_new_to_delta(&mut n.rows, &mut d.rows, &mut t.rows);
            });
    }
}

impl<T: LatRow + Send> Freezable for CLatFull<T>
where
    T::Key: Send,
    T::Lat: Send,
{
    fn freeze(&mut self) {
        self.flush();
    }
}

/// One shard of a [`CLatIndex`]: its rows, and the rows written this iteration.
pub struct IndexShard<IK, V: LatRow> {
    rows: LatIndex<IK, V>,
    pending: Mutex<Vec<(IK, V)>>,
}

impl<IK, V: LatRow> Default for IndexShard<IK, V> {
    fn default() -> Self {
        Self { rows: LatIndex::default(), pending: Mutex::default() }
    }
}

impl<IK: Clone + Hash + Eq, V: LatRow> IndexShard<IK, V> {
    fn flush(&mut self) {
        let pending = self.pending.get_mut().expect("no rule panicked holding a shard");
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
        from.shards.par_iter_mut().zip(to.shards.par_iter_mut()).for_each(|(f, t)| {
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
        self.shards.iter().flat_map(shard_iter_all::<IK, V> as fn(_) -> _)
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
    ascent::hashbrown::hash_map::rayon::ParIter<'a, IK, Map<<V as LatRow>::Key, <V as LatRow>::Lat>>,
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
    s.rows.map.par_iter().map(par_key_rows::<IK, V> as fn(_) -> _)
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
        self.shards.par_iter().flat_map(par_shard_iter_all::<IK, V> as fn(_) -> _)
    }
}

// ---------------------------------------------------------------------------------------------
// The provider's macros, as `#[ds(crate::lat)]` calls them.
// ---------------------------------------------------------------------------------------------

macro_rules! lat_rel_codegen {
    ($($tt:tt)*) => {};
}
pub(crate) use lat_rel_codegen as rel_codegen;

macro_rules! lat_rel {
    ($name:ident, $field_types:ty, $indices:expr, ser, ()) => {
        $crate::lat::LatVec<$field_types>
    };
    ($name:ident, $field_types:ty, $indices:expr, par, ()) => {
        ::ascent::boxcar::Vec<$field_types>
    };
}
pub(crate) use lat_rel as rel;

macro_rules! lat_rel_ind_common {
    ($name:ident, $field_types:ty, $indices:expr, $par:ident, ()) => {
        ()
    };
}
pub(crate) use lat_rel_ind_common as rel_ind_common;

macro_rules! lat_rel_full_ind {
    ($name:ident, $field_types:ty, $indices:expr, ser, (), $key:ty, $val:ty) => {
        $crate::lat::LatFull<$field_types>
    };
    ($name:ident, $field_types:ty, $indices:expr, par, (), $key:ty, $val:ty) => {
        $crate::lat::CLatFull<$field_types>
    };
}
pub(crate) use lat_rel_full_ind as rel_full_ind;

macro_rules! lat_rel_ind {
    ($name:ident, $field_types:ty, $indices:expr, ser, (), $ind:expr, $key:ty, $val:ty) => {
        $crate::lat::LatIndex<$key, $val>
    };
    ($name:ident, $field_types:ty, $indices:expr, par, (), $ind:expr, $key:ty, $val:ty) => {
        $crate::lat::CLatIndex<$key, $val>
    };
}
pub(crate) use lat_rel_ind as rel_ind;
