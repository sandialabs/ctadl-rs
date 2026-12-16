//! `points` through Ascent's BYODS, with hash-consed points-to sets: `#[ds(crate::ptset)]
//! relation r(A, B, V, L);` behaves as `#[ds(crate::lat)]` does on it, a lattice relation whose
//! rows are keyed by `(a, b, v)`, grouped by `(a, b)`, and read by `[]`, `[0]` and `[0, 1]`.
//!
//! # Two forms of a group
//!
//! A version's store ([`Common`]) holds each group `(a, b)` in one of two forms:
//!
//! - **plain**, as [`crate::lat`] holds it ([`lat::Shard`], [`lat::Group`]): each value, at the
//!   top of the lattice or with its value in a side map. `new` and `delta` take this form; they
//!   are written row by row and read by key, and Ascent walks them row by row.
//! - **shared**, which `total` takes ([`SetGroup`]): its values at the top are a [`SetRef`], one
//!   value id inline, or the id of an interned, sorted set of value ids that every group with
//!   the same set shares. Its other values stay in a side map by value id. Each shard keeps the
//!   values and the sets in its own [`Arena`], freed with the store.
//!
//! The merge moves every row it puts in `total` into the shared form. A key the merge adds to
//! many values at once takes the union of its old set and the values added; the merge memoizes
//! `(old set, values added)`, so the keys that share a set and receive the same values cost one
//! union between them. A set that no group holds any more stays in the arena until the arena has
//! doubled since it was last compacted, and then the merge copies out only the sets in use.
//!
//! Every read takes both forms, so whichever form a version holds, it reads the same rows.
//! Ascent moves `total` into `delta` at the start of a looping SCC, so `delta` can hold the
//! shared form; the first merge moves it back, as a swap when `total` is empty.
//!
//! # How Ascent drives it
//!
//! As [`crate::lat`]: a derived row reaches `new` unless `total` or `delta` covers it; `new`
//! joins a top value at once and defers any other to the merge. The merge first joins `delta`
//! into `total`, then each group of `new` into `total`: a group `total` lacks becomes a group of
//! `delta`; for one it has, `delta` gets the rows whose value grew, each with its whole value.
//! So `delta` holds the same rows as under [`crate::lat`], and the rules derive the same rows.
//!
//! The views report what [`crate::lat`]'s report as their `len_estimate`: the groups for
//! `[0, 1]`, the first columns for `[0]`, and one, or none when empty, for `[]`.
//!
//! Under `ascent_par!` each store is split into shards by the hash of the group key's first
//! column, so that the groups of one `a` (one function, for `points`) share their sets, which is
//! nearly all the sharing there is. Writes to `new` lock their shard; the merge runs every shard
//! on its own thread. A value or a set that groups of several shards hold is kept once in each.

use std::hash::{BuildHasher, BuildHasherDefault, Hash};
use std::marker::PhantomData;

use ascent::hashbrown::HashTable;
use ascent::hashbrown::hash_map::{self, Entry};
use ascent::internal::{
    CRelFullIndexWrite, CRelIndexRead, CRelIndexReadAll, CRelIndexWrite, Freezable,
    RelFullIndexRead, RelFullIndexWrite, RelIndexMerge, RelIndexRead, RelIndexReadAll,
    RelIndexWrite, ToRelIndex,
};
use ascent::rayon::iter::Either;
use ascent::rayon::iter::plumbing::UnindexedConsumer;
use ascent::rayon::prelude::*;
use rustc_hash::FxHasher;

use crate::lat::{self, Group, GroupIter, LatTop, Map, Mode, Noop, PAR_MIN, SeqPar, shard_index};

/// A column of a row: what a group key or a value needs.
pub trait Col: Clone + Hash + Eq + Send + Sync + 'static {}
impl<T: Clone + Hash + Eq + Send + Sync + 'static> Col for T {}

#[inline]
fn fx<T: Hash + ?Sized>(t: &T) -> u64 {
    BuildHasherDefault::<FxHasher>::default().hash_one(t)
}

// ---------------------------------------------------------------------------------------------
// Shared sets
// ---------------------------------------------------------------------------------------------

/// A group's values at the top: none, one value id, or an interned set of two or more.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub enum SetRef {
    #[default]
    Empty,
    One(u32),
    Many(u32),
}

/// A shard's values and sets, by id. Append-only, except that [`Arena::compact`] drops the sets
/// no group holds.
pub struct Arena<V> {
    vals: Vec<V>,
    val_ids: HashTable<u32>,
    /// The sets' value ids, each set sorted, one after another.
    elems: Vec<u32>,
    /// Each set's start in `elems` and its length.
    sets: Vec<(u32, u32)>,
    set_ids: HashTable<u32>,
    /// `elems.len()` after the last compaction.
    compacted: usize,
}

impl<V> Default for Arena<V> {
    fn default() -> Self {
        Self {
            vals: Vec::new(),
            val_ids: HashTable::new(),
            elems: Vec::new(),
            sets: Vec::new(),
            set_ids: HashTable::new(),
            compacted: 0,
        }
    }
}

/// The fewest set elements an arena compacts at.
const COMPACT_MIN: usize = 1 << 16;

#[inline]
fn set_of<'a>(elems: &'a [u32], sets: &[(u32, u32)], i: u32) -> &'a [u32] {
    let (a, n) = sets[i as usize];
    &elems[a as usize..(a + n) as usize]
}

/// Merges the sorted `a` and `b` into `out`.
fn union_into(a: &[u32], b: &[u32], out: &mut Vec<u32>) {
    out.reserve(a.len() + b.len());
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
}

/// A merge's memo of unions: `(old set, values added) → new set`, the values added kept in
/// `elems`.
#[derive(Default)]
struct Memo {
    elems: Vec<u32>,
    table: HashTable<(SetRef, u32, u32, SetRef)>,
}

/// What one merge reuses between groups.
#[derive(Default)]
struct Scratch {
    memo: Memo,
    union: Vec<u32>,
    added: Vec<u32>,
}

impl<V: Col> Arena<V> {
    #[inline]
    fn val(&self, i: u32) -> &V {
        &self.vals[i as usize]
    }

    #[inline]
    fn val_id(&self, v: &V) -> Option<u32> {
        if self.vals.is_empty() {
            return None;
        }
        self.val_ids
            .find(fx(v), |&i| self.vals[i as usize] == *v)
            .copied()
    }

    fn intern_val(&mut self, v: &V) -> u32 {
        let h = fx(v);
        if let Some(&i) = self.val_ids.find(h, |&i| self.vals[i as usize] == *v) {
            return i;
        }
        let i = u32::try_from(self.vals.len()).expect("fewer than 2^32 values in a shard");
        self.vals.push(v.clone());
        let vals = &self.vals;
        self.val_ids.insert_unique(h, i, |&j| fx(&vals[j as usize]));
        i
    }

