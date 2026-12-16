//! `#[ds(crate::lat::edge)]`: a lattice relation `r(P, A, A, L)`, `edge(p, sup, sub, C)`, that
//! rules look up by `(p, sub)`, by `(p, sup)` and by `sub` alone, kept in one store.
//!
//! The store is [`crate::lat`]'s: rows grouped by `(p, sub)`, each group holding every `sup`
//! with its value, at the top or in the side map, merged as the module doc there says. That
//! serves the full index, `[0, 2]` (the group) and `[]` (every group). Two lists serve the
//! other orders:
//!
//! - `[0, 1]`: each `(p, sup)` with its `sub`s, each with the row's value, a 4-byte handle for
//!   [`crate::cond::Conds`]. Looking the value up in the group `(p, sub)` instead made the
//!   rules that walk this index several times slower. Each shard keeps the list of its own
//!   rows, so the store is sharded by `p` alone, which puts `(p, sup)` and every `(p, sub)` of
//!   the row in one shard.
//! - `[2]`: each `sub` with the `p`s of its groups `(p, sub)`, one entry per group, as
//!   [`crate::lat::ByFirst`] lists the groups of `points [0]`.
//!
//! The lists cover the rows of the store: `new`'s stay empty, since no rule reads `new`. The
//! merge lists the rows it leaves in `delta`; `total` gets the old `delta`'s rows and those of
//! the new `delta` whose group it has, which are the rows of `total` that the merge added or
//! changed, each at its value in `total`.
//!
//! `len_estimate` is the number of keys of each index, as an index of its own reported: the
//! groups for `[0, 2]`, the `(p, sup)` keys for `[0, 1]`, the `sub`s for `[2]`, and one key, or
//! none when empty, for `[]`.

use super::*;

/// The columns' bounds.
pub trait Col: Clone + Hash + Eq + Send + Sync + 'static {}
impl<T: Clone + Hash + Eq + Send + Sync + 'static> Col for T {}

/// A row `(p, sup, sub, l)`.
pub trait EdgeRow {
    type P: Col;
    type A: Col;
    type L: LatTop;
}

impl<P: Col, A: Col, L: LatTop> EdgeRow for (P, A, A, L) {
    type P = P;
    type A = A;
    type L = L;
}

/// The store of a row type `R`.
pub type StoreOf<R, M> = Store<<R as EdgeRow>::P, <R as EdgeRow>::A, <R as EdgeRow>::L, M>;

type Row<P, A, L> = (P, A, A, L);

/// The `sub`s of one `(p, sup)`, each with the row's value, in the cheapest form for their
/// number.
pub enum Subs<A, L> {
    One(A, L),
    Few(Vec<(A, L)>),
    Many(Map<A, L>),
}

impl<A: Col, L: LatTop> Subs<A, L> {
    #[cfg(debug_assertions)]
    fn len(&self) -> usize {
        match self {
            Subs::One(..) => 1,
            Subs::Few(v) => v.len(),
            Subs::Many(m) => m.len(),
        }
    }

    /// Sets the value of `sub`, adding it if it is not there.
    fn set(&mut self, sub: A, l: L) {
        match self {
            Subs::One(x, v) if *x == sub => *v = l,
            Subs::One(..) => {
                let Subs::One(x, v) = std::mem::replace(self, Subs::Few(Vec::new())) else {
                    unreachable!()
                };
                *self = Subs::Few(vec![(x, v), (sub, l)]);
            }
            Subs::Few(v) => {
                if let Some((_, x)) = v.iter_mut().find(|(x, _)| *x == sub) {
                    *x = l;
                } else if v.len() < FEW {
                    v.push((sub, l));
                } else {
                    let mut m: Map<A, L> = std::mem::take(v).into_iter().collect();
                    m.insert(sub, l);
                    *self = Subs::Many(m);
                }
            }
            Subs::Many(m) => {
                m.insert(sub, l);
            }
        }
    }

    #[cfg(debug_assertions)]
    fn get(&self, sub: &A) -> Option<&L> {
        match self {
            Subs::One(x, v) => (x == sub).then_some(v),
            Subs::Few(v) => v.iter().find(|(x, _)| x == sub).map(|(_, v)| v),
            Subs::Many(m) => m.get(sub),
        }
    }

    fn iter(&self) -> SubsIter<'_, A, L> {
        match self {
            Subs::One(x, v) => SubsIter::One(Some((x, v))),
            Subs::Few(v) => SubsIter::Few(v.iter()),
            Subs::Many(m) => SubsIter::Many(m.iter()),
        }
    }

    fn into_vec(self) -> Vec<(A, L)> {
        match self {
            Subs::One(x, v) => vec![(x, v)],
            Subs::Few(v) => v,
            Subs::Many(m) => m.into_iter().collect(),
        }
    }
}

/// The rows of one `(p, sup)`: each `sub` with its value.
pub enum SubsIter<'a, A, L> {
    One(Option<(&'a A, &'a L)>),
    Few(std::slice::Iter<'a, (A, L)>),
    Many(ascent::hashbrown::hash_map::Iter<'a, A, L>),
}

impl<A, L> Clone for SubsIter<'_, A, L> {
    fn clone(&self) -> Self {
        match self {
            SubsIter::One(x) => SubsIter::One(*x),
            SubsIter::Few(i) => SubsIter::Few(i.clone()),
            SubsIter::Many(i) => SubsIter::Many(i.clone()),
        }
    }
}

