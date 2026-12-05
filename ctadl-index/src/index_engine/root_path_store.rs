//! The BYODS store of `locals_rp(F, V, P, RootPathSet)`: one [`RootPathSet`] per group `(F, V, P)`.
//!
//! Ascent will not put a custom store on a `lattice`, so `locals_rp` is a `relation` whose store
//! keeps set semantics itself, as [`super::cond_trie`] does for conditions. A row `(g, s)` stands
//! for the facts `(g, m)`, one per member `m` of `s`:
//!
//! - existence is inclusion: `(g, s)` is present if `s` is a subset of what the store holds at `g`;
//! - inserting joins: `s` is unioned into `new`'s set at `g`, and the insert reports whether that
//!   grew it;
//! - the merge leaves in `delta` only the members `total` did not hold, so a rule reading `delta`
//!   sees each member once, in the iteration after it first appears.
//!
//! Every rule over `locals_rp` is a function of the members one at a time (a copy moves them, a
//! concatenation extends each, flattening emits each), so semi-naive evaluation over these
//! partial sets derives what it would over the member facts. That is also why the flattening
//! rules need no record of what they have already emitted.
//!
//! The serial store is a map. The parallel one is a [`CMap`], frozen while rules read `total` and
//! `delta` and unfrozen while they write `new`, as in [`super::c_cond_trie`].
//!
//! Indices: every row (`[]`), the exact group (`[0, 1, 2]`) and the full index.

use std::hash::Hash;
use std::marker::PhantomData;

use ascent::dashmap::mapref::entry::Entry;
use ascent::internal::{
    CRelFullIndexWrite, CRelIndexRead, CRelIndexReadAll, CRelIndexWrite, DashMapViewParIter,
    Freezable, RelFullIndexRead, RelFullIndexWrite, RelIndexMerge, RelIndexRead, RelIndexReadAll,
    RelIndexWrite, ToRelIndex,
};
use ascent::rayon::iter::ParallelIterator;
use streaming_iterator::StreamingIterator;

use super::Rows;
use super::c_locals_trie::CMap;
use super::locals_trie::{DynIter, NoopWrite};
use super::root_paths::RootPathSet;

type Map<K, V> = hashbrown::HashMap<K, V, rustc_hash::FxBuildHasher>;

/// The bound on the group columns.
pub trait Col: Clone + Eq + Hash + Send + Sync + 'static {}
impl<T: Clone + Eq + Hash + Send + Sync + 'static> Col for T {}

type Group<T0, T1, T2> = (T0, T1, T2);
type Row<T0, T1, T2> = (T0, T1, T2, RootPathSet);
type RowRef<'a, T0, T1, T2> = (&'a T0, &'a T1, &'a T2, &'a RootPathSet);

fn row_ref<'a, T0, T1, T2>(
    (g, s): (&'a Group<T0, T1, T2>, &'a RootPathSet),
) -> RowRef<'a, T0, T1, T2> {
    (&g.0, &g.1, &g.2, s)
}

fn group_ref<'a, T0, T1, T2>(
    (g, s): (&'a Group<T0, T1, T2>, &'a RootPathSet),
) -> ((&'a T0, &'a T1, &'a T2), &'a RootPathSet) {
    ((&g.0, &g.1, &g.2), s)
}

/// Joins `s` into `held`; whether it grew.
fn join(held: &mut RootPathSet, s: &RootPathSet) -> bool {
    held.join_mut(s)
}

/// `held` less what `total` holds at the same group; `None` if nothing is left.
fn refined(held: RootPathSet, total: Option<&RootPathSet>) -> Option<RootPathSet> {
    let left = match total {
        Some(t) => held.without(t),
        None => held,
    };
    (!left.is_empty()).then_some(left)
}

/// A read view over a store; the marker `Ix` says which index it serves.
pub struct View<'a, S, Ix>(&'a S, PhantomData<Ix>);

/// The serial store's write target for the full index, the one place rows enter it.
pub struct FullWrite<'a, S>(&'a mut S);

impl<S> RelIndexMerge for FullWrite<'_, S> {
    #[inline(always)]
    fn move_index_contents(_from: &mut Self, _to: &mut Self) {}
    #[inline(always)]
    fn merge_delta_to_total_new_to_delta(_new: &mut Self, _delta: &mut Self, _total: &mut Self) {}
}

/// The serial store.
pub struct Store<T0: Col, T1: Col, T2: Col> {
    sets: Map<Group<T0, T1, T2>, RootPathSet>,
}