    /// The value ids of `s`, sorted.
    #[inline]
    fn ids<'a>(&'a self, s: &'a SetRef) -> &'a [u32] {
        match s {
            SetRef::Empty => &[],
            SetRef::One(v) => std::slice::from_ref(v),
            SetRef::Many(i) => set_of(&self.elems, &self.sets, *i),
        }
    }

    /// The set of the sorted ids `s`.
    fn intern_set(&mut self, s: &[u32]) -> SetRef {
        match s {
            [] => return SetRef::Empty,
            [v] => return SetRef::One(*v),
            _ => {}
        }
        let h = fx(s);
        let (elems, sets) = (&self.elems, &self.sets);
        if let Some(&i) = self.set_ids.find(h, |&i| set_of(elems, sets, i) == s) {
            return SetRef::Many(i);
        }
        let start = u32::try_from(self.elems.len()).expect("fewer than 2^32 set elements");
        let i = u32::try_from(self.sets.len()).expect("fewer than 2^32 sets");
        self.elems.extend_from_slice(s);
        self.sets.push((start, s.len() as u32));
        let (elems, sets) = (&self.elems, &self.sets);
        self.set_ids
            .insert_unique(h, i, |&j| fx(set_of(elems, sets, j)));
        SetRef::Many(i)
    }

    /// `old` with the sorted ids `added`, which it lacks.
    fn add(
        &mut self,
        sc_memo: &mut Memo,
        old: SetRef,
        added: &[u32],
        union: &mut Vec<u32>,
    ) -> SetRef {
        union.clear();
        if !matches!(old, SetRef::Many(_)) {
            union_into(self.ids(&old), added, union);
            return self.intern_set(union);
        }
        let h = fx(&(old, added));
        let memo = &*sc_memo;
        if let Some(&(_, _, _, r)) = memo.table.find(h, |&(o, a, n, _)| {
            o == old && &memo.elems[a as usize..(a + n) as usize] == added
        }) {
            return r;
        }
        union_into(self.ids(&old), added, union);
        let r = self.intern_set(union);
        let a = sc_memo.elems.len() as u32;
        sc_memo.elems.extend_from_slice(added);
        let elems = &sc_memo.elems;
        sc_memo
            .table
            .insert_unique(h, (old, a, added.len() as u32, r), |&(o, a, n, _)| {
                fx(&(o, &elems[a as usize..(a + n) as usize]))
            });
        r
    }

    /// Whether the sets have grown enough since the last compaction to compact them.
    #[inline]
    fn wants_compaction(&self) -> bool {
        self.elems.len() > 2 * self.compacted.max(COMPACT_MIN)
    }

    /// Keeps only the sets that `refs` name, renumbering them there.
    fn compact<'a>(&mut self, refs: impl Iterator<Item = &'a mut SetRef>) {
        let mut remap = vec![u32::MAX; self.sets.len()];
        let mut elems = Vec::new();
        let mut sets = Vec::new();
        for r in refs {
            if let SetRef::Many(i) = r {
                let j = &mut remap[*i as usize];
                if *j == u32::MAX {
                    *j = sets.len() as u32;
                    let s = set_of(&self.elems, &self.sets, *i);
                    sets.push((elems.len() as u32, s.len() as u32));
                    elems.extend_from_slice(s);
                }
                *i = *j;
            }
        }
        self.elems = elems;
        self.sets = sets;
        self.set_ids = HashTable::with_capacity(self.sets.len());
        for i in 0..self.sets.len() as u32 {
            let (elems, sets) = (&self.elems, &self.sets);
            self.set_ids
                .insert_unique(fx(set_of(elems, sets, i)), i, |&j| {
                    fx(set_of(elems, sets, j))
                });
        }
        self.compacted = self.elems.len();
    }
}

/// A group in the shared form: its values at the top as a [`SetRef`], any other by value id
/// with its value.
pub struct SetGroup<L> {
    always: SetRef,
    cond: Option<Box<Map<u32, L>>>,
}

impl<L> Default for SetGroup<L> {
    fn default() -> Self {
        Self {
            always: SetRef::Empty,
            cond: None,
        }
    }
}

/// Joins `rows`, each value with its own key, into `g`; calls `changed` with each value whose
/// value grew and the value it has now.
fn join_rows<V: Col, L: LatTop>(
    g: &mut SetGroup<L>,
    arena: &mut Arena<V>,
    sc: &mut Scratch,
    rows: impl IntoIterator<Item = (V, L)>,
    mut changed: impl FnMut(V, &L),
) {
    sc.added.clear();
    for (v, l) in rows {
        let i = arena.intern_val(&v);
        if arena.ids(&g.always).binary_search(&i).is_ok() {
            continue;
        }
        if l.is_top() {
            if let Some(c) = &mut g.cond {
                c.remove(&i);
                if c.is_empty() {
                    g.cond = None;
                }
            }
            sc.added.push(i);
            changed(v, L::top());
            continue;
        }
        let c = g.cond.get_or_insert_with(Box::default);
        match c.entry(i) {
            Entry::Vacant(e) => changed(v, e.insert(l)),
            Entry::Occupied(mut e) => {
                if !e.get_mut().join_mut(l) {
                    continue;
                }
                if e.get().is_top() {
                    e.remove();
                    if c.is_empty() {
                        g.cond = None;
                    }
                    sc.added.push(i);
                    changed(v, L::top());
                } else {
                    changed(v, e.get());
                }
            }
        }
    }
    if !sc.added.is_empty() {
        sc.added.sort_unstable();
        g.always = arena.add(&mut sc.memo, g.always, &sc.added, &mut sc.union);
    }
}

// ---------------------------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------------------------

/// One shard of a [`Common`]: its groups in the plain form, with the plain form's pending writes,
/// and its groups in the shared form, with their arena.
pub struct Shard<A, B, V, L> {
    plain: lat::Shard<(A, B), (V,), L>,
    sets: Map<(A, B), SetGroup<L>>,
    arena: Arena<V>,
}

impl<A, B, V, L> Default for Shard<A, B, V, L> {
    fn default() -> Self {
        Self {
            plain: lat::Shard::default(),
            sets: Map::default(),
            arena: Arena::default(),
        }
    }
}

/// One group's rows, in either form or both.
pub struct KeyRef<'a, V, L> {
    plain: Option<&'a Group<(V,), L>>,
    shared: Option<(&'a SetGroup<L>, &'a Arena<V>)>,
}

impl<V, L> Clone for KeyRef<'_, V, L> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<V, L> Copy for KeyRef<'_, V, L> {}