impl<'a, A, L> Iterator for SubsIter<'a, A, L> {
    type Item = (&'a A, &'a L);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            SubsIter::One(x) => x.take(),
            SubsIter::Few(i) => i.next().map(|(a, l)| (a, l)),
            SubsIter::Many(i) => i.next(),
        }
    }
}

/// Every `sub` of each `(p, sup)`, with the row's value.
type Sups<P, A, L> = Map<(P, A), Subs<A, L>>;

/// Sets the value of the row `(p, sup, sub)` to `l`.
#[inline]
fn set_sup<P: Col, A: Col, L: LatTop>(sups: &mut Sups<P, A, L>, p: &P, sup: &A, sub: &A, l: &L) {
    match sups.entry((p.clone(), sup.clone())) {
        Entry::Vacant(e) => {
            e.insert(Subs::One(sub.clone(), l.clone()));
        }
        Entry::Occupied(mut e) => e.get_mut().set(sub.clone(), l.clone()),
    }
}

/// Sets every row of `from` in `to`, the smaller list into the larger.
fn union_sups<P: Col, A: Col, L: LatTop>(to: &mut Sups<P, A, L>, mut from: Sups<P, A, L>) {
    if from.len() > to.len() {
        std::mem::swap(to, &mut from);
    }
    for (k, subs) in from {
        match to.entry(k) {
            Entry::Vacant(e) => {
                e.insert(subs);
            }
            Entry::Occupied(mut e) => {
                let to = e.get_mut();
                for (sub, l) in subs.into_vec() {
                    to.set(sub, l);
                }
            }
        }
    }
}

/// One shard: the groups `(p, sub)` of its `p`s, and their rows by `(p, sup)`.
pub struct EdgeShard<P, A, L> {
    s: Shard<(P, A), A, L>,
    sups: Sups<P, A, L>,
}

impl<P, A, L> Default for EdgeShard<P, A, L> {
    fn default() -> Self {
        Self {
            s: Shard::default(),
            sups: Map::default(),
        }
    }
}

impl<P: Col, A: Col, L: LatTop> EdgeShard<P, A, L> {
    /// Sets the row `(p, sup, sub)` in the list to its value in the group `(p, sub)`.
    fn relist(&mut self, (p, sub): &(P, A), sup: &A) {
        let l = self
            .s
            .groups
            .get(&(p.clone(), sub.clone()))
            .and_then(|g| g.get(sup))
            .expect("a flushed row is held");
        set_sup(&mut self.sups, p, sup, sub, l);
    }

    /// Folds in the groups and values pending ([`Shard::flush`]) and lists their rows; the
    /// group keys new to the shard.
    fn flush(&mut self) -> Vec<(P, A)> {
        let mut rows = Vec::new();
        let pending = self.s.pending.get_mut().expect("unpoisoned");
        for (gk, g) in pending.iter() {
            rows.extend(g.iter().map(|(sup, _)| (gk.clone(), sup.clone())));
        }
        let batch = self.s.batch.get_mut().expect("unpoisoned");
        rows.extend(batch.keys().cloned());
        let added = self.s.flush(true);
        for (gk, sup) in &rows {
            self.relist(gk, sup);
        }
        added
    }

    /// Lists every row of the groups anew.
    fn relist_all(&mut self) {
        self.sups.clear();
        for ((p, sub), g) in self.s.groups.iter() {
            for (sup, l) in g.iter() {
                set_sup(&mut self.sups, p, sup, sub, l);
            }
        }
    }

    /// Checks that the list holds exactly the rows of the groups, with their values.
    #[cfg(debug_assertions)]
    fn check(&self, what: &str) {
        let rows: usize = self.s.groups.values().map(Group::len).sum();
        let listed: usize = self.sups.values().map(Subs::len).sum();
        debug_assert_eq!(rows, listed, "edge: {what}'s rows by (p, sup)");
        for ((p, sub), g) in self.s.groups.iter() {
            for (sup, l) in g.iter() {
                let x = self
                    .sups
                    .get(&(p.clone(), sup.clone()))
                    .and_then(|s| s.get(sub));
                debug_assert!(
                    x.is_some_and(|x| x <= l && l <= x),
                    "edge: {what}'s row by (p, sup) has its value"
                );
            }
        }
    }

    /// [`merge_shard`], listing the rows it leaves in `delta` and the rows of `total` it adds or
    /// changes.
    fn merge(n: &mut Self, d: &mut Self, t: &mut Self) -> Merged<(P, A)> {
        n.sups.clear();
        let old = std::mem::take(&mut d.sups);
        let m = merge_shard(&mut n.s, &mut d.s, &mut t.s, true);
        // `total` now holds the old `delta`'s rows, at the values the old `delta` has, and the
        // rows of `new` whose group it had. Those that changed `total` are in the new `delta`, at
        // their values in `total`.
        union_sups(&mut t.sups, old);
        for ((p, sub), g) in d.s.groups.iter() {
            let in_total = t.s.groups.contains_key(&(p.clone(), sub.clone()));
            for (sup, l) in g.iter() {
                set_sup(&mut d.sups, p, sup, sub, l);
                if in_total {
                    set_sup(&mut t.sups, p, sup, sub, l);
                }
            }
        }
        #[cfg(debug_assertions)]
        {
            d.check("delta");
            t.check("total");
        }
        m
    }
}