impl<T0: Col, T1: Col, T2: Col> Default for Store<T0, T1, T2> {
    fn default() -> Self {
        Store {
            sets: Map::default(),
        }
    }
}

impl<T0: Col, T1: Col, T2: Col> Clone for Store<T0, T1, T2> {
    fn clone(&self) -> Self {
        Store {
            sets: self.sets.clone(),
        }
    }
}

impl<T0: Col, T1: Col, T2: Col> Store<T0, T1, T2> {
    /// The number of groups.
    pub fn len(&self) -> usize {
        self.sets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }

    fn insert(&mut self, g: Group<T0, T1, T2>, s: &RootPathSet) -> bool {
        if s.is_empty() {
            return false;
        }
        match self.sets.get_mut(&g) {
            Some(held) => join(held, s),
            None => {
                self.sets.insert(g, s.clone());
                true
            }
        }
    }

    fn covers(&self, g: &Group<T0, T1, T2>, s: &RootPathSet) -> bool {
        s.is_empty() || self.sets.get(g).is_some_and(|held| s.is_subset(held))
    }

    fn absorb(&mut self, from: &mut Self) {
        for (g, s) in from.sets.drain() {
            self.insert(g, &s);
        }
    }
}

impl<T0: Col, T1: Col, T2: Col> RelIndexMerge for Store<T0, T1, T2> {
    fn move_index_contents(from: &mut Self, to: &mut Self) {
        to.absorb(from);
    }

    fn merge_delta_to_total_new_to_delta(new: &mut Self, delta: &mut Self, total: &mut Self) {
        total.absorb(delta);
        let found = std::mem::take(&mut new.sets);
        delta.sets.extend(
            found
                .into_iter()
                .filter_map(|(g, s)| {
                    let left = refined(s, total.sets.get(&g))?;
                    Some((g, left))
                }),
        );
    }
}

impl<T0: Col, T1: Col, T2: Col> Rows<Row<T0, T1, T2>> for Store<T0, T1, T2> {
    fn len(&self) -> usize {
        self.sets.len()
    }

    fn stream(&self) -> Box<dyn StreamingIterator<Item = Row<T0, T1, T2>> + '_> {
        Box::new(streaming_iterator::convert(
            self.sets
                .iter()
                .map(|(g, s)| (g.0.clone(), g.1.clone(), g.2.clone(), s.clone())),
        ))
    }
}

/// Defines the index marker `$to` over the store `$store`, whose write target is `$wr`.
macro_rules! marker {
    ($to:ident, $store:ident, $wrty:ty, $rel:ident => $wrbody:expr) => {
        pub struct $to<T0, T1, T2>(PhantomData<(T0, T1, T2)>);
        impl<T0, T1, T2> Default for $to<T0, T1, T2> {
            fn default() -> Self {
                Self(PhantomData)
            }
        }
        impl<T0, T1, T2> Freezable for $to<T0, T1, T2> {}
        impl<T0: Col, T1: Col, T2: Col> ToRelIndex<$store<T0, T1, T2>> for $to<T0, T1, T2> {
            type RelIndex<'a>
                = View<'a, $store<T0, T1, T2>, $to<T0, T1, T2>>
            where
                Self: 'a,
                $store<T0, T1, T2>: 'a;
            #[inline]
            fn to_rel_index<'a>(&'a self, rel: &'a $store<T0, T1, T2>) -> Self::RelIndex<'a> {
                View(rel, PhantomData)
            }
            type RelIndexWrite<'a>
                = $wrty
            where
                Self: 'a,
                $store<T0, T1, T2>: 'a;
            #[inline]
            fn to_rel_index_write<'a>(
                &'a mut self,
                $rel: &'a mut $store<T0, T1, T2>,
            ) -> Self::RelIndexWrite<'a> {
                $wrbody
            }
        }
    };
}

/// The serial store's index markers.
pub mod ser {
    use super::*;