impl<'a, V: Col, L: LatTop> KeyRef<'a, V, L> {
    fn len(&self) -> usize {
        self.plain.map_or(0, Group::len)
            + self.shared.map_or(0, |(g, a)| {
                a.ids(&g.always).len() + g.cond.as_ref().map_or(0, |c| c.len())
            })
    }

    fn get(&self, v: &V) -> Option<&'a L> {
        if let Some(l) = self.plain.and_then(|g| g.get(&(v.clone(),))) {
            return Some(l);
        }
        let (g, a) = self.shared?;
        let i = a.val_id(v)?;
        if a.ids(&g.always).binary_search(&i).is_ok() {
            return Some(L::top());
        }
        g.cond.as_ref()?.get(&i)
    }

    fn iter(self) -> Rows<'a, V, L> {
        let (vals, ids, cond): (&[V], &[u32], _) = match self.shared {
            Some((g, a)) => (&a.vals, a.ids(&g.always), g.cond.as_ref().map(|c| c.iter())),
            None => (&[], &[], None),
        };
        Rows {
            plain: self.plain.map(Group::iter),
            vals,
            ids: ids.iter(),
            cond,
        }
    }

    fn par(self) -> impl ParallelIterator<Item = (&'a V, &'a L)> + 'a {
        if self.len() < PAR_MIN {
            return Either::Left(SeqPar(self.iter()));
        }
        let plain = match self.plain {
            Some(g) => Either::Left(lat::group_par(g).map(|(k, l)| (&k.0, l))),
            None => Either::Right(ascent::rayon::iter::empty()),
        };
        let shared = match self.shared {
            Some((g, a)) => {
                let vals: &'a [V] = &a.vals;
                let always = a
                    .ids(&g.always)
                    .par_iter()
                    .map(move |&i| (&vals[i as usize], L::top()));
                let cond = match g.cond.as_deref() {
                    Some(c) => {
                        Either::Left(c.par_iter().map(move |(&i, l)| (&vals[i as usize], l)))
                    }
                    None => Either::Right(ascent::rayon::iter::empty()),
                };
                Either::Left(always.chain(cond))
            }
            None => Either::Right(ascent::rayon::iter::empty()),
        };
        Either::Right(plain.chain(shared))
    }
}

/// One group's rows, each value with its value.
pub struct Rows<'a, V, L> {
    plain: Option<GroupIter<'a, (V,), L>>,
    vals: &'a [V],
    ids: std::slice::Iter<'a, u32>,
    cond: Option<hash_map::Iter<'a, u32, L>>,
}

impl<V, L> Clone for Rows<'_, V, L> {
    fn clone(&self) -> Self {
        Self {
            plain: self.plain.clone(),
            vals: self.vals,
            ids: self.ids.clone(),
            cond: self.cond.clone(),
        }
    }
}

impl<'a, V, L: LatTop> Iterator for Rows<'a, V, L> {
    type Item = (&'a V, &'a L);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(p) = &mut self.plain {
            if let Some((k, l)) = p.next() {
                return Some((&k.0, l));
            }
            self.plain = None;
        }
        let vals = self.vals;
        if let Some(&i) = self.ids.next() {
            return Some((&vals[i as usize], L::top()));
        }
        let (&i, l) = self.cond.as_mut()?.next()?;
        Some((&vals[i as usize], l))
    }
}

impl<A: Col, B: Col, V: Col, L: LatTop> Shard<A, B, V, L> {
    #[inline]
    fn key(&self, gk: &(A, B)) -> Option<KeyRef<'_, V, L>> {
        let plain = if self.plain.groups.is_empty() {
            None
        } else {
            self.plain.groups.get(gk)
        };
        let shared = if self.sets.is_empty() {
            None
        } else {
            self.sets.get(gk).map(|g| (g, &self.arena))
        };
        (plain.is_some() || shared.is_some()).then_some(KeyRef { plain, shared })
    }

    #[inline]
    fn keys(&self) -> usize {
        self.plain.groups.len() + self.sets.len()
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.plain.groups.is_empty() && self.sets.is_empty()
    }

    /// The group at `gk` in the shared form, made if it is not there; a new one's key goes to
    /// `added`, if given.
    fn shared_group<'s>(
        sets: &'s mut Map<(A, B), SetGroup<L>>,
        gk: (A, B),
        added: Option<&mut Vec<(A, B)>>,
    ) -> &'s mut SetGroup<L> {
        match sets.entry(gk) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => {
                if let Some(added) = added {
                    added.push(e.key().clone());
                }
                e.insert(SetGroup::default())
            }
        }
    }
}

/// What a shard's merge added: whether `total`'s first columns must be listed again, and, if
/// asked, the group keys new to `total` and those of `delta`.
struct Merged<GK> {
    relist: bool,
    total: Vec<GK>,
    delta: Vec<GK>,
}

/// The merge of the module doc, on one shard of each version: `delta` into `total`, every row of
/// `total` into the shared form, and `new` onto `total`, leaving in `delta` the rows that changed.
fn merge_shard<A: Col, B: Col, V: Col, L: LatTop>(
    n: &mut Shard<A, B, V, L>,
    d: &mut Shard<A, B, V, L>,
    t: &mut Shard<A, B, V, L>,
    rec: bool,
) -> Merged<(A, B)> {
    n.plain.flush(false);
    d.plain.flush(false);
    t.plain.flush(false);
    let mut out = Merged {
        relist: false,
        total: Vec::new(),
        delta: Vec::new(),
    };
    // At the start of an SCC `delta` holds every row so far, and `total` none.
    if t.is_empty() {
        std::mem::swap(&mut d.sets, &mut t.sets);
        std::mem::swap(&mut d.arena, &mut t.arena);
        std::mem::swap(&mut d.plain.groups, &mut t.plain.groups);
        out.relist = true;
    }
    let mut sc = Scratch::default();
    let mut added = rec.then(Vec::new);
    // `total`'s own plain rows (seeds), and `delta`'s.
    if !t.plain.groups.is_empty() {
        out.relist = true;
    }
    let t_plain = std::mem::take(&mut t.plain.groups);
    for (gk, g) in t_plain.into_iter().chain(d.plain.groups.drain()) {
        let tg = Shard::<A, B, V, L>::shared_group(&mut t.sets, gk, added.as_mut());
        let rows = g.into_rows().map(|((v,), l)| (v, l));
        join_rows(tg, &mut t.arena, &mut sc, rows, |_, _| {});
    }
    // `delta` in the shared form, when `total` was not empty.
    if !d.sets.is_empty() {
        let da = std::mem::take(&mut d.arena);
        for (gk, g) in d.sets.drain() {
            let tg = Shard::<A, B, V, L>::shared_group(&mut t.sets, gk, added.as_mut());
            let always = da
                .ids(&g.always)
                .iter()
                .map(|&i| (da.val(i).clone(), L::top().clone()));
            let cond = g
                .cond
                .into_iter()
                .flat_map(|c| *c)
                .map(|(i, l)| (da.val(i).clone(), l));
            join_rows(tg, &mut t.arena, &mut sc, always.chain(cond), |_, _| {});
        }
    }
    d.arena = Arena::default();
    out.total = added.unwrap_or_default();
    for (gk, ng) in n.plain.groups.drain() {
        match t.sets.get_mut(&gk) {
            None => {
                if rec {
                    out.delta.push(gk.clone());
                }
                d.plain.groups.insert(gk, ng);
            }
            Some(tg) => {
                let mut dg = Group::default();
                let rows = ng.into_rows().map(|((v,), l)| (v, l));
                join_rows(tg, &mut t.arena, &mut sc, rows, |v, l| {
                    dg.put((v,), l.clone())
                });
                if !dg.is_empty() {
                    if rec {
                        out.delta.push(gk.clone());
                    }
                    d.plain.groups.insert(gk, dg);
                }
            }
        }
    }
    if t.arena.wants_compaction() {
        t.arena.compact(t.sets.values_mut().map(|g| &mut g.always));
    }
    out
}