/// A relation version's rows: Ascent's `ind_common` for a `#[ds(crate::lat::edge)]` relation.
pub struct Store<P, A, L, M> {
    shards: Box<[EdgeShard<P, A, L>]>,
    /// The `p` of every group `(p, sub)`, by `sub`.
    subs: Map<A, Vec<P>>,
    _m: PhantomData<fn() -> M>,
}

impl<P, A, L, M: Mode> Default for Store<P, A, L, M> {
    fn default() -> Self {
        let n = if M::PAR {
            ascent::internal::shards_count()
        } else {
            1
        };
        debug_assert!(n.is_power_of_two());
        Self {
            shards: (0..n).map(|_| EdgeShard::default()).collect(),
            subs: Map::default(),
            _m: PhantomData,
        }
    }
}

impl<P: Col, A: Col, L: LatTop, M: Mode> Store<P, A, L, M> {
    /// The shard of `p`'s rows; with one shard, no hash.
    #[inline]
    fn shard_of(&self, p: &P) -> usize {
        if M::PAR {
            shard_index(p, self.shards.len())
        } else {
            0
        }
    }

    #[inline]
    fn shard(&self, p: &P) -> &EdgeShard<P, A, L> {
        &self.shards[self.shard_of(p)]
    }

    #[inline]
    fn group(&self, gk: &(P, A)) -> Option<&Group<A, L>> {
        self.shard(&gk.0).s.groups.get(gk)
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.shards.iter().all(|s| s.s.groups.is_empty())
    }

    #[inline]
    fn add_sub(subs: &mut Map<A, Vec<P>>, (p, sub): &(P, A)) {
        subs.entry(sub.clone()).or_default().push(p.clone());
    }

    fn list_subs(&mut self) {
        self.subs.clear();
        for s in self.shards.iter() {
            for gk in s.s.groups.keys() {
                Self::add_sub(&mut self.subs, gk);
            }
        }
    }

    /// Joins `row` in and lists it; whether its value grew. Seeds come in this way.
    fn insert(&mut self, (p, sup, sub, l): Row<P, A, L>) -> bool {
        let i = self.shard_of(&p);
        let s = &mut self.shards[i];
        let g = match s.s.groups.entry((p.clone(), sub.clone())) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => {
                Self::add_sub(&mut self.subs, e.key());
                e.insert(Group::default())
            }
        };
        let grew = g.join(sup.clone(), l);
        if grew {
            let l = g.get(&sup).expect("a joined row is held");
            set_sup(&mut s.sups, &p, &sup, &sub, l);
        }
        grew
    }

    /// A rule's row into `new`, as [`Common::insert_new`] does it; not listed, since no rule
    /// reads `new`.
    fn insert_new(&mut self, (p, sup, sub, l): Row<P, A, L>) -> bool {
        let i = self.shard_of(&p);
        let s = &mut self.shards[i].s;
        if l.is_top() {
            return s.groups.entry((p, sub)).or_default().join(sup, l);
        }
        let batch = s.batch.get_mut().expect("no rule panicked holding a shard");
        Shard::defer(&s.groups, batch, (p, sub), sup, l)
    }

    /// [`Common::insert_shared_new`].
    fn insert_shared_new(&self, row: &Row<P, A, L>) -> bool {
        let (p, sup, sub, l) = row.clone();
        let s = &self.shard(&p).s;
        let mut pending = s.pending.lock().expect("no rule panicked holding a shard");
        if l.is_top() {
            return pending.entry((p, sub)).or_default().join(sup, l);
        }
        let mut batch = s.batch.lock().expect("no rule panicked holding a shard");
        Shard::defer(&pending, &mut batch, (p, sub), sup, l)
    }

    /// [`Common::insert_shared`]: listed when the shard is flushed.
    fn insert_shared(&self, row: &Row<P, A, L>) -> bool {
        let (p, sup, sub, l) = row.clone();
        let mut pending = self
            .shard(&p)
            .s
            .pending
            .lock()
            .expect("no rule panicked holding a shard");
        pending.entry((p, sub)).or_default().join(sup, l)
    }

    #[inline]
    fn covers(&self, (p, sup, sub, l): &Row<P, A, L>) -> bool {
        self.group(&(p.clone(), sub.clone()))
            .and_then(|g| g.get(sup))
            .is_some_and(|t| l <= t)
    }

    /// Folds in and lists the rows written through `&self`.
    fn flush(&mut self) {
        if self.shards.iter_mut().all(|s| {
            s.s.pending.get_mut().expect("unpoisoned").is_empty()
                && s.s.batch.get_mut().expect("unpoisoned").is_empty()
        }) {
            return;
        }
        let f = EdgeShard::flush;
        let added: Vec<Vec<(P, A)>> = if M::PAR {
            self.shards.par_iter_mut().map(f).collect()
        } else {
            self.shards.iter_mut().map(f).collect()
        };
        for gk in added.iter().flatten() {
            Self::add_sub(&mut self.subs, gk);
        }
    }

    /// Moves every row out, one per key, leaving the store empty.
    pub fn take_rows(&mut self) -> Vec<Row<P, A, L>> {
        self.flush();
        self.subs.clear();
        let n = self
            .shards
            .iter()
            .flat_map(|s| s.s.groups.values())
            .map(Group::len)
            .sum();
        let mut rows = Vec::with_capacity(n);
        for s in self.shards.iter_mut() {
            s.sups.clear();
            for ((p, sub), g) in std::mem::take(&mut s.s.groups) {
                rows.extend(
                    g.into_rows()
                        .map(|(sup, l)| (p.clone(), sup, sub.clone(), l)),
                );
            }
        }
        rows
    }
}