    marker!(ToNone, Store, NoopWrite<(), Row<T0, T1, T2>>, _rel => NoopWrite::default());
    marker!(To012, Store, NoopWrite<Group<T0, T1, T2>, (RootPathSet,)>, _rel => NoopWrite::default());
    marker!(ToFull, Store, FullWrite<'a, Store<T0, T1, T2>>, rel => FullWrite(rel));

    type Iter<'a, T0, T1, T2> = hashbrown::hash_map::Iter<'a, Group<T0, T1, T2>, RootPathSet>;

    // ---- none: every row ----
    impl<'a, T0: Col, T1: Col, T2: Col> RelIndexRead<'a>
        for View<'a, Store<T0, T1, T2>, ToNone<T0, T1, T2>>
    {
        type Key = ();
        type Value = RowRef<'a, T0, T1, T2>;
        type IteratorType = std::iter::Map<Iter<'a, T0, T1, T2>, fn((&'a Group<T0, T1, T2>, &'a RootPathSet)) -> Self::Value>;
        #[inline]
        fn index_get(&'a self, _key: &()) -> Option<Self::IteratorType> {
            Some(self.0.sets.iter().map(row_ref as fn(_) -> _))
        }
        #[inline]
        fn len_estimate(&self) -> usize {
            1
        }
        #[inline]
        fn is_empty(&'a self) -> bool {
            self.0.is_empty()
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> RelIndexReadAll<'a>
        for View<'a, Store<T0, T1, T2>, ToNone<T0, T1, T2>>
    {
        type Key = ();
        type Value = RowRef<'a, T0, T1, T2>;
        type ValueIteratorType = <Self as RelIndexRead<'a>>::IteratorType;
        type AllIteratorType = std::iter::Once<((), Self::ValueIteratorType)>;
        #[inline]
        fn iter_all(&'a self) -> Self::AllIteratorType {
            std::iter::once(((), RelIndexRead::index_get(self, &()).unwrap()))
        }
    }

    // ---- 0_1_2: the group's set ----
    impl<'a, T0: Col, T1: Col, T2: Col> RelIndexRead<'a>
        for View<'a, Store<T0, T1, T2>, To012<T0, T1, T2>>
    {
        type Key = Group<T0, T1, T2>;
        type Value = (&'a RootPathSet,);
        type IteratorType = std::iter::Once<Self::Value>;
        #[inline]
        fn index_get(&'a self, key: &Self::Key) -> Option<Self::IteratorType> {
            self.0.sets.get(key).map(|s| std::iter::once((s,)))
        }
        #[inline]
        fn len_estimate(&self) -> usize {
            self.0.len()
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> RelIndexReadAll<'a>
        for View<'a, Store<T0, T1, T2>, To012<T0, T1, T2>>
    {
        type Key = (&'a T0, &'a T1, &'a T2);
        type Value = (&'a RootPathSet,);
        type ValueIteratorType = std::iter::Once<Self::Value>;
        type AllIteratorType = std::iter::Map<
            Iter<'a, T0, T1, T2>,
            fn((&'a Group<T0, T1, T2>, &'a RootPathSet)) -> (Self::Key, Self::ValueIteratorType),
        >;
        fn iter_all(&'a self) -> Self::AllIteratorType {
            self.0.sets.iter().map(|e| {
                let (g, s) = group_ref(e);
                (g, std::iter::once((s,)))
            })
        }
    }

    // ---- full: inclusion, and the one writer ----
    impl<'a, T0: Col, T1: Col, T2: Col> RelFullIndexRead<'a>
        for View<'a, Store<T0, T1, T2>, ToFull<T0, T1, T2>>
    {
        type Key = Row<T0, T1, T2>;
        #[inline]
        fn contains_key(&'a self, r: &Self::Key) -> bool {
            self.0.covers(&(r.0.clone(), r.1.clone(), r.2.clone()), &r.3)
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> RelIndexRead<'a>
        for View<'a, Store<T0, T1, T2>, ToFull<T0, T1, T2>>
    {
        type Key = Row<T0, T1, T2>;
        type Value = &'a ();
        type IteratorType = std::iter::Once<&'a ()>;
        #[inline]
        fn index_get(&'a self, r: &Self::Key) -> Option<Self::IteratorType> {
            let g = (r.0.clone(), r.1.clone(), r.2.clone());
            (self.0.sets.get(&g) == Some(&r.3)).then(|| std::iter::once(&()))
        }
        #[inline]
        fn len_estimate(&self) -> usize {
            self.0.len()
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> RelIndexReadAll<'a>
        for View<'a, Store<T0, T1, T2>, ToFull<T0, T1, T2>>
    {
        type Key = RowRef<'a, T0, T1, T2>;
        type Value = &'a ();
        type ValueIteratorType = std::iter::Once<&'a ()>;
        type AllIteratorType = std::iter::Map<
            Iter<'a, T0, T1, T2>,
            fn((&'a Group<T0, T1, T2>, &'a RootPathSet)) -> (Self::Key, Self::ValueIteratorType),
        >;
        fn iter_all(&'a self) -> Self::AllIteratorType {
            self.0.sets.iter().map(|e| (row_ref(e), std::iter::once(&())))
        }
    }
    impl<T0: Col, T1: Col, T2: Col> RelFullIndexWrite for FullWrite<'_, Store<T0, T1, T2>> {
        type Key = Row<T0, T1, T2>;
        type Value = ();
        #[inline]
        fn insert_if_not_present(&mut self, r: &Self::Key, _v: ()) -> bool {
            self.0.insert((r.0.clone(), r.1.clone(), r.2.clone()), &r.3)
        }
    }
    impl<T0: Col, T1: Col, T2: Col> RelIndexWrite for FullWrite<'_, Store<T0, T1, T2>> {
        type Key = Row<T0, T1, T2>;
        type Value = ();
        #[inline]
        fn index_insert(&mut self, r: Self::Key, _v: ()) {
            self.0.insert((r.0, r.1, r.2), &r.3);
        }
    }
}

/// The parallel store.
pub struct CStore<T0: Col, T1: Col, T2: Col> {
    sets: CMap<Group<T0, T1, T2>, RootPathSet>,
}

impl<T0: Col, T1: Col, T2: Col> Default for CStore<T0, T1, T2> {
    fn default() -> Self {
        CStore {
            sets: CMap::default(),
        }
    }
}

impl<T0: Col, T1: Col, T2: Col> Clone for CStore<T0, T1, T2> {
    fn clone(&self) -> Self {
        CStore {
            sets: self.sets.clone(),
        }
    }
}

impl<T0: Col, T1: Col, T2: Col> Freezable for CStore<T0, T1, T2> {
    fn freeze(&mut self) {
        self.sets.freeze();
    }
    fn unfreeze(&mut self) {
        self.sets.unfreeze();
    }
}

impl<T0: Col, T1: Col, T2: Col> CStore<T0, T1, T2> {
    /// The number of groups, in either freeze state.
    pub fn len(&self) -> usize {
        self.sets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }

    /// Joins `s` into the group's set, under the group's shard lock, so of several threads
    /// racing to add the same members only one reports growth. Unfrozen.
    fn insert(&self, g: Group<T0, T1, T2>, s: &RootPathSet) -> bool {
        if s.is_empty() {
            return false;
        }
        match self.sets.unfrozen().entry(g) {
            Entry::Occupied(mut e) => join(e.get_mut(), s),
            Entry::Vacant(e) => {
                e.insert(s.clone());
                true
            }
        }
    }

    /// Frozen.
    fn get(&self, g: &Group<T0, T1, T2>) -> Option<&RootPathSet> {
        self.sets.frozen().get(g)
    }

    /// Frozen.
    fn covers(&self, g: &Group<T0, T1, T2>, s: &RootPathSet) -> bool {
        s.is_empty() || self.get(g).is_some_and(|held| s.is_subset(held))
    }

    /// Unfrozen; drains `from` in place, so it can become the next `new`.
    fn absorb(&mut self, from: &mut Self) {
        let to = self.sets.unfrozen_mut();
        for shard in from.sets.unfrozen_mut().shards_mut() {
            for (g, s) in shard.get_mut().drain() {
                let s = s.into_inner();
                match to.entry(g) {
                    Entry::Occupied(mut e) => {
                        join(e.get_mut(), &s);
                    }
                    Entry::Vacant(e) => {
                        e.insert(s);
                    }
                }
            }
        }
    }

    fn par_rows<'a, R: Send>(
        &'a self,
        f: fn((&'a Group<T0, T1, T2>, &'a RootPathSet)) -> R,
    ) -> ascent::rayon::iter::Map<
        DashMapViewParIter<'a, Group<T0, T1, T2>, RootPathSet, super::c_locals_trie::Hasher>,
        fn((&'a Group<T0, T1, T2>, &'a RootPathSet)) -> R,
    > {
        DashMapViewParIter::new(self.sets.frozen()).map(f)
    }

    fn rows(&self) -> DynIter<'_, RowRef<'_, T0, T1, T2>> {
        let s = self;
        DynIter::new(move || s.sets.frozen().iter().map(row_ref))
    }
}

impl<T0: Col, T1: Col, T2: Col> RelIndexMerge for CStore<T0, T1, T2> {
    fn move_index_contents(from: &mut Self, to: &mut Self) {
        to.absorb(from);
    }

    fn merge_delta_to_total_new_to_delta(new: &mut Self, delta: &mut Self, total: &mut Self) {
        total.absorb(delta);
        let total = total.sets.unfrozen();
        let next = delta.sets.unfrozen_mut();
        for shard in new.sets.unfrozen_mut().shards_mut() {
            for (g, s) in shard.get_mut().drain() {
                let left = refined(s.into_inner(), total.get(&g).as_deref());
                if let Some(s) = left {
                    next.insert(g, s);
                }
            }
        }
    }
}

impl<T0: Col, T1: Col, T2: Col> Rows<Row<T0, T1, T2>> for CStore<T0, T1, T2> {
    fn len(&self) -> usize {
        self.sets.len()
    }

    fn stream(&self) -> Box<dyn StreamingIterator<Item = Row<T0, T1, T2>> + '_> {
        let mut rows = Vec::with_capacity(self.sets.len());
        self.sets.for_each(|g, s| rows.push((g.0.clone(), g.1.clone(), g.2.clone(), s.clone())));
        Box::new(streaming_iterator::convert(rows))
    }
}

/// The parallel store's index markers.
pub mod par {
    use super::*;

    marker!(ToNone, CStore, View<'a, CStore<T0, T1, T2>, ToNone<T0, T1, T2>>, rel => View(rel, PhantomData));
    marker!(To012, CStore, View<'a, CStore<T0, T1, T2>, To012<T0, T1, T2>>, rel => View(rel, PhantomData));
    marker!(ToFull, CStore, View<'a, CStore<T0, T1, T2>, ToFull<T0, T1, T2>>, rel => View(rel, PhantomData));

    /// Both write traits as no-ops, for a view whose rows the full index puts in the store.
    macro_rules! noop_writes {
        ($to:ident, $key:ty, $val:ty) => {
            impl<T0: Col, T1: Col, T2: Col> RelIndexWrite
                for View<'_, CStore<T0, T1, T2>, $to<T0, T1, T2>>
            {
                type Key = $key;
                type Value = $val;
                #[inline(always)]
                fn index_insert(&mut self, _key: Self::Key, _value: Self::Value) {}
            }
            impl<T0: Col, T1: Col, T2: Col> CRelIndexWrite
                for View<'_, CStore<T0, T1, T2>, $to<T0, T1, T2>>
            {
                type Key = $key;
                type Value = $val;
                #[inline(always)]
                fn index_insert(&self, _key: Self::Key, _value: Self::Value) {}
            }
        };
    }
    // A view's writes land in the store, which merges itself.
    impl<T0: Col, T1: Col, T2: Col, Ix> RelIndexMerge for View<'_, CStore<T0, T1, T2>, Ix> {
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

    noop_writes!(ToNone, (), Row<T0, T1, T2>);
    noop_writes!(To012, Group<T0, T1, T2>, (RootPathSet,));

    type ParMap<'a, T0, T1, T2, R> = ascent::rayon::iter::Map<
        DashMapViewParIter<'a, Group<T0, T1, T2>, RootPathSet, super::super::c_locals_trie::Hasher>,
        fn((&'a Group<T0, T1, T2>, &'a RootPathSet)) -> R,
    >;

    // ---- none: every row ----
    impl<'a, T0: Col, T1: Col, T2: Col> RelIndexRead<'a>
        for View<'a, CStore<T0, T1, T2>, ToNone<T0, T1, T2>>
    {
        type Key = ();
        type Value = RowRef<'a, T0, T1, T2>;
        type IteratorType = DynIter<'a, Self::Value>;
        #[inline]
        fn index_get(&'a self, _key: &()) -> Option<Self::IteratorType> {
            Some(self.0.rows())
        }
        #[inline]
        fn len_estimate(&self) -> usize {
            1
        }
        #[inline]
        fn is_empty(&'a self) -> bool {
            self.0.is_empty()
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> RelIndexReadAll<'a>
        for View<'a, CStore<T0, T1, T2>, ToNone<T0, T1, T2>>
    {
        type Key = ();
        type Value = RowRef<'a, T0, T1, T2>;
        type ValueIteratorType = DynIter<'a, Self::Value>;
        type AllIteratorType = std::iter::Once<((), Self::ValueIteratorType)>;
        #[inline]
        fn iter_all(&'a self) -> Self::AllIteratorType {
            std::iter::once(((), self.0.rows()))
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> CRelIndexRead<'a>
        for View<'a, CStore<T0, T1, T2>, ToNone<T0, T1, T2>>
    {
        type Key = ();
        type Value = RowRef<'a, T0, T1, T2>;
        type IteratorType = ParMap<'a, T0, T1, T2, Self::Value>;
        #[inline]
        fn c_index_get(&'a self, _key: &()) -> Option<Self::IteratorType> {
            Some(self.0.par_rows(row_ref))
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> CRelIndexReadAll<'a>
        for View<'a, CStore<T0, T1, T2>, ToNone<T0, T1, T2>>
    {
        type Key = ();
        type Value = RowRef<'a, T0, T1, T2>;
        type ValueIteratorType = ParMap<'a, T0, T1, T2, Self::Value>;
        type AllIteratorType = ascent::rayon::iter::Once<((), Self::ValueIteratorType)>;
        #[inline]
        fn c_iter_all(&'a self) -> Self::AllIteratorType {
            ascent::rayon::iter::once(((), self.0.par_rows(row_ref)))
        }
    }

    // ---- 0_1_2: the group's set ----
    impl<'a, T0: Col, T1: Col, T2: Col> RelIndexRead<'a>
        for View<'a, CStore<T0, T1, T2>, To012<T0, T1, T2>>
    {
        type Key = Group<T0, T1, T2>;
        type Value = (&'a RootPathSet,);
        type IteratorType = std::iter::Once<Self::Value>;
        #[inline]
        fn index_get(&'a self, key: &Self::Key) -> Option<Self::IteratorType> {
            self.0.get(key).map(|s| std::iter::once((s,)))
        }
        #[inline]
        fn len_estimate(&self) -> usize {
            self.0.sets.len_estimate()
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> RelIndexReadAll<'a>
        for View<'a, CStore<T0, T1, T2>, To012<T0, T1, T2>>
    {
        type Key = (&'a T0, &'a T1, &'a T2);
        type Value = (&'a RootPathSet,);
        type ValueIteratorType = std::iter::Once<Self::Value>;
        type AllIteratorType = Box<dyn Iterator<Item = (Self::Key, Self::ValueIteratorType)> + 'a>;
        fn iter_all(&'a self) -> Self::AllIteratorType {
            Box::new(self.0.sets.frozen().iter().map(|e| {
                let (g, s) = group_ref(e);
                (g, std::iter::once((s,)))
            }))
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> CRelIndexRead<'a>
        for View<'a, CStore<T0, T1, T2>, To012<T0, T1, T2>>
    {
        type Key = Group<T0, T1, T2>;
        type Value = (&'a RootPathSet,);
        type IteratorType = ascent::rayon::iter::Once<Self::Value>;
        #[inline]
        fn c_index_get(&'a self, key: &Self::Key) -> Option<Self::IteratorType> {
            self.0.get(key).map(|s| ascent::rayon::iter::once((s,)))
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> CRelIndexReadAll<'a>
        for View<'a, CStore<T0, T1, T2>, To012<T0, T1, T2>>
    {
        type Key = (&'a T0, &'a T1, &'a T2);
        type Value = (&'a RootPathSet,);
        type ValueIteratorType = ascent::rayon::iter::Once<Self::Value>;
        type AllIteratorType = ParMap<'a, T0, T1, T2, (Self::Key, Self::ValueIteratorType)>;
        fn c_iter_all(&'a self) -> Self::AllIteratorType {
            self.0.par_rows(|e| {
                let (g, s) = group_ref(e);
                (g, ascent::rayon::iter::once((s,)))
            })
        }
    }

    // ---- full: inclusion, and the one writer ----
    impl<'a, T0: Col, T1: Col, T2: Col> RelFullIndexRead<'a>
        for View<'a, CStore<T0, T1, T2>, ToFull<T0, T1, T2>>
    {
        type Key = Row<T0, T1, T2>;
        #[inline]
        fn contains_key(&'a self, r: &Self::Key) -> bool {
            self.0.covers(&(r.0.clone(), r.1.clone(), r.2.clone()), &r.3)
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> RelIndexRead<'a>
        for View<'a, CStore<T0, T1, T2>, ToFull<T0, T1, T2>>
    {
        type Key = Row<T0, T1, T2>;
        type Value = &'a ();
        type IteratorType = std::iter::Once<&'a ()>;
        #[inline]
        fn index_get(&'a self, r: &Self::Key) -> Option<Self::IteratorType> {
            let g = (r.0.clone(), r.1.clone(), r.2.clone());
            (self.0.get(&g) == Some(&r.3)).then(|| std::iter::once(&()))
        }
        #[inline]
        fn len_estimate(&self) -> usize {
            self.0.sets.len_estimate()
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> RelIndexReadAll<'a>
        for View<'a, CStore<T0, T1, T2>, ToFull<T0, T1, T2>>
    {
        type Key = RowRef<'a, T0, T1, T2>;
        type Value = &'a ();
        type ValueIteratorType = std::iter::Once<&'a ()>;
        type AllIteratorType = Box<dyn Iterator<Item = (Self::Key, Self::ValueIteratorType)> + 'a>;
        fn iter_all(&'a self) -> Self::AllIteratorType {
            Box::new(
                self.0
                    .sets
                    .frozen()
                    .iter()
                    .map(|e| (row_ref(e), std::iter::once(&()))),
            )
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> CRelIndexRead<'a>
        for View<'a, CStore<T0, T1, T2>, ToFull<T0, T1, T2>>
    {
        type Key = Row<T0, T1, T2>;
        type Value = &'a ();
        type IteratorType = ascent::rayon::iter::Once<&'a ()>;
        #[inline]
        fn c_index_get(&'a self, r: &Self::Key) -> Option<Self::IteratorType> {
            let g = (r.0.clone(), r.1.clone(), r.2.clone());
            (self.0.get(&g) == Some(&r.3)).then(|| ascent::rayon::iter::once(&()))
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col> CRelIndexReadAll<'a>
        for View<'a, CStore<T0, T1, T2>, ToFull<T0, T1, T2>>
    {
        type Key = RowRef<'a, T0, T1, T2>;
        type Value = &'a ();
        type ValueIteratorType = ascent::rayon::iter::Once<&'a ()>;
        type AllIteratorType = ParMap<'a, T0, T1, T2, (Self::Key, Self::ValueIteratorType)>;
        fn c_iter_all(&'a self) -> Self::AllIteratorType {
            self.0
                .par_rows(|e| (row_ref(e), ascent::rayon::iter::once(&())))
        }
    }
    impl<T0: Col, T1: Col, T2: Col> CRelFullIndexWrite
        for View<'_, CStore<T0, T1, T2>, ToFull<T0, T1, T2>>
    {
        type Key = Row<T0, T1, T2>;
        type Value = ();
        #[inline]
        fn insert_if_not_present(&self, r: &Self::Key, _v: ()) -> bool {
            self.0.insert((r.0.clone(), r.1.clone(), r.2.clone()), &r.3)
        }
    }
    impl<T0: Col, T1: Col, T2: Col> RelFullIndexWrite
        for View<'_, CStore<T0, T1, T2>, ToFull<T0, T1, T2>>
    {
        type Key = Row<T0, T1, T2>;
        type Value = ();
        #[inline]
        fn insert_if_not_present(&mut self, r: &Self::Key, _v: ()) -> bool {
            self.0.insert((r.0.clone(), r.1.clone(), r.2.clone()), &r.3)
        }
    }
    impl<T0: Col, T1: Col, T2: Col> CRelIndexWrite
        for View<'_, CStore<T0, T1, T2>, ToFull<T0, T1, T2>>
    {
        type Key = Row<T0, T1, T2>;
        type Value = ();
        #[inline]
        fn index_insert(&self, r: Self::Key, _v: ()) {
            self.0.insert((r.0, r.1, r.2), &r.3);
        }
    }
    impl<T0: Col, T1: Col, T2: Col> RelIndexWrite
        for View<'_, CStore<T0, T1, T2>, ToFull<T0, T1, T2>>
    {
        type Key = Row<T0, T1, T2>;
        type Value = ();
        #[inline]
        fn index_insert(&mut self, r: Self::Key, _v: ()) {
            self.0.insert((r.0, r.1, r.2), &r.3);
        }
    }
}

// The BYODS provider macros, `#[ds(root_path_store)]`. The fourth argument is `ser` under
// `ascent!` and `par` under `ascent_par!`. The physical relation counts pushes and holds no rows.

pub use crate::root_path_store_rel as rel;
pub use crate::root_path_store_rel_codegen as rel_codegen;
pub use crate::root_path_store_rel_full_ind as rel_full_ind;
pub use crate::root_path_store_rel_ind as rel_ind;
pub use crate::root_path_store_rel_ind_common as rel_ind_common;

#[doc(hidden)]
#[macro_export]
macro_rules! root_path_store_rel_codegen {
    ($($tt:tt)*) => {};
}

#[doc(hidden)]
#[macro_export]
macro_rules! root_path_store_rel {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $s:ty), $inds:tt, ser, $args:tt) => {
        $crate::index_engine::locals_trie::CountingVec<($t0, $t1, $t2, $s)>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $s:ty), $inds:tt, par, $args:tt) => {
        $crate::index_engine::c_locals_trie::CCountingVec<($t0, $t1, $t2, $s)>
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! root_path_store_rel_ind_common {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $s:ty), $inds:tt, ser, $args:tt) => {
        $crate::index_engine::root_path_store::Store<$t0, $t1, $t2>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $s:ty), $inds:tt, par, $args:tt) => {
        $crate::index_engine::root_path_store::CStore<$t0, $t1, $t2>
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! root_path_store_rel_full_ind {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $s:ty), $inds:tt, ser, $args:tt, $key:ty, $val:ty) => {
        $crate::index_engine::root_path_store::ser::ToFull<$t0, $t1, $t2>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $s:ty), $inds:tt, par, $args:tt, $key:ty, $val:ty) => {
        $crate::index_engine::root_path_store::par::ToFull<$t0, $t1, $t2>
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! root_path_store_rel_ind {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $s:ty), $inds:tt, ser, $args:tt, [], $key:ty, $val:ty) => {
        $crate::index_engine::root_path_store::ser::ToNone<$t0, $t1, $t2>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $s:ty), $inds:tt, ser, $args:tt, [0, 1, 2], $key:ty, $val:ty) => {
        $crate::index_engine::root_path_store::ser::To012<$t0, $t1, $t2>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $s:ty), $inds:tt, par, $args:tt, [], $key:ty, $val:ty) => {
        $crate::index_engine::root_path_store::par::ToNone<$t0, $t1, $t2>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $s:ty), $inds:tt, par, $args:tt, [0, 1, 2], $key:ty, $val:ty) => {
        $crate::index_engine::root_path_store::par::To012<$t0, $t1, $t2>
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_engine::root_paths::tests::set;

    fn rows(s: &Store<u32, u32, u32>) -> Vec<(u32, RootPathSet)> {
        let mut out: Vec<_> = s.sets.iter().map(|(g, s)| (g.0, s.clone())).collect();
        out.sort_by_key(|r| r.0);
        out
    }

    #[test]
    fn delta_holds_only_the_members_total_lacked() {
        let (mut new, mut delta, mut total) = (Store::default(), Store::default(), Store::default());
        assert!(new.insert((1, 0, 0), &set(&[1, 2])));
        assert!(!new.insert((1, 0, 0), &set(&[2])));
        Store::merge_delta_to_total_new_to_delta(&mut new, &mut delta, &mut total);
        assert_eq!(rows(&delta), [(1, set(&[1, 2]))]);

        assert!(new.insert((1, 0, 0), &set(&[2, 3])));
        assert!(new.insert((2, 0, 0), &set(&[5])));
        Store::merge_delta_to_total_new_to_delta(&mut new, &mut delta, &mut total);
        assert_eq!(rows(&total), [(1, set(&[1, 2]))]);
        assert_eq!(rows(&delta), [(1, set(&[3])), (2, set(&[5]))]);
        assert!(total.covers(&(1, 0, 0), &set(&[1])));
        assert!(!total.covers(&(1, 0, 0), &set(&[1, 3])));

        Store::merge_delta_to_total_new_to_delta(&mut new, &mut delta, &mut total);
        assert!(delta.is_empty());
        assert_eq!(rows(&total), [(1, set(&[1, 2, 3])), (2, set(&[5]))]);
    }

    #[test]
    fn the_parallel_store_merges_alike() {
        let (mut new, mut delta, mut total) =
            (CStore::default(), CStore::default(), CStore::default());
        assert!(new.insert((1, 0, 0), &set(&[1, 2])));
        CStore::merge_delta_to_total_new_to_delta(&mut new, &mut delta, &mut total);
        assert!(new.insert((1, 0, 0), &set(&[2, 3])));
        assert!(!new.insert((1, 0, 0), &set(&[3])));
        CStore::merge_delta_to_total_new_to_delta(&mut new, &mut delta, &mut total);
        delta.freeze();
        total.freeze();
        assert_eq!(delta.get(&(1, 0, 0)), Some(&set(&[3])));
        assert!(total.covers(&(1, 0, 0), &set(&[1, 2])));
        assert!(!total.covers(&(1, 0, 0), &set(&[3])));
    }
}