/// A relation version's rows: Ascent's `ind_common` for a `#[ds(crate::ptset)]` relation
/// `(A, B, V, L)`, grouped by `(A, B)`, with the groups listed by `A` for `[0]`, in one shard
/// ([`lat::Ser`]) or many ([`lat::Par`]).
pub struct Common<A, B, V, L, M> {
    shards: Box<[Shard<A, B, V, L>]>,
    firsts: Map<A, Vec<B>>,
    _m: PhantomData<fn() -> M>,
}

/// The store type of a row `(A, B, V, L)`, for the provider's macros.
pub trait Row {
    type Common<M>;
}

impl<A, B, V, L> Row for (A, B, V, L) {
    type Common<M> = Common<A, B, V, L, M>;
}

impl<A, B, V, L, M: Mode> Default for Common<A, B, V, L, M> {
    fn default() -> Self {
        let n = if M::PAR {
            ascent::internal::shards_count()
        } else {
            1
        };
        debug_assert!(n.is_power_of_two());
        Self {
            shards: (0..n).map(|_| Shard::default()).collect(),
            firsts: Map::default(),
            _m: PhantomData,
        }
    }
}

#[inline]
fn add_first<A: Col, B: Col>(firsts: &mut Map<A, Vec<B>>, (a, b): &(A, B)) {
    firsts.entry(a.clone()).or_default().push(b.clone());
}

type Row4<A, B, V, L> = (A, B, V, L);

impl<A: Col, B: Col, V: Col, L: LatTop, M: Mode> Common<A, B, V, L, M> {
    /// The shard of `gk`, by its first column, so that the groups of one `a` share their sets;
    /// with one shard, no hash.
    #[inline]
    fn shard_of(&self, gk: &(A, B)) -> usize {
        if M::PAR {
            shard_index(&gk.0, self.shards.len())
        } else {
            0
        }
    }

    #[inline]
    fn key(&self, gk: &(A, B)) -> Option<KeyRef<'_, V, L>> {
        self.shards[self.shard_of(gk)].key(gk)
    }

    /// The number of groups.
    #[inline]
    fn keys(&self) -> usize {
        self.shards.iter().map(Shard::keys).sum()
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.shards.iter().all(Shard::is_empty)
    }

    /// Joins `row` into the plain form; whether its value there grew.
    fn insert(&mut self, (a, b, v, l): Row4<A, B, V, L>) -> bool {
        let gk = (a, b);
        let i = self.shard_of(&gk);
        let s = &mut self.shards[i];
        match s.plain.groups.entry(gk) {
            Entry::Occupied(e) => e.into_mut().join((v,), l),
            Entry::Vacant(e) => {
                if !s.sets.contains_key(e.key()) {
                    add_first(&mut self.firsts, e.key());
                }
                e.insert(Group::default()).join((v,), l)
            }
        }
    }

    /// A rule's row into `new`, as [`crate::lat`]'s `insert_new`.
    fn insert_new(&mut self, row: Row4<A, B, V, L>) -> bool {
        if row.3.is_top() {
            return self.insert(row);
        }
        let (a, b, v, l) = row;
        let gk = (a, b);
        let i = self.shard_of(&gk);
        let s = &mut self.shards[i].plain;
        let batch = s.batch.get_mut().expect("no rule panicked holding a shard");
        lat::Shard::defer(&s.groups, batch, gk, (v,), l)
    }

    /// [`Common::insert_new`] through `&self`, under `ascent_par!`.
    fn insert_shared_new(&self, row: &Row4<A, B, V, L>) -> bool {
        let (a, b, v, l) = row.clone();
        let gk = (a, b);
        let s = &self.shards[self.shard_of(&gk)].plain;
        let mut pending = s.pending.lock().expect("no rule panicked holding a shard");
        if l.is_top() {
            return pending.entry(gk).or_default().join((v,), l);
        }
        let mut batch = s.batch.lock().expect("no rule panicked holding a shard");
        lat::Shard::defer(&pending, &mut batch, gk, (v,), l)
    }

    /// Joins `row` into its shard's pending groups, through `&self`.
    fn insert_shared(&self, row: &Row4<A, B, V, L>) -> bool {
        let (a, b, v, l) = row.clone();
        let gk = (a, b);
        let mut p = self.shards[self.shard_of(&gk)]
            .plain
            .pending
            .lock()
            .expect("no rule panicked holding a shard");
        p.entry(gk).or_default().join((v,), l)
    }

    /// Whether the value held at `row`'s key covers its value.
    #[inline]
    fn covers(&self, (a, b, v, l): &Row4<A, B, V, L>) -> bool {
        let gk = (a.clone(), b.clone());
        self.key(&gk).and_then(|k| k.get(v)).is_some_and(|t| l <= t)
    }

    fn for_shards<T: Send>(
        shards: &mut [Shard<A, B, V, L>],
        f: impl Fn(&mut Shard<A, B, V, L>) -> T + Sync + Send,
    ) -> Vec<T> {
        if M::PAR {
            shards.par_iter_mut().map(f).collect()
        } else {
            shards.iter_mut().map(f).collect()
        }
    }

    /// Folds the pending writes into the plain form.
    fn flush(&mut self) {
        if self.shards.iter_mut().all(|s| {
            s.plain.pending.get_mut().expect("unpoisoned").is_empty()
                && s.plain.batch.get_mut().expect("unpoisoned").is_empty()
        }) {
            return;
        }
        let added = Self::for_shards(&mut self.shards, |s| {
            let mut gks = s.plain.flush(true);
            gks.retain(|gk| !s.sets.contains_key(gk));
            gks
        });
        for gk in added.iter().flatten() {
            add_first(&mut self.firsts, gk);
        }
    }

    fn list_firsts(&mut self) {
        self.firsts.clear();
        for s in self.shards.iter() {
            for gk in s.plain.groups.keys() {
                add_first(&mut self.firsts, gk);
            }
            for gk in s.sets.keys() {
                if !s.plain.groups.contains_key(gk) {
                    add_first(&mut self.firsts, gk);
                }
            }
        }
    }

    /// Moves every row out, one per key, leaving the store empty.
    pub fn take_rows(&mut self) -> Vec<Row4<A, B, V, L>> {
        self.flush();
        self.firsts.clear();
        // Every row into the shared form, so a key in both forms comes out once.
        Self::for_shards(&mut self.shards, |s| {
            merge_shard(&mut Shard::default(), &mut Shard::default(), s, false);
        });
        let mut n = 0;
        let (mut keys, mut sets, mut elems, mut vals) = (0, 0, 0, 0);
        for s in self.shards.iter() {
            let a = &s.arena;
            n += s
                .sets
                .values()
                .map(|g| a.ids(&g.always).len() + g.cond.as_ref().map_or(0, |c| c.len()))
                .sum::<usize>();
            keys += s.sets.len();
            sets += a.sets.len();
            elems += a.elems.len();
            vals += a.vals.len();
        }
        if n > 0 {
            log::debug!(
                "shared points-to sets: {n} rows, {keys} keys, {sets} sets of {elems} values \
                 in all, {vals} distinct values"
            );
        }
        let mut rows = Vec::with_capacity(n);
        for s in self.shards.iter_mut() {
            let a = std::mem::take(&mut s.arena);
            for ((ka, kb), g) in std::mem::take(&mut s.sets) {
                for &i in a.ids(&g.always) {
                    rows.push((ka.clone(), kb.clone(), a.val(i).clone(), L::top().clone()));
                }
                for (i, l) in g.cond.into_iter().flat_map(|c| *c) {
                    rows.push((ka.clone(), kb.clone(), a.val(i).clone(), l));
                }
            }
        }
        rows
    }
}