impl<P: Col, A: Col, L: LatTop, M: Mode> RelIndexMerge for Store<P, A, L, M> {
    fn move_index_contents(from: &mut Self, to: &mut Self) {
        from.flush();
        to.flush();
        for (f, t) in from.shards.iter_mut().zip(to.shards.iter_mut()) {
            if f.s.groups.len() > t.s.groups.len() {
                std::mem::swap(&mut f.s.groups, &mut t.s.groups);
            }
            for (gk, g) in f.s.groups.drain() {
                match t.s.groups.entry(gk) {
                    Entry::Occupied(e) => e.into_mut().absorb(g),
                    Entry::Vacant(e) => {
                        e.insert(g);
                    }
                }
            }
            f.sups.clear();
            t.relist_all();
        }
        from.subs.clear();
        to.list_subs();
    }

    fn merge_delta_to_total_new_to_delta(new: &mut Self, delta: &mut Self, total: &mut Self) {
        delta.flush();
        total.flush();
        let merge = |((n, d), t): (
            (&mut EdgeShard<P, A, L>, &mut EdgeShard<P, A, L>),
            &mut EdgeShard<P, A, L>,
        )| EdgeShard::merge(n, d, t);
        let merged: Vec<Merged<(P, A)>> = if M::PAR {
            new.shards
                .par_iter_mut()
                .zip(delta.shards.par_iter_mut())
                .zip(total.shards.par_iter_mut())
                .map(merge)
                .collect()
        } else {
            new.shards
                .iter_mut()
                .zip(delta.shards.iter_mut())
                .zip(total.shards.iter_mut())
                .map(merge)
                .collect()
        };
        new.subs.clear();
        delta.subs.clear();
        let swapped = merged.iter().any(|m| m.swapped);
        for m in &merged {
            for gk in &m.delta {
                Self::add_sub(&mut delta.subs, gk);
            }
            if !swapped {
                for gk in &m.total {
                    Self::add_sub(&mut total.subs, gk);
                }
            }
        }
        if swapped {
            total.list_subs();
        }
    }
}

impl<P: Col, A: Col, L: LatTop, M: Mode> Freezable for Store<P, A, L, M> {
    fn freeze(&mut self) {
        self.flush();
    }
}

// ---------------------------------------------------------------------------------------------
// The views: the full index ([`FullIdx`]), `[0, 2]` ([`GroupIdx`]), `[]` ([`AllIdx`]), `[0, 1]`
// ([`SupIdx`]) and `[2]` ([`SubIdx`]).
// ---------------------------------------------------------------------------------------------

/// `[0, 1]`: the rows of `(p, sup)`.
#[derive(Default)]
pub struct SupIdx;
/// `[2]`: the rows of `sub`.
#[derive(Default)]
pub struct SubIdx;

impl Freezable for SupIdx {}
impl Freezable for SubIdx {}

type StoreView<'a, I, P, A, L, M> = View<'a, I, Store<P, A, L, M>>;

macro_rules! edge_to_view {
    ($idx:ident, $wkey:ty, $wval:ty) => {
        impl<P: Col, A: Col, L: LatTop, M: Mode> ToRelIndex<Store<P, A, L, M>> for $idx {
            type RelIndex<'a>
                = View<'a, $idx, Store<P, A, L, M>>
            where
                Self: 'a,
                Store<P, A, L, M>: 'a;
            #[inline(always)]
            fn to_rel_index<'a>(&'a self, c: &'a Store<P, A, L, M>) -> Self::RelIndex<'a> {
                View(c, PhantomData)
            }
            type RelIndexWrite<'a>
                = Noop<$wkey, $wval>
            where
                Self: 'a,
                Store<P, A, L, M>: 'a;
            #[inline(always)]
            fn to_rel_index_write<'a>(
                &'a mut self,
                _: &'a mut Store<P, A, L, M>,
            ) -> Self::RelIndexWrite<'a> {
                Noop(PhantomData)
            }
        }

        impl<P: Col, A: Col, L: LatTop, M: Mode> CRelIndexWrite
            for View<'_, $idx, Store<P, A, L, M>>
        {
            type Key = $wkey;
            type Value = $wval;
            #[inline(always)]
            fn index_insert(&self, _: $wkey, _: $wval) {}
        }
    };
}
edge_to_view!(GroupIdx, (P, A), (A, L));
edge_to_view!(SupIdx, (P, A), (A, L));
edge_to_view!(SubIdx, (A,), (P, A, L));
edge_to_view!(AllIdx, (), Row<P, A, L>);

// The full index.

impl<P: Col, A: Col, L: LatTop, M: Mode> ToRelIndex<Store<P, A, L, M>> for FullIdx {
    type RelIndex<'a>
        = View<'a, FullIdx, Store<P, A, L, M>>
    where
        Self: 'a,
        Store<P, A, L, M>: 'a;
    #[inline(always)]
    fn to_rel_index<'a>(&'a self, c: &'a Store<P, A, L, M>) -> Self::RelIndex<'a> {
        View(c, PhantomData)
    }
    type RelIndexWrite<'a>
        = FullMut<'a, Store<P, A, L, M>>
    where
        Self: 'a,
        Store<P, A, L, M>: 'a;
    #[inline(always)]
    fn to_rel_index_write<'a>(
        &'a mut self,
        c: &'a mut Store<P, A, L, M>,
    ) -> Self::RelIndexWrite<'a> {
        FullMut(c)
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> RelFullIndexRead<'a>
    for StoreView<'a, FullIdx, P, A, L, M>
{
    type Key = Row<P, A, L>;
    #[inline]
    fn contains_key(&'a self, row: &Row<P, A, L>) -> bool {
        self.0.covers(row)
    }
}

impl<P: Col, A: Col, L: LatTop, M: Mode> CRelFullIndexWrite for StoreView<'_, FullIdx, P, A, L, M> {
    type Key = Row<P, A, L>;
    type Value = ();
    #[inline]
    fn insert_if_not_present(&self, row: &Row<P, A, L>, _: ()) -> bool {
        self.0.insert_shared_new(row)
    }
}

impl<P: Col, A: Col, L: LatTop, M: Mode> CRelIndexWrite for StoreView<'_, FullIdx, P, A, L, M> {
    type Key = Row<P, A, L>;
    type Value = ();
    #[inline]
    fn index_insert(&self, row: Row<P, A, L>, _: ()) {
        self.0.insert_shared(&row);
    }
}

impl<P: Col, A: Col, L: LatTop, M: Mode> RelFullIndexWrite for FullMut<'_, Store<P, A, L, M>> {
    type Key = Row<P, A, L>;
    type Value = ();
    #[inline]
    fn insert_if_not_present(&mut self, row: &Row<P, A, L>, _: ()) -> bool {
        self.0.insert_new(row.clone())
    }
}

impl<P: Col, A: Col, L: LatTop, M: Mode> RelIndexWrite for FullMut<'_, Store<P, A, L, M>> {
    type Key = Row<P, A, L>;
    type Value = ();
    #[inline]
    fn index_insert(&mut self, row: Row<P, A, L>, _: ()) {
        self.0.insert(row);
    }
}

/// Every group of a store, shard by shard.
pub struct EdgeGroups<'a, P, A, L> {
    shards: std::slice::Iter<'a, EdgeShard<P, A, L>>,
    cur: Option<ascent::hashbrown::hash_map::Iter<'a, (P, A), Group<A, L>>>,
}

impl<P, A, L> Clone for EdgeGroups<'_, P, A, L> {
    fn clone(&self) -> Self {
        Self {
            shards: self.shards.clone(),
            cur: self.cur.clone(),
        }
    }
}

impl<'a, P, A, L> Iterator for EdgeGroups<'a, P, A, L> {
    type Item = (&'a (P, A), &'a Group<A, L>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(g) = self.cur.as_mut().and_then(Iterator::next) {
                return Some(g);
            }
            self.cur = Some(self.shards.next()?.s.groups.iter());
        }
    }
}

fn edge_groups<P, A, L, M>(c: &Store<P, A, L, M>) -> EdgeGroups<'_, P, A, L> {
    EdgeGroups {
        shards: c.shards.iter(),
        cur: None,
    }
}

#[inline]
fn same<'a, A, L>(x: (&'a A, &'a L)) -> (&'a A, &'a L) {
    x
}

// `[0, 2]`: the group.

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> RelIndexRead<'a>
    for StoreView<'a, GroupIdx, P, A, L, M>
{
    type Key = (P, A);
    type Value = (&'a A, &'a L);
    type IteratorType = GroupIter<'a, A, L>;
    #[inline]
    fn index_get(&'a self, gk: &(P, A)) -> Option<Self::IteratorType> {
        Some(self.0.group(gk)?.iter())
    }
    #[inline]
    fn len_estimate(&'a self) -> usize {
        self.0.shards.iter().map(|s| s.s.groups.len()).sum()
    }
    #[inline]
    fn is_empty(&'a self) -> bool {
        self.0.is_empty()
    }
}

/// Every group key with its rows.
pub struct EdgeGroupsVals<'a, P, A, L>(EdgeGroups<'a, P, A, L>);