impl<A: Col, B: Col, V: Col, L: LatTop, M: Mode> RelIndexMerge for Common<A, B, V, L, M> {
    fn move_index_contents(from: &mut Self, to: &mut Self) {
        from.flush();
        to.flush();
        let shards = from.shards.iter_mut().zip(to.shards.iter_mut());
        for (f, t) in shards {
            merge_shard(&mut Shard::default(), f, t, false);
        }
        from.firsts.clear();
        to.list_firsts();
    }

    fn merge_delta_to_total_new_to_delta(new: &mut Self, delta: &mut Self, total: &mut Self) {
        let merge = |((n, d), t): (
            (&mut Shard<_, _, _, _>, &mut Shard<_, _, _, _>),
            &mut Shard<_, _, _, _>,
        )| { merge_shard(n, d, t, true) };
        let merged: Vec<Merged<(A, B)>> = if M::PAR {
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
        new.firsts.clear();
        delta.firsts.clear();
        let relist = merged.iter().any(|m| m.relist);
        for m in &merged {
            for gk in &m.delta {
                add_first(&mut delta.firsts, gk);
            }
            if !relist {
                for gk in &m.total {
                    add_first(&mut total.firsts, gk);
                }
            }
        }
        if relist {
            total.list_firsts();
        }
    }
}

impl<A: Col, B: Col, V: Col, L: LatTop, M: Mode> Freezable for Common<A, B, V, L, M> {
    fn freeze(&mut self) {
        self.flush();
    }
}

// ---------------------------------------------------------------------------------------------
// The views
// ---------------------------------------------------------------------------------------------

/// The full index: whether a row is covered, and the one way rows get in.
#[derive(Default)]
pub struct FullIdx;
/// `[0, 1]`: the group.
#[derive(Default)]
pub struct GroupIdx;
/// `[]`: every group.
#[derive(Default)]
pub struct AllIdx;
/// `[0]`: the groups of the first column.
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

type C<A, B, V, L, M> = Common<A, B, V, L, M>;

macro_rules! to_view {
    ($idx:ident, $wkey:ty, $wval:ty) => {
        impl<A: Col, B: Col, V: Col, L: LatTop, M: Mode> ToRelIndex<C<A, B, V, L, M>> for $idx {
            type RelIndex<'a>
                = View<'a, $idx, C<A, B, V, L, M>>
            where
                Self: 'a,
                C<A, B, V, L, M>: 'a;
            #[inline(always)]
            fn to_rel_index<'a>(&'a self, c: &'a C<A, B, V, L, M>) -> Self::RelIndex<'a> {
                View(c, PhantomData)
            }
            type RelIndexWrite<'a>
                = Noop<$wkey, $wval>
            where
                Self: 'a,
                C<A, B, V, L, M>: 'a;
            #[inline(always)]
            fn to_rel_index_write<'a>(
                &'a mut self,
                _: &'a mut C<A, B, V, L, M>,
            ) -> Self::RelIndexWrite<'a> {
                Noop(PhantomData)
            }
        }

        impl<A: Col, B: Col, V: Col, L: LatTop, M: Mode> CRelIndexWrite
            for View<'_, $idx, C<A, B, V, L, M>>
        {
            type Key = $wkey;
            type Value = $wval;
            #[inline(always)]
            fn index_insert(&self, _: $wkey, _: $wval) {}
        }
    };
}
to_view!(GroupIdx, (A, B), (V, L));
to_view!(AllIdx, (), (A, B, V, L));
to_view!(FirstIdx, (A,), (B, V, L));

// The full index.

impl<A: Col, B: Col, V: Col, L: LatTop, M: Mode> ToRelIndex<C<A, B, V, L, M>> for FullIdx {
    type RelIndex<'a>
        = View<'a, FullIdx, C<A, B, V, L, M>>
    where
        Self: 'a,
        C<A, B, V, L, M>: 'a;
    #[inline(always)]
    fn to_rel_index<'a>(&'a self, c: &'a C<A, B, V, L, M>) -> Self::RelIndex<'a> {
        View(c, PhantomData)
    }
    type RelIndexWrite<'a>
        = FullMut<'a, C<A, B, V, L, M>>
    where
        Self: 'a,
        C<A, B, V, L, M>: 'a;
    #[inline(always)]
    fn to_rel_index_write<'a>(
        &'a mut self,
        c: &'a mut C<A, B, V, L, M>,
    ) -> Self::RelIndexWrite<'a> {
        FullMut(c)
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> RelFullIndexRead<'a>
    for View<'a, FullIdx, C<A, B, V, L, M>>
{
    type Key = Row4<A, B, V, L>;
    #[inline]
    fn contains_key(&'a self, row: &Self::Key) -> bool {
        self.0.covers(row)
    }
}

impl<A: Col, B: Col, V: Col, L: LatTop, M: Mode> CRelFullIndexWrite
    for View<'_, FullIdx, C<A, B, V, L, M>>
{
    type Key = Row4<A, B, V, L>;
    type Value = ();
    #[inline]
    fn insert_if_not_present(&self, row: &Self::Key, _: ()) -> bool {
        self.0.insert_shared_new(row)
    }
}

impl<A: Col, B: Col, V: Col, L: LatTop, M: Mode> CRelIndexWrite
    for View<'_, FullIdx, C<A, B, V, L, M>>
{
    type Key = Row4<A, B, V, L>;
    type Value = ();
    #[inline]
    fn index_insert(&self, row: Self::Key, _: ()) {
        self.0.insert_shared(&row);
    }
}

impl<A: Col, B: Col, V: Col, L: LatTop, M: Mode> RelFullIndexWrite
    for FullMut<'_, C<A, B, V, L, M>>
{
    type Key = Row4<A, B, V, L>;
    type Value = ();
    #[inline]
    fn insert_if_not_present(&mut self, row: &Self::Key, _: ()) -> bool {
        self.0.insert_new(row.clone())
    }
}

impl<A: Col, B: Col, V: Col, L: LatTop, M: Mode> RelIndexWrite for FullMut<'_, C<A, B, V, L, M>> {
    type Key = Row4<A, B, V, L>;
    type Value = ();
    #[inline]
    fn index_insert(&mut self, row: Self::Key, _: ()) {
        self.0.insert(row);
    }
}

impl<X> RelIndexMerge for FullMut<'_, X> {
    #[inline(always)]
    fn move_index_contents(_: &mut Self, _: &mut Self) {}
    #[inline(always)]
    fn merge_delta_to_total_new_to_delta(_: &mut Self, _: &mut Self, _: &mut Self) {}
}

// Every group, shard by shard, in either form.

/// Every group key with its rows.
pub struct Keys<'a, A, B, V, L> {
    shards: std::slice::Iter<'a, Shard<A, B, V, L>>,
    plain: Option<hash_map::Iter<'a, (A, B), Group<(V,), L>>>,
    sets: Option<(hash_map::Iter<'a, (A, B), SetGroup<L>>, &'a Arena<V>)>,
}

impl<'a, A, B, V, L> Keys<'a, A, B, V, L> {
    fn new(shards: &'a [Shard<A, B, V, L>]) -> Self {
        Self {
            shards: shards.iter(),
            plain: None,
            sets: None,
        }
    }
}

impl<'a, A, B, V, L> Iterator for Keys<'a, A, B, V, L> {
    type Item = (&'a (A, B), KeyRef<'a, V, L>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(it) = &mut self.plain {
                if let Some((gk, g)) = it.next() {
                    let k = KeyRef {
                        plain: Some(g),
                        shared: None,
                    };
                    return Some((gk, k));
                }
                self.plain = None;
            }
            if let Some((it, a)) = &mut self.sets {
                if let Some((gk, g)) = it.next() {
                    let k = KeyRef {
                        plain: None,
                        shared: Some((g, *a)),
                    };
                    return Some((gk, k));
                }
                self.sets = None;
            }
            let s = self.shards.next()?;
            self.plain = Some(s.plain.groups.iter());
            self.sets = Some((s.sets.iter(), &s.arena));
        }
    }
}

/// Every group key with its rows, in parallel over the shards and their groups.
fn keys_par<'a, A: Col, B: Col, V: Col, L: LatTop>(
    shards: &'a [Shard<A, B, V, L>],
) -> impl ParallelIterator<Item = (&'a (A, B), KeyRef<'a, V, L>)> + 'a {
    shards.par_iter().flat_map(|s| {
        let plain = s.plain.groups.par_iter().map(|(gk, g)| {
            (
                gk,
                KeyRef {
                    plain: Some(g),
                    shared: None,
                },
            )
        });
        let a = &s.arena;
        let sets = s.sets.par_iter().map(move |(gk, g)| {
            (
                gk,
                KeyRef {
                    plain: None,
                    shared: Some((g, a)),
                },
            )
        });
        plain.chain(sets)
    })
}

/// One group's rows, in parallel if it is large.
pub struct KeyPar<'a, V, L>(KeyRef<'a, V, L>);

impl<V, L> Clone for KeyPar<'_, V, L> {
    fn clone(&self) -> Self {
        Self(self.0)
    }
}

impl<'a, V: Col, L: LatTop> ParallelIterator for KeyPar<'a, V, L> {
    type Item = (&'a V, &'a L);
    fn drive_unindexed<Cn: UnindexedConsumer<Self::Item>>(self, consumer: Cn) -> Cn::Result {
        self.0.par().drive_unindexed(consumer)
    }
}