impl<'a, P, A: Col, L: LatTop> Iterator for EdgeGroupsVals<'a, P, A, L> {
    type Item = (&'a (P, A), GroupIter<'a, A, L>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let (gk, g) = self.0.next()?;
        Some((gk, g.iter()))
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> RelIndexReadAll<'a>
    for StoreView<'a, GroupIdx, P, A, L, M>
{
    type Key = &'a (P, A);
    type Value = (&'a A, &'a L);
    type ValueIteratorType = GroupIter<'a, A, L>;
    type AllIteratorType = EdgeGroupsVals<'a, P, A, L>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        EdgeGroupsVals(edge_groups(self.0))
    }
}

type GroupParT<'a, A, L> = GroupPar<'a, A, L, (&'a A, &'a L)>;

fn group_par_of<A, L>(g: &Group<A, L>) -> GroupParT<'_, A, L> {
    GroupPar {
        g,
        f: same as fn(_) -> _,
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> CRelIndexRead<'a>
    for StoreView<'a, GroupIdx, P, A, L, M>
{
    type Key = (P, A);
    type Value = (&'a A, &'a L);
    type IteratorType = GroupParT<'a, A, L>;
    #[inline]
    fn c_index_get(&'a self, gk: &(P, A)) -> Option<Self::IteratorType> {
        Some(group_par_of(self.0.group(gk)?))
    }
}

/// Every group key with its rows, in parallel over the shards and their groups.
pub struct EdgeGroupsPar<'a, P, A, L>(&'a [EdgeShard<P, A, L>]);

impl<'a, P: Col, A: Col, L: LatTop> ParallelIterator for EdgeGroupsPar<'a, P, A, L> {
    type Item = (&'a (P, A), GroupParT<'a, A, L>);
    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        self.0
            .par_iter()
            .flat_map(|s| s.s.groups.par_iter().map(|(gk, g)| (gk, group_par_of(g))))
            .drive_unindexed(consumer)
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> CRelIndexReadAll<'a>
    for StoreView<'a, GroupIdx, P, A, L, M>
{
    type Key = &'a (P, A);
    type Value = (&'a A, &'a L);
    type ValueIteratorType = GroupParT<'a, A, L>;
    type AllIteratorType = EdgeGroupsPar<'a, P, A, L>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        EdgeGroupsPar(&self.0.shards)
    }
}

// `[]`: every row.

/// Every row of a store, borrowed column by column.
pub struct EdgeRows<'a, P, A, L> {
    groups: EdgeGroups<'a, P, A, L>,
    cur: Option<(&'a (P, A), GroupIter<'a, A, L>)>,
}

impl<P, A, L> Clone for EdgeRows<'_, P, A, L> {
    fn clone(&self) -> Self {
        Self {
            groups: self.groups.clone(),
            cur: self.cur.clone(),
        }
    }
}