// `[0, 1]`, the group.

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> RelIndexRead<'a>
    for View<'a, GroupIdx, C<A, B, V, L, M>>
{
    type Key = (A, B);
    type Value = (&'a V, &'a L);
    type IteratorType = Rows<'a, V, L>;
    #[inline]
    fn index_get(&'a self, gk: &(A, B)) -> Option<Self::IteratorType> {
        Some(self.0.key(gk)?.iter())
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

/// Every group key with its rows, for [`RelIndexReadAll`] on `[0, 1]`.
pub struct KeysRows<'a, A, B, V, L>(Keys<'a, A, B, V, L>);

impl<'a, A, B, V: Col, L: LatTop> Iterator for KeysRows<'a, A, B, V, L> {
    type Item = (&'a (A, B), Rows<'a, V, L>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let (gk, k) = self.0.next()?;
        Some((gk, k.iter()))
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> RelIndexReadAll<'a>
    for View<'a, GroupIdx, C<A, B, V, L, M>>
{
    type Key = &'a (A, B);
    type Value = (&'a V, &'a L);
    type ValueIteratorType = Rows<'a, V, L>;
    type AllIteratorType = KeysRows<'a, A, B, V, L>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        KeysRows(Keys::new(&self.0.shards))
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> CRelIndexRead<'a>
    for View<'a, GroupIdx, C<A, B, V, L, M>>
{
    type Key = (A, B);
    type Value = (&'a V, &'a L);
    type IteratorType = KeyPar<'a, V, L>;
    #[inline]
    fn c_index_get(&'a self, gk: &(A, B)) -> Option<Self::IteratorType> {
        Some(KeyPar(self.0.key(gk)?))
    }
}

/// Every group key with its rows, in parallel.
pub struct KeysPar<'a, A, B, V, L>(&'a [Shard<A, B, V, L>]);

impl<'a, A: Col, B: Col, V: Col, L: LatTop> ParallelIterator for KeysPar<'a, A, B, V, L> {
    type Item = (&'a (A, B), KeyPar<'a, V, L>);
    fn drive_unindexed<Cn: UnindexedConsumer<Self::Item>>(self, consumer: Cn) -> Cn::Result {
        keys_par(self.0)
            .map(|(gk, k)| (gk, KeyPar(k)))
            .drive_unindexed(consumer)
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> CRelIndexReadAll<'a>
    for View<'a, GroupIdx, C<A, B, V, L, M>>
{
    type Key = &'a (A, B);
    type Value = (&'a V, &'a L);
    type ValueIteratorType = KeyPar<'a, V, L>;
    type AllIteratorType = KeysPar<'a, A, B, V, L>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        KeysPar(&self.0.shards)
    }
}

// `[]`, every row.

/// Every row, borrowed column by column.
pub struct AllRows<'a, A, B, V, L> {
    keys: Keys<'a, A, B, V, L>,
    cur: Option<(&'a (A, B), Rows<'a, V, L>)>,
}

impl<A, B, V, L> Clone for AllRows<'_, A, B, V, L> {
    fn clone(&self) -> Self {
        Self {
            keys: Keys {
                shards: self.keys.shards.clone(),
                plain: self.keys.plain.clone(),
                sets: self.keys.sets.clone(),
            },
            cur: self.cur.clone(),
        }
    }
}

impl<'a, A, B, V: Col, L: LatTop> Iterator for AllRows<'a, A, B, V, L> {
    type Item = (&'a A, &'a B, &'a V, &'a L);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((gk, it)) = &mut self.cur
                && let Some((v, l)) = it.next()
            {
                return Some((&gk.0, &gk.1, v, l));
            }
            let (gk, k) = self.keys.next()?;
            self.cur = Some((gk, k.iter()));
        }
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> RelIndexRead<'a>
    for View<'a, AllIdx, C<A, B, V, L, M>>
{
    type Key = ();
    type Value = (&'a A, &'a B, &'a V, &'a L);
    type IteratorType = AllRows<'a, A, B, V, L>;
    #[inline]
    fn index_get(&'a self, (): &()) -> Option<Self::IteratorType> {
        (!self.0.is_empty()).then(|| AllRows {
            keys: Keys::new(&self.0.shards),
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

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> RelIndexReadAll<'a>
    for View<'a, AllIdx, C<A, B, V, L, M>>
{
    type Key = ();
    type Value = (&'a A, &'a B, &'a V, &'a L);
    type ValueIteratorType = AllRows<'a, A, B, V, L>;
    type AllIteratorType = std::option::IntoIter<((), AllRows<'a, A, B, V, L>)>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        self.index_get(&()).map(|rows| ((), rows)).into_iter()
    }
}

/// Every row, in parallel over the shards, their groups, and the rows of a large group.
pub struct AllPar<'a, A, B, V, L>(&'a [Shard<A, B, V, L>]);

impl<A, B, V, L> Clone for AllPar<'_, A, B, V, L> {
    fn clone(&self) -> Self {
        Self(self.0)
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop> ParallelIterator for AllPar<'a, A, B, V, L> {
    type Item = (&'a A, &'a B, &'a V, &'a L);
    fn drive_unindexed<Cn: UnindexedConsumer<Self::Item>>(self, consumer: Cn) -> Cn::Result {
        keys_par(self.0)
            .flat_map(|(gk, k)| k.par().map(move |(v, l)| (&gk.0, &gk.1, v, l)))
            .drive_unindexed(consumer)
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> CRelIndexRead<'a>
    for View<'a, AllIdx, C<A, B, V, L, M>>
{
    type Key = ();
    type Value = (&'a A, &'a B, &'a V, &'a L);
    type IteratorType = AllPar<'a, A, B, V, L>;
    #[inline]
    fn c_index_get(&'a self, (): &()) -> Option<Self::IteratorType> {
        (!self.0.is_empty()).then_some(AllPar(&self.0.shards))
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> CRelIndexReadAll<'a>
    for View<'a, AllIdx, C<A, B, V, L, M>>
{
    type Key = ();
    type Value = (&'a A, &'a B, &'a V, &'a L);
    type ValueIteratorType = AllPar<'a, A, B, V, L>;
    type AllIteratorType = ascent::rayon::option::IntoIter<((), AllPar<'a, A, B, V, L>)>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        self.c_index_get(&()).map(|rows| ((), rows)).into_par_iter()
    }
}

// `[0]`, the groups `(a, b)` of one `a`.

/// The rows of the groups `(a, b)` of one `a`, each with its `b` first.
pub struct FirstRows<'a, A, B, V, L, M> {
    c: &'a C<A, B, V, L, M>,
    a: &'a A,
    bs: std::slice::Iter<'a, B>,
    cur: Option<(&'a B, Rows<'a, V, L>)>,
}

impl<A, B, V, L, M> Clone for FirstRows<'_, A, B, V, L, M> {
    fn clone(&self) -> Self {
        Self {
            c: self.c,
            a: self.a,
            bs: self.bs.clone(),
            cur: self.cur.clone(),
        }
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> Iterator for FirstRows<'a, A, B, V, L, M> {
    type Item = (&'a B, &'a V, &'a L);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((b, it)) = &mut self.cur
                && let Some((v, l)) = it.next()
            {
                return Some((*b, v, l));
            }
            let b = self.bs.next()?;
            let k = self
                .c
                .key(&(self.a.clone(), b.clone()))
                .expect("a listed group is held");
            self.cur = Some((b, k.iter()));
        }
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> View<'a, FirstIdx, C<A, B, V, L, M>> {
    #[inline]
    fn rows(&self, a: &'a A, bs: &'a [B]) -> FirstRows<'a, A, B, V, L, M> {
        FirstRows {
            c: self.0,
            a,
            bs: bs.iter(),
            cur: None,
        }
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> RelIndexRead<'a>
    for View<'a, FirstIdx, C<A, B, V, L, M>>
{
    type Key = (A,);
    type Value = (&'a B, &'a V, &'a L);
    type IteratorType = FirstRows<'a, A, B, V, L, M>;
    #[inline]
    fn index_get(&'a self, (a,): &(A,)) -> Option<Self::IteratorType> {
        let (a, bs) = self.0.firsts.get_key_value(a)?;
        Some(self.rows(a, bs))
    }
    #[inline]
    fn len_estimate(&'a self) -> usize {
        self.0.firsts.len()
    }
    #[inline]
    fn is_empty(&'a self) -> bool {
        self.0.firsts.is_empty()
    }
}

/// Every first column with the rows of its groups.
pub struct FirstsAll<'a, A, B, V, L, M> {
    view: View<'a, FirstIdx, C<A, B, V, L, M>>,
    it: hash_map::Iter<'a, A, Vec<B>>,
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> Iterator for FirstsAll<'a, A, B, V, L, M> {
    type Item = ((&'a A,), FirstRows<'a, A, B, V, L, M>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let (a, bs) = self.it.next()?;
        Some(((a,), self.view.rows(a, bs)))
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> RelIndexReadAll<'a>
    for View<'a, FirstIdx, C<A, B, V, L, M>>
{
    type Key = (&'a A,);
    type Value = (&'a B, &'a V, &'a L);
    type ValueIteratorType = FirstRows<'a, A, B, V, L, M>;
    type AllIteratorType = FirstsAll<'a, A, B, V, L, M>;
    #[inline]
    fn iter_all(&'a self) -> Self::AllIteratorType {
        FirstsAll {
            view: View(self.0, PhantomData),
            it: self.0.firsts.iter(),
        }
    }
}

/// The rows of the groups `(a, b)` of one `a`, each with its `b` first, in parallel over the
/// groups and over the rows of a large one.
pub struct FirstPar<'a, A, B, V, L, M> {
    c: &'a C<A, B, V, L, M>,
    a: &'a A,
    bs: &'a [B],
}

impl<A, B, V, L, M> Clone for FirstPar<'_, A, B, V, L, M> {
    fn clone(&self) -> Self {
        Self {
            c: self.c,
            a: self.a,
            bs: self.bs,
        }
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> ParallelIterator
    for FirstPar<'a, A, B, V, L, M>
{
    type Item = (&'a B, &'a V, &'a L);
    fn drive_unindexed<Cn: UnindexedConsumer<Self::Item>>(self, consumer: Cn) -> Cn::Result {
        let (c, a) = (self.c, self.a);
        self.bs
            .par_iter()
            .flat_map(|b| {
                let k = c
                    .key(&(a.clone(), b.clone()))
                    .expect("a listed group is held");
                k.par().map(move |(v, l)| (b, v, l))
            })
            .drive_unindexed(consumer)
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> CRelIndexRead<'a>
    for View<'a, FirstIdx, C<A, B, V, L, M>>
{
    type Key = (A,);
    type Value = (&'a B, &'a V, &'a L);
    type IteratorType = FirstPar<'a, A, B, V, L, M>;
    #[inline]
    fn c_index_get(&'a self, (a,): &(A,)) -> Option<Self::IteratorType> {
        let (a, bs) = self.0.firsts.get_key_value(a)?;
        Some(FirstPar { c: self.0, a, bs })
    }
}

/// Every first column with the rows of its groups, in parallel over the first columns.
pub struct FirstsPar<'a, A, B, V, L, M>(&'a C<A, B, V, L, M>);

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> ParallelIterator
    for FirstsPar<'a, A, B, V, L, M>
{
    type Item = ((&'a A,), FirstPar<'a, A, B, V, L, M>);
    fn drive_unindexed<Cn: UnindexedConsumer<Self::Item>>(self, consumer: Cn) -> Cn::Result {
        let c = self.0;
        c.firsts
            .par_iter()
            .map(|(a, bs)| ((a,), FirstPar { c, a, bs }))
            .drive_unindexed(consumer)
    }
}

impl<'a, A: Col, B: Col, V: Col, L: LatTop, M: Mode> CRelIndexReadAll<'a>
    for View<'a, FirstIdx, C<A, B, V, L, M>>
{
    type Key = (&'a A,);
    type Value = (&'a B, &'a V, &'a L);
    type ValueIteratorType = FirstPar<'a, A, B, V, L, M>;
    type AllIteratorType = FirstsPar<'a, A, B, V, L, M>;
    #[inline]
    fn c_iter_all(&'a self) -> Self::AllIteratorType {
        FirstsPar(self.0)
    }
}

// ---------------------------------------------------------------------------------------------
// The provider's macros, as `#[ds(crate::ptset)]` calls them. Only `points`' list of indices is
// offered; any other is a compile error. The rows go back to the field through
// [`crate::lat::collect_rows!`], since [`Common::take_rows`] is what it calls.
// ---------------------------------------------------------------------------------------------

macro_rules! ptset_rel_codegen {
    ($($tt:tt)*) => {};
}
pub(crate) use ptset_rel_codegen as rel_codegen;

macro_rules! ptset_rel {
    ($name:ident, $field_types:ty, $indices:tt, ser, ()) => {
        $crate::lat::LatRel<$field_types>
    };
    ($name:ident, $field_types:ty, $indices:tt, par, ()) => {
        $crate::lat::CLatRel<$field_types>
    };
}
pub(crate) use ptset_rel as rel;

macro_rules! ptset_rel_ind_common {
    ($name:ident, $ft:ty, [[], [0], [0, 1], [0, 1, 2, 3]], $par:ident, ()) => {
        <$ft as $crate::ptset::Row>::Common<$crate::lat::mode!($par)>
    };
}
pub(crate) use ptset_rel_ind_common as rel_ind_common;

macro_rules! ptset_rel_full_ind {
    ($name:ident, $field_types:ty, $indices:tt, $par:ident, (), $key:ty, $val:ty) => {
        $crate::ptset::FullIdx
    };
}
pub(crate) use ptset_rel_full_ind as rel_full_ind;

macro_rules! ptset_rel_ind {
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), [], $key:ty, $val:ty) => {
        $crate::ptset::AllIdx
    };
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), [0], $key:ty, $val:ty) => {
        $crate::ptset::FirstIdx
    };
    ($name:ident, $ft:ty, $indices:tt, $par:ident, (), [0, 1], $key:ty, $val:ty) => {
        $crate::ptset::GroupIdx
    };
}
pub(crate) use ptset_rel_ind as rel_ind;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_are_shared_and_compacted() {
        let mut a: Arena<u64> = Arena::default();
        let mut memo = Memo::default();
        let mut u = Vec::new();
        let ids: Vec<u32> = (0..5u64).map(|v| a.intern_val(&v)).collect();
        assert_eq!(a.intern_val(&3), ids[3]);
        let s = a.add(&mut memo, SetRef::Empty, &ids[..3], &mut u);
        assert_eq!(a.intern_set(&ids[..3]), s);
        let t = a.add(&mut memo, s, &ids[3..], &mut u);
        assert_eq!(a.ids(&t), &ids[..]);
        assert_eq!(a.add(&mut memo, s, &ids[3..], &mut u), t);
        assert_eq!(a.add(&mut memo, SetRef::One(ids[1]), &[ids[0]], &mut u), {
            let mut v = vec![ids[0], ids[1]];
            v.sort();
            a.intern_set(&v)
        });
        let mut live = [t];
        a.compact(live.iter_mut());
        assert_eq!(a.sets.len(), 1);
        assert_eq!(a.ids(&live[0]), &ids[..]);
        assert_eq!(a.intern_set(&ids[..]), live[0]);
    }
}