impl<'a, P, A: Col, L: LatTop> Iterator for EdgeRows<'a, P, A, L> {
    type Item = (&'a P, &'a A, &'a A, &'a L);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(((p, sub), it)) = &mut self.cur
                && let Some((sup, l)) = it.next()
            {
                return Some((p, sup, sub, l));
            }
            let (gk, g) = self.groups.next()?;
            self.cur = Some((gk, g.iter()));
        }
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> RelIndexRead<'a>
    for StoreView<'a, AllIdx, P, A, L, M>
{
    type Key = ();
    type Value = (&'a P, &'a A, &'a A, &'a L);
    type IteratorType = EdgeRows<'a, P, A, L>;
    #[inline]
    fn index_get(&'a self, (): &()) -> Option<Self::IteratorType> {
        (!self.0.is_empty()).then(|| EdgeRows {
            groups: edge_groups(self.0),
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

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> RelIndexReadAll<'a>
    for StoreView<'a, AllIdx, P, A, L, M>
{
    type Key = ();
    type Value = (&'a P, &'a A, &'a A, &'a L);
    type ValueIteratorType = EdgeRows<'a, P, A, L>;
    type AllIteratorType = std::option::IntoIter<((), EdgeRows<'a, P, A, L>)>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        self.index_get(&()).map(|rows| ((), rows)).into_iter()
    }
}

/// Every row of a store, in parallel over the shards and their groups.
pub struct EdgeRowsPar<'a, P, A, L>(&'a [EdgeShard<P, A, L>]);

impl<P, A, L> Clone for EdgeRowsPar<'_, P, A, L> {
    fn clone(&self) -> Self {
        Self(self.0)
    }
}

impl<'a, P: Col, A: Col, L: LatTop> ParallelIterator for EdgeRowsPar<'a, P, A, L> {
    type Item = (&'a P, &'a A, &'a A, &'a L);
    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        self.0
            .par_iter()
            .flat_map(|s| {
                s.s.groups
                    .par_iter()
                    .flat_map(|((p, sub), g)| group_par(g).map(move |(sup, l)| (p, sup, sub, l)))
            })
            .drive_unindexed(consumer)
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> CRelIndexRead<'a>
    for StoreView<'a, AllIdx, P, A, L, M>
{
    type Key = ();
    type Value = (&'a P, &'a A, &'a A, &'a L);
    type IteratorType = EdgeRowsPar<'a, P, A, L>;
    #[inline]
    fn c_index_get(&'a self, (): &()) -> Option<Self::IteratorType> {
        (!self.0.is_empty()).then_some(EdgeRowsPar(&self.0.shards))
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> CRelIndexReadAll<'a>
    for StoreView<'a, AllIdx, P, A, L, M>
{
    type Key = ();
    type Value = (&'a P, &'a A, &'a A, &'a L);
    type ValueIteratorType = EdgeRowsPar<'a, P, A, L>;
    type AllIteratorType = ascent::rayon::option::IntoIter<((), EdgeRowsPar<'a, P, A, L>)>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        self.c_index_get(&()).map(|rows| ((), rows)).into_par_iter()
    }
}

// `[0, 1]`: the `sub`s of `(p, sup)`, each with its value.

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> RelIndexRead<'a>
    for StoreView<'a, SupIdx, P, A, L, M>
{
    type Key = (P, A);
    type Value = (&'a A, &'a L);
    type IteratorType = SubsIter<'a, A, L>;
    #[inline]
    fn index_get(&'a self, k: &(P, A)) -> Option<Self::IteratorType> {
        Some(self.0.shard(&k.0).sups.get(k)?.iter())
    }
    #[inline]
    fn len_estimate(&'a self) -> usize {
        self.0.shards.iter().map(|s| s.sups.len()).sum()
    }
    #[inline]
    fn is_empty(&'a self) -> bool {
        self.0.is_empty()
    }
}

/// Every `(p, sup)` with its rows.
pub struct SupsAll<'a, P, A, L> {
    shards: std::slice::Iter<'a, EdgeShard<P, A, L>>,
    cur: Option<ascent::hashbrown::hash_map::Iter<'a, (P, A), Subs<A, L>>>,
}

impl<'a, P: Col, A: Col, L: LatTop> Iterator for SupsAll<'a, P, A, L> {
    type Item = (&'a (P, A), SubsIter<'a, A, L>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((k, subs)) = self.cur.as_mut().and_then(Iterator::next) {
                return Some((k, subs.iter()));
            }
            self.cur = Some(self.shards.next()?.sups.iter());
        }
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> RelIndexReadAll<'a>
    for StoreView<'a, SupIdx, P, A, L, M>
{
    type Key = &'a (P, A);
    type Value = (&'a A, &'a L);
    type ValueIteratorType = SubsIter<'a, A, L>;
    type AllIteratorType = SupsAll<'a, P, A, L>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        SupsAll {
            shards: self.0.shards.iter(),
            cur: None,
        }
    }
}

/// The rows of one `(p, sup)`, in parallel if there are many.
pub type SupRowsPar<'a, A, L> = ascent::rayon::iter::Either<
    SeqPar<SubsIter<'a, A, L>>,
    ascent::hashbrown::hash_map::rayon::ParIter<'a, A, L>,
>;

fn subs_par<A: Col, L: LatTop>(subs: &Subs<A, L>) -> SupRowsPar<'_, A, L> {
    use ascent::rayon::iter::Either;
    match subs {
        Subs::Many(m) if m.len() >= PAR_MIN => Either::Right(m.par_iter()),
        subs => Either::Left(SeqPar(subs.iter())),
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> CRelIndexRead<'a>
    for StoreView<'a, SupIdx, P, A, L, M>
{
    type Key = (P, A);
    type Value = (&'a A, &'a L);
    type IteratorType = SupRowsPar<'a, A, L>;
    #[inline]
    fn c_index_get(&'a self, k: &(P, A)) -> Option<Self::IteratorType> {
        Some(subs_par(self.0.shard(&k.0).sups.get(k)?))
    }
}

/// Every `(p, sup)` with its rows, in parallel over the shards and their keys.
pub struct SupsPar<'a, P, A, L>(&'a [EdgeShard<P, A, L>]);

impl<'a, P: Col, A: Col, L: LatTop> ParallelIterator for SupsPar<'a, P, A, L> {
    type Item = (&'a (P, A), SupRowsPar<'a, A, L>);
    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        self.0
            .par_iter()
            .flat_map(|s| s.sups.par_iter().map(|(k, subs)| (k, subs_par(subs))))
            .drive_unindexed(consumer)
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> CRelIndexReadAll<'a>
    for StoreView<'a, SupIdx, P, A, L, M>
{
    type Key = &'a (P, A);
    type Value = (&'a A, &'a L);
    type ValueIteratorType = SupRowsPar<'a, A, L>;
    type AllIteratorType = SupsPar<'a, P, A, L>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        SupsPar(&self.0.shards)
    }
}

// `[2]`: the groups `(p, sub)` of `sub`, each row with its `p` first.

/// The rows of the groups `(p, sub)` of one `sub`.
pub struct SubRows<'a, P, A, L, M> {
    c: &'a Store<P, A, L, M>,
    sub: &'a A,
    ps: std::slice::Iter<'a, P>,
    cur: Option<(&'a P, GroupIter<'a, A, L>)>,
}

impl<P, A, L, M> Clone for SubRows<'_, P, A, L, M> {
    fn clone(&self) -> Self {
        Self {
            c: self.c,
            sub: self.sub,
            ps: self.ps.clone(),
            cur: self.cur.clone(),
        }
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> Iterator for SubRows<'a, P, A, L, M> {
    type Item = (&'a P, &'a A, &'a L);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((p, it)) = &mut self.cur
                && let Some((sup, l)) = it.next()
            {
                return Some((p, sup, l));
            }
            let p = self.ps.next()?;
            let g = self
                .c
                .group(&(p.clone(), self.sub.clone()))
                .expect("a listed group is held");
            self.cur = Some((p, g.iter()));
        }
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> StoreView<'a, SubIdx, P, A, L, M> {
    #[inline]
    fn rows(&self, sub: &'a A, ps: &'a [P]) -> SubRows<'a, P, A, L, M> {
        SubRows {
            c: self.0,
            sub,
            ps: ps.iter(),
            cur: None,
        }
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> RelIndexRead<'a>
    for StoreView<'a, SubIdx, P, A, L, M>
{
    type Key = (A,);
    type Value = (&'a P, &'a A, &'a L);
    type IteratorType = SubRows<'a, P, A, L, M>;
    #[inline]
    fn index_get(&'a self, (sub,): &(A,)) -> Option<Self::IteratorType> {
        let (sub, ps) = self.0.subs.get_key_value(sub)?;
        Some(self.rows(sub, ps))
    }
    #[inline]
    fn len_estimate(&'a self) -> usize {
        self.0.subs.len()
    }
    #[inline]
    fn is_empty(&'a self) -> bool {
        self.0.subs.is_empty()
    }
}

/// Every `sub` with the rows of its groups.
pub struct SubsAll<'a, P, A, L, M> {
    view: StoreView<'a, SubIdx, P, A, L, M>,
    it: ascent::hashbrown::hash_map::Iter<'a, A, Vec<P>>,
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> Iterator for SubsAll<'a, P, A, L, M> {
    type Item = ((&'a A,), SubRows<'a, P, A, L, M>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let (sub, ps) = self.it.next()?;
        Some(((sub,), self.view.rows(sub, ps)))
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> RelIndexReadAll<'a>
    for StoreView<'a, SubIdx, P, A, L, M>
{
    type Key = (&'a A,);
    type Value = (&'a P, &'a A, &'a L);
    type ValueIteratorType = SubRows<'a, P, A, L, M>;
    type AllIteratorType = SubsAll<'a, P, A, L, M>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        SubsAll {
            view: View(self.0, PhantomData),
            it: self.0.subs.iter(),
        }
    }
}

/// The rows of the groups `(p, sub)` of one `sub`, in parallel over the groups and over the
/// rows of a large one.
pub struct SubPar<'a, P, A, L, M> {
    c: &'a Store<P, A, L, M>,
    sub: &'a A,
    ps: &'a [P],
}

impl<P, A, L, M> Clone for SubPar<'_, P, A, L, M> {
    fn clone(&self) -> Self {
        Self {
            c: self.c,
            sub: self.sub,
            ps: self.ps,
        }
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> ParallelIterator for SubPar<'a, P, A, L, M> {
    type Item = (&'a P, &'a A, &'a L);
    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        let (c, sub) = (self.c, self.sub);
        self.ps
            .par_iter()
            .flat_map(|p| {
                let g = c
                    .group(&(p.clone(), sub.clone()))
                    .expect("a listed group is held");
                group_par(g).map(move |(sup, l)| (p, sup, l))
            })
            .drive_unindexed(consumer)
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> CRelIndexRead<'a>
    for StoreView<'a, SubIdx, P, A, L, M>
{
    type Key = (A,);
    type Value = (&'a P, &'a A, &'a L);
    type IteratorType = SubPar<'a, P, A, L, M>;
    #[inline]
    fn c_index_get(&'a self, (sub,): &(A,)) -> Option<Self::IteratorType> {
        let (sub, ps) = self.0.subs.get_key_value(sub)?;
        Some(SubPar { c: self.0, sub, ps })
    }
}

/// Every `sub` with the rows of its groups, in parallel over the `sub`s.
pub struct SubsPar<'a, P, A, L, M>(&'a Store<P, A, L, M>);

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> ParallelIterator for SubsPar<'a, P, A, L, M> {
    type Item = ((&'a A,), SubPar<'a, P, A, L, M>);
    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        let c = self.0;
        c.subs
            .par_iter()
            .map(|(sub, ps)| ((sub,), SubPar { c, sub, ps }))
            .drive_unindexed(consumer)
    }
}

impl<'a, P: Col, A: Col, L: LatTop, M: Mode> CRelIndexReadAll<'a>
    for StoreView<'a, SubIdx, P, A, L, M>
{
    type Key = (&'a A,);
    type Value = (&'a P, &'a A, &'a L);
    type ValueIteratorType = SubPar<'a, P, A, L, M>;
    type AllIteratorType = SubsPar<'a, P, A, L, M>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        SubsPar(self.0)
    }
}

// ---------------------------------------------------------------------------------------------
// The provider's macros, as `#[ds(crate::lat::edge)]` calls them. Only `edge`'s list of indices
// is known; any other is a compile error.
// ---------------------------------------------------------------------------------------------

macro_rules! edge_rel_codegen {
    ($($tt:tt)*) => {};
}
pub(crate) use edge_rel_codegen as rel_codegen;

pub(crate) use super::rel;

macro_rules! edge_rel_ind_common {
    ($name:ident, $ft:ty, [[], [0, 1], [0, 1, 2, 3], [0, 2], [2]], $par:ident, ()) => {
        $crate::lat::edge::StoreOf<$ft, $crate::lat::mode!($par)>
    };
}
pub(crate) use edge_rel_ind_common as rel_ind_common;

pub(crate) use super::rel_full_ind;

macro_rules! edge_rel_ind {
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), [], $key:ty, $val:ty) => {
        $crate::lat::AllIdx
    };
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), [0, 1], $key:ty, $val:ty) => {
        $crate::lat::edge::SupIdx
    };
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), [0, 2], $key:ty, $val:ty) => {
        $crate::lat::GroupIdx
    };
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), [2], $key:ty, $val:ty) => {
        $crate::lat::edge::SubIdx
    };
}
pub(crate) use edge_rel_ind as rel_ind;
