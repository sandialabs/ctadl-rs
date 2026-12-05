//! A BYODS store for a relation of five columns and a [`Cond`], kept as a lattice on the
//! condition: `locals`, `assign_like`, `edge_split` and `ext_dst`.
//!
//! Ascent refuses a custom store on a `lattice`, so these are declared as plain `relation`s and
//! the store keeps the lattice semantics itself. A row is a fact `k` (the five columns) and its
//! condition `c`, and there is at most one row per fact, holding the join of every condition it
//! was derived under:
//!
//! - **Existence is coverage.** Ascent adds a row only if neither `total` nor `delta`
//!   `contains_key` it. Here that means the condition already held for `k` covers `c` (joining
//!   `c` would change nothing), so a row derived under a condition it already holds under is
//!   dropped exactly as a duplicate is.
//! - **Insertion is a join.** `insert_if_not_present` on `new` joins `c` into what `new` holds for
//!   `k`, and reports whether that grew.
//! - **The merge joins across versions.** [`CondTrie`]'s `merge_delta_to_total_new_to_delta` joins
//!   `delta` into `total`, then joins each conditional row of `new` with what `total` now holds for
//!   its fact, dropping the rows `total` already covers. So `delta` carries each changed fact's
//!   joined condition, not just the part that is new, which matters where a join widens (to ⊤
//!   under `Collapse`, or to `Always` under `Spill`).
//!
//! One difference from an Ascent lattice: Ascent joins into the row of `total` in place, while
//! here `total` keeps a fact's old condition until the merge. Within one iteration a rule can
//! therefore also derive from the old condition. Whatever it derives is covered by what the new
//! condition derives, so the fixpoint is the same.
//!
//! ## Layout
//!
//! Nearly every row is `Always`. Those live in a [`LocalsIndCommon`] of the five columns, the
//! trie of [`super::locals_trie`], and the condition is not stored. The conditional rows live beside it in a map keyed the same way, `(K1, K2)` then `P`,
//! with the condition per leaf. A fact is in at most one of the two after a merge; between merges
//! `new` can hold a fact in both, and the merge resolves it.
//!
//! The store is generic over the five columns in its own order, `(K1, K2, P, A, B)`: the group
//! key, the probed path, and the rest. `locals` and `edge_split` use that order ([`locals`]);
//! `assign_like` and `ext_dst` are keyed on the edge's source, columns 0 and 3 ([`assign`]).
//!
//! The only real merge is on the ind_common, as in [`super::locals_trie`]: every index write
//! target's merge is a no-op.

use std::hash::Hash;
use std::marker::PhantomData;

use ascent::Lattice;
use ascent::internal::{
    RelFullIndexRead, RelFullIndexWrite, RelIndexMerge, RelIndexRead, RelIndexReadAll,
    RelIndexWrite, ToRelIndex,
};
use streaming_iterator::StreamingIterator;

use super::Rows;
use super::decision::Cond;
use super::locals_trie::{LocalsIndCommon, NoopWrite, hb_bytes};

pub(crate) type Map<K, V> = hashbrown::HashMap<K, V, rustc_hash::FxBuildHasher>;

pub(crate) const ALWAYS: &Cond = &Cond::Always;

/// Whether a fact held under `held` already holds under `c`: joining `c` changes nothing.
#[inline]
pub fn covers(held: Cond, c: Cond) -> bool {
    match (held, c) {
        (Cond::Always, _) => true,
        (_, Cond::Always) => false,
        (mut held, c) => !held.join_mut(c),
    }
}

/// The `Always` half of a [`CondTrie`]: a set of facts in the store's column order
/// `(K1, K2, P, A, B)`, read by group `(K1, K2)` and by path `(K1, K2, P)`. The in-memory trie
/// [`LocalsIndCommon`], or under `Storage::Lsm` an LSM store ([`super::lsm_cond`]).
pub trait AlwaysSet<K1: Col, K2: Col, P: Col, A: Col, B: Col>: Default {
    /// Whether [`Self::groups`] yields each group once and [`Self::by_path`] each path once.
    const UNIQUE_KEYS: bool;
    type Rows<'a>: Iterator<Item = (&'a K1, &'a K2, &'a P, &'a A, &'a B)> + Clone
    where
        Self: 'a,
        K1: 'a,
        K2: 'a,
        P: 'a,
        A: 'a,
        B: 'a;
    type Group<'a>: Iterator<Item = (&'a P, &'a A, &'a B)> + Clone
    where
        Self: 'a,
        P: 'a,
        A: 'a,
        B: 'a;
    type Get<'a>: Iterator<Item = (&'a A, &'a B)> + Clone
    where
        Self: 'a,
        A: 'a,
        B: 'a;
    type Groups<'a>: Iterator<Item = ((&'a K1, &'a K2), Self::Group<'a>)>
    where
        Self: 'a,
        K1: 'a,
        K2: 'a,
        P: 'a,
        A: 'a,
        B: 'a;
    type ByPath<'a>: Iterator<Item = ((&'a K1, &'a K2, &'a P), Self::Get<'a>)>
    where
        Self: 'a,
        K1: 'a,
        K2: 'a,
        P: 'a,
        A: 'a,
        B: 'a;

    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn contains(&self, k1: &K1, k2: &K2, p: &P, a: &A, b: &B) -> bool;
    /// Adds a fact. Returns whether it was new.
    fn insert(&mut self, row: &(K1, K2, P, A, B)) -> bool;
    /// Moves `from`'s facts into `self`, which holds none of them.
    fn absorb(&mut self, from: &mut Self);
    fn rows(&self) -> Self::Rows<'_>;
    /// Group `key`'s facts, as `(P, A, B)`; `None` if it has none.
    fn group(&self, key: &(K1, K2)) -> Option<Self::Group<'_>>;
    /// The facts at `key`, as `(A, B)`; `None` if it has none.
    fn get(&self, key: &(K1, K2, P)) -> Option<Self::Get<'_>>;
    fn groups(&self) -> Self::Groups<'_>;
    fn by_path(&self) -> Self::ByPath<'_>;
    fn has_group(&self, key: &(K1, K2)) -> bool;
    fn has_path(&self, key: &(K1, K2, P)) -> bool;
    /// The number of distinct groups.
    fn num_groups(&self) -> usize;
    /// Hands `f` each group's first column and its number of facts. A group can come more than
    /// once (see [`Self::UNIQUE_KEYS`]); its counts then add up to its facts.
    fn group_lens(&self, mut f: impl FnMut(&K1, usize)) {
        for ((k1, _), group) in self.groups() {
            f(k1, group.count());
        }
    }
    /// The heap of the rows, if they are in memory.
    fn heap(&self) -> Option<super::locals_trie::HeapReport> {
        None
    }
    /// Hands every fact to `f` a group at a time, freeing the store as it goes.
    fn drain_groups(self, f: impl FnMut(&K1, &K2, &mut dyn Iterator<Item = (P, A, B)>));
    /// Called at the end of each merge on the stores that become `total` and `delta`.
    fn after_merge(_total: &mut Self, _delta: &mut Self) {}
}

/// Build a store from its seed rows, without the caller naming the store's type.
pub trait FromRows<R> {
    /// Build a store from the seed rows, consuming them.
    ///
    /// Rows are moved into the store, not cloned, and the input `Vec` is freed as we go.
    fn from_rows(rows: Vec<R>) -> Self;
}

/// The conditional leaves of one group, by path.
pub(crate) type CondLeaves<P, A, B> = Map<P, Map<(A, B), Cond>>;

/// The shared store. See the module docs. `S` holds the `Always` rows.
pub struct CondTrie<K1, K2, P, A, B, S = LocalsIndCommon<K1, K2, P, A, B>>
where
    K1: Col,
    K2: Col,
    P: Col,
    A: Col,
    B: Col,
{
    always: S,
    cond: Map<(K1, K2), CondLeaves<P, A, B>>,
    cond_len: usize,
}

impl<K1, K2, P, A, B, S: Default> Default for CondTrie<K1, K2, P, A, B, S>
where
    K1: Col,
    K2: Col,
    P: Col,
    A: Col,
    B: Col,
{
    fn default() -> Self {
        Self {
            always: S::default(),
            cond: Map::default(),
            cond_len: 0,
        }
    }
}

impl<K1, K2, P, A, B, S> CondTrie<K1, K2, P, A, B, S>
where
    K1: Col,
    K2: Col,
    P: Col,
    A: Col,
    B: Col,
    S: AlwaysSet<K1, K2, P, A, B>,
{
    /// Number of facts. Exact after a merge; `new` can count a fact twice before one.
    #[inline]
    pub fn len(&self) -> usize {
        self.always.len() + self.cond_len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The `Always` rows, without their condition.
    #[inline]
    pub fn always(&self) -> &S {
        &self.always
    }

    /// The distinct `(K1, K2)` of the `Always` rows.
    pub fn always_groups(&self) -> usize {
        self.always.num_groups()
    }

    /// The heap of the `Always` rows, if they are in memory.
    pub fn always_heap(&self) -> Option<crate::index_engine::locals_trie::HeapReport> {
        self.always.heap()
    }

    /// Number of conditional rows.
    #[inline]
    pub fn conditional_len(&self) -> usize {
        self.cond_len
    }

    /// Hands `f` a first column and a number of its facts, `Always` and conditional, until every
    /// fact is counted once. A first column can come many times; its counts add up.
    pub fn rows_by_k1(&self, mut f: impl FnMut(&K1, usize)) {
        self.always.group_lens(&mut f);
        for ((k1, _), leaves) in &self.cond {
            f(k1, leaves.values().map(Map::len).sum());
        }
    }

    /// Whether the fact already holds here under `c`: Ascent's existence check.
    #[inline]
    fn covers_row(&self, k1: &K1, k2: &K2, p: &P, a: &A, b: &B, c: Cond) -> bool {
        if c.is_always() {
            // Only `Always` covers `Always`, and a fact held under `Always` is in the trie, so
            // a derived `Always` row needs no lookup in the conditional map.
            return self.always.contains(k1, k2, p, a, b);
        }
        self.cond_at(k1, k2, p, a, b)
            .is_some_and(|held| covers(held, c))
    }

    /// The condition a fact holds under here, if any.
    fn cond_at(&self, k1: &K1, k2: &K2, p: &P, a: &A, b: &B) -> Option<Cond> {
        if self.always.contains(k1, k2, p, a, b) {
            return Some(Cond::Always);
        }
        if self.cond.is_empty() {
            return None;
        }
        self.cond
            .get(&(k1.clone(), k2.clone()))?
            .get(p)?
            .get(&(a.clone(), b.clone()))
            .copied()
    }

    /// Joins `c` into the condition of the fact. Returns true if this store's condition for it
    /// grew.
    pub(crate) fn insert(&mut self, k1: &K1, k2: &K2, p: &P, a: &A, b: &B, c: Cond) -> bool {
        if c.is_always() {
            // A conditional row for the fact, if any, is dropped at the next merge.
            return self
                .always
                .insert(&(k1.clone(), k2.clone(), p.clone(), a.clone(), b.clone()));
        }
        if self.always.contains(k1, k2, p, a, b) {
            return false;
        }
        let leaves = self
            .cond
            .entry((k1.clone(), k2.clone()))
            .or_default()
            .entry(p.clone())
            .or_default();
        let joined = match leaves.entry((a.clone(), b.clone())) {
            hashbrown::hash_map::Entry::Occupied(mut e) => {
                if !e.get_mut().join_mut(c) {
                    return false;
                }
                *e.get()
            }
            hashbrown::hash_map::Entry::Vacant(e) => {
                e.insert(c);
                self.cond_len += 1;
                return true;
            }
        };
        if joined.is_always() {
            // A join that spills to `Always` moves the fact into the trie.
            self.remove_cond(k1, k2, p, a, b);
            self.always
                .insert(&(k1.clone(), k2.clone(), p.clone(), a.clone(), b.clone()));
        }
        true
    }

    fn remove_cond(&mut self, k1: &K1, k2: &K2, p: &P, a: &A, b: &B) {
        let g = (k1.clone(), k2.clone());
        let Some(leaves) = self.cond.get_mut(&g) else {
            return;
        };
        let Some(abs) = leaves.get_mut(p) else {
            return;
        };
        if abs.remove(&(a.clone(), b.clone())).is_some() {
            self.cond_len -= 1;
        }
        if abs.is_empty() {
            leaves.remove(p);
            if leaves.is_empty() {
                self.cond.remove(&g);
            }
        }
    }

    /// Joins `from` into `self`, emptying `from`. The delta->total move.
    fn absorb(&mut self, from: &mut Self) {
        // The conditional rows that `from` makes unconditional.
        if !self.cond.is_empty() && !from.always.is_empty() {
            let mut removed = 0;
            let fwd = &from.always;
            self.cond.retain(|g, leaves| {
                if fwd.has_group(g) {
                    let (k1, k2) = g;
                    leaves.retain(|p, abs| {
                        abs.retain(|(a, b), _| {
                            let gone = fwd.contains(k1, k2, p, a, b);
                            removed += usize::from(gone);
                            !gone
                        });
                        !abs.is_empty()
                    });
                }
                !leaves.is_empty()
            });
            self.cond_len -= removed;
        }
        self.always.absorb(&mut from.always);
        for ((k1, k2), leaves) in from.cond.drain() {
            for (p, abs) in leaves {
                for ((a, b), c) in abs {
                    self.insert(&k1, &k2, &p, &a, &b, c);
                }
            }
        }
        from.cond_len = 0;
    }

    /// Makes `self`, the rows found this iteration, the next `delta` against `total`, which has
    /// already absorbed the old `delta`: a conditional row `total` covers is dropped, and the
    /// rest carry their join with what `total` holds.
    fn refine(&mut self, total: &Self) {
        if self.cond.is_empty() {
            return;
        }
        let mut removed = 0;
        let mut spilled = Vec::new();
        let always = &self.always;
        self.cond.retain(|(k1, k2), leaves| {
            leaves.retain(|p, abs| {
                abs.retain(|(a, b), c| {
                    let held = if always.contains(k1, k2, p, a, b) {
                        Some(Cond::Always)
                    } else {
                        total.cond_at(k1, k2, p, a, b)
                    };
                    match held {
                        Some(held) if covers(held, *c) => {
                            removed += 1;
                            false
                        }
                        Some(held) => {
                            c.join_mut(held);
                            if c.is_always() {
                                spilled.push((
                                    k1.clone(),
                                    k2.clone(),
                                    p.clone(),
                                    a.clone(),
                                    b.clone(),
                                ));
                                removed += 1;
                                false
                            } else {
                                true
                            }
                        }
                        None => true,
                    }
                });
                !abs.is_empty()
            });
            !leaves.is_empty()
        });
        self.cond_len -= removed;
        for row in spilled {
            self.always.insert(&row);
        }
    }

    /// Every row, in the store's column order.
    pub fn rows(&self) -> StoreRows<'_, K1, K2, P, A, B, S> {
        StoreRows {
            always: self.always.rows(),
            cond: self.cond.iter(),
            cur_cond: None,
        }
    }

    /// Heap bytes of the conditional rows, load-factor slack included. The `Always` rows'
    /// are [`LocalsIndCommon::heap_report`]'s.
    pub fn cond_heap_bytes(&self) -> usize {
        let leaves_sz = std::mem::size_of::<((K1, K2), CondLeaves<P, A, B>)>();
        let abs_sz = std::mem::size_of::<(P, Map<(A, B), Cond>)>();
        let leaf_sz = std::mem::size_of::<((A, B), Cond)>();
        let mut bytes = hb_bytes(self.cond.capacity(), leaves_sz);
        for leaves in self.cond.values() {
            bytes += hb_bytes(leaves.capacity(), abs_sz);
            for abs in leaves.values() {
                bytes += hb_bytes(abs.capacity(), leaf_sz);
            }
        }
        bytes
    }

    /// The conditional leaves of group `key`, if any.
    #[inline]
    fn cond_group(&self, key: &(K1, K2)) -> Option<&CondLeaves<P, A, B>> {
        if self.cond.is_empty() {
            None
        } else {
            self.cond.get(key)
        }
    }

    /// The rows of group `(k1, k2)`, as `(&P, &A, &B, &Cond)`; `None` if it has none.
    #[inline]
    fn group(&self, key: &(K1, K2)) -> Option<CondGroup<'_, P, A, B, S::Group<'_>>> {
        let always = self.always.group(key);
        let cond = self.cond_group(key);
        if always.is_none() && cond.is_none() {
            return None;
        }
        Some(CondGroup {
            always,
            cond: cond.map(LeavesIter::new),
        })
    }

    /// Every group key with its rows: the groups with an `Always` row, then those with only
    /// conditional ones. If `S` can yield a group several times, its conditional rows come
    /// apart from its `Always` ones instead, as a group of their own.
    fn groups(&self) -> Groups<'_, K1, K2, P, A, B, S> {
        Groups {
            s: self,
            always: self.always.groups(),
            cond: self.cond.iter(),
        }
    }

    /// The rows at `(k1, k2, p)`; `None` if it has none, which cuts the caller's join.
    #[inline]
    fn get(&self, key: &(K1, K2, P)) -> Option<CondGet<'_, P, A, B, S::Get<'_>>> {
        let always = self.always.get(key);
        let cond = self
            .cond_group(&(key.0.clone(), key.1.clone()))
            .and_then(|leaves| leaves.get(&key.2));
        if always.is_none() && cond.is_none() {
            return None;
        }
        Some(CondGet::new(always, cond.map(|abs| abs.iter())))
    }

    /// Every `(k1, k2, p)` with its rows, for a planner that drives a join off a probe index.
    /// Walks the store in place: the paths with an `Always` row, then those with only
    /// conditional ones; or, as in [`Self::groups`], the conditional rows apart.
    fn by_path(&self) -> ByPath<'_, K1, K2, P, A, B, S> {
        ByPath {
            s: self,
            always: self.always.by_path(),
            leaves: None,
            cond: self.cond.iter(),
            cur_cond: None,
        }
    }
}

impl<K1, K2, P, A, B, S> RelIndexMerge for CondTrie<K1, K2, P, A, B, S>
where
    K1: Col,
    K2: Col,
    P: Col,
    A: Col,
    B: Col,
    S: AlwaysSet<K1, K2, P, A, B>,
{
    fn move_index_contents(from: &mut Self, to: &mut Self) {
        to.absorb(from);
    }

    fn merge_delta_to_total_new_to_delta(new: &mut Self, delta: &mut Self, total: &mut Self) {
        total.absorb(delta);
        new.refine(total);
        std::mem::swap(new, delta);
        S::after_merge(&mut total.always, &mut delta.always);
    }
}

/// The rows at one `(k1, k2, p)`: the `Always` ones, `G`, then the conditional ones.
pub struct CondGet<'a, P, A, B, G> {
    pub(crate) always: Option<G>,
    pub(crate) cond: Option<hashbrown::hash_map::Iter<'a, (A, B), Cond>>,
    _marker: PhantomData<&'a P>,
}

impl<'a, P, A, B, G> CondGet<'a, P, A, B, G> {
    pub(crate) fn new(
        always: Option<G>,
        cond: Option<hashbrown::hash_map::Iter<'a, (A, B), Cond>>,
    ) -> Self {
        Self {
            always,
            cond,
            _marker: PhantomData,
        }
    }
}

impl<P, A, B, G: Clone> Clone for CondGet<'_, P, A, B, G> {
    fn clone(&self) -> Self {
        Self::new(self.always.clone(), self.cond.clone())
    }
}

impl<'a, P, A, B, G> Iterator for CondGet<'a, P, A, B, G>
where
    G: Iterator<Item = (&'a A, &'a B)>,
    A: 'a,
    B: 'a,
{
    type Item = (&'a A, &'a B, &'a Cond);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(it) = &mut self.always {
            if let Some((a, b)) = it.next() {
                return Some((a, b, ALWAYS));
            }
            self.always = None;
        }
        self.cond.as_mut()?.next().map(|((a, b), c)| (a, b, c))
    }
}

type HashIter<'a, K, V> = hashbrown::hash_map::Iter<'a, K, V>;

/// The conditional rows of one group, as `(&P, &A, &B, &Cond)`.
pub struct LeavesIter<'a, P, A, B> {
    outer: HashIter<'a, P, Map<(A, B), Cond>>,
    cur: Option<(&'a P, HashIter<'a, (A, B), Cond>)>,
}

impl<'a, P, A, B> LeavesIter<'a, P, A, B> {
    #[inline]
    fn new(leaves: &'a CondLeaves<P, A, B>) -> Self {
        Self {
            outer: leaves.iter(),
            cur: None,
        }
    }
}

impl<P, A, B> Clone for LeavesIter<'_, P, A, B> {
    fn clone(&self) -> Self {
        Self {
            outer: self.outer.clone(),
            cur: self.cur.clone(),
        }
    }
}

impl<'a, P, A, B> Iterator for LeavesIter<'a, P, A, B> {
    type Item = (&'a P, &'a A, &'a B, &'a Cond);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((p, it)) = &mut self.cur {
                if let Some(((a, b), c)) = it.next() {
                    return Some((*p, a, b, c));
                }
                self.cur = None;
            }
            let (p, abs) = self.outer.next()?;
            self.cur = Some((p, abs.iter()));
        }
    }
}

/// The rows of one group `(k1, k2)`: the `Always` ones, `G`, then the conditional ones.
pub struct CondGroup<'a, P, A, B, G> {
    always: Option<G>,
    cond: Option<LeavesIter<'a, P, A, B>>,
}

impl<P, A, B, G: Clone> Clone for CondGroup<'_, P, A, B, G> {
    fn clone(&self) -> Self {
        Self {
            always: self.always.clone(),
            cond: self.cond.clone(),
        }
    }
}

impl<'a, P, A, B, G> Iterator for CondGroup<'a, P, A, B, G>
where
    G: Iterator<Item = (&'a P, &'a A, &'a B)>,
    P: 'a,
    A: 'a,
    B: 'a,
{
    type Item = (&'a P, &'a A, &'a B, &'a Cond);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(it) = &mut self.always {
            if let Some((p, a, b)) = it.next() {
                return Some((p, a, b, ALWAYS));
            }
            self.always = None;
        }
        self.cond.as_mut()?.next()
    }
}

/// Every row of a store, in its column order: the `Always` ones, then the conditional ones.
pub struct StoreRows<'a, K1, K2, P, A, B, S>
where
    K1: Col,
    K2: Col,
    P: Col,
    A: Col,
    B: Col,
    S: AlwaysSet<K1, K2, P, A, B> + 'a,
{
    always: S::Rows<'a>,
    cond: HashIter<'a, (K1, K2), CondLeaves<P, A, B>>,
    cur_cond: Option<(&'a K1, &'a K2, LeavesIter<'a, P, A, B>)>,
}

impl<'a, K1, K2, P, A, B, S> Clone for StoreRows<'a, K1, K2, P, A, B, S>
where
    K1: Col,
    K2: Col,
    P: Col,
    A: Col,
    B: Col,
    S: AlwaysSet<K1, K2, P, A, B> + 'a,
{
    fn clone(&self) -> Self {
        Self {
            always: self.always.clone(),
            cond: self.cond.clone(),
            cur_cond: self.cur_cond.clone(),
        }
    }
}

impl<'a, K1, K2, P, A, B, S> Iterator for StoreRows<'a, K1, K2, P, A, B, S>
where
    K1: Col,
    K2: Col,
    P: Col,
    A: Col,
    B: Col,
    S: AlwaysSet<K1, K2, P, A, B> + 'a,
{
    type Item = (&'a K1, &'a K2, &'a P, &'a A, &'a B, &'a Cond);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if let Some((k1, k2, p, a, b)) = self.always.next() {
            return Some((k1, k2, p, a, b, ALWAYS));
        }
        loop {
            if let Some((k1, k2, it)) = &mut self.cur_cond {
                if let Some((p, a, b, c)) = it.next() {
                    return Some((*k1, *k2, p, a, b, c));
                }
                self.cur_cond = None;
            }
            let ((k1, k2), leaves) = self.cond.next()?;
            self.cur_cond = Some((k1, k2, LeavesIter::new(leaves)));
        }
    }
}

/// Every group key of a store with its rows. See [`CondTrie::groups`].
pub struct Groups<'a, K1, K2, P, A, B, S>
where
    K1: Col,
    K2: Col,
    P: Col,
    A: Col,
    B: Col,
    S: AlwaysSet<K1, K2, P, A, B>,
{
    s: &'a CondTrie<K1, K2, P, A, B, S>,
    always: S::Groups<'a>,
    cond: HashIter<'a, (K1, K2), CondLeaves<P, A, B>>,
}

impl<'a, K1, K2, P, A, B, S> Iterator for Groups<'a, K1, K2, P, A, B, S>
where
    K1: Col,
    K2: Col,
    P: Col,
    A: Col,
    B: Col,
    S: AlwaysSet<K1, K2, P, A, B> + 'a,
{
    type Item = ((&'a K1, &'a K2), CondGroup<'a, P, A, B, S::Group<'a>>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let s = self.s;
        if let Some(((k1, k2), group)) = self.always.next() {
            let cond = if S::UNIQUE_KEYS {
                s.cond_group(&(k1.clone(), k2.clone()))
            } else {
                None
            };
            let rows = CondGroup {
                always: Some(group),
                cond: cond.map(LeavesIter::new),
            };
            return Some(((k1, k2), rows));
        }
        loop {
            let (k, leaves) = self.cond.next()?;
            // A group with an `Always` row was yielded above, with these rows too.
            if S::UNIQUE_KEYS && s.always.has_group(k) {
                continue;
            }
            let rows = CondGroup {
                always: None,
                cond: Some(LeavesIter::new(leaves)),
            };
            return Some(((&k.0, &k.1), rows));
        }
    }
}

/// Every `(k1, k2, p)` of a store with its rows. See [`CondTrie::by_path`].
#[allow(clippy::type_complexity)]
pub struct ByPath<'a, K1, K2, P, A, B, S>
where
    K1: Col,
    K2: Col,
    P: Col,
    A: Col,
    B: Col,
    S: AlwaysSet<K1, K2, P, A, B>,
{
    s: &'a CondTrie<K1, K2, P, A, B, S>,
    always: S::ByPath<'a>,
    /// The group of the last `Always` path and its conditional leaves, looked up once a group.
    leaves: Option<(&'a K1, &'a K2, Option<&'a CondLeaves<P, A, B>>)>,
    cond: HashIter<'a, (K1, K2), CondLeaves<P, A, B>>,
    cur_cond: Option<(&'a (K1, K2), HashIter<'a, P, Map<(A, B), Cond>>)>,
}

impl<'a, K1, K2, P, A, B, S> Iterator for ByPath<'a, K1, K2, P, A, B, S>
where
    K1: Col,
    K2: Col,
    P: Col,
    A: Col,
    B: Col,
    S: AlwaysSet<K1, K2, P, A, B> + 'a,
{
    type Item = ((&'a K1, &'a K2, &'a P), CondGet<'a, P, A, B, S::Get<'a>>);
    fn next(&mut self) -> Option<Self::Item> {
        let s = self.s;
        if let Some(((k1, k2, p), always)) = self.always.next() {
            let mut cond = None;
            if S::UNIQUE_KEYS && !s.cond.is_empty() {
                let leaves = match self.leaves {
                    Some((l1, l2, leaves)) if l1 == k1 && l2 == k2 => leaves,
                    _ => {
                        let leaves = s.cond.get(&(k1.clone(), k2.clone()));
                        self.leaves = Some((k1, k2, leaves));
                        leaves
                    }
                };
                cond = leaves.and_then(|l| l.get(p)).map(|abs| abs.iter());
            }
            return Some(((k1, k2, p), CondGet::new(Some(always), cond)));
        }
        loop {
            if let Some((k, it)) = &mut self.cur_cond {
                for (p, abs) in it.by_ref() {
                    // A path with an `Always` row was yielded above, with these rows too.
                    if S::UNIQUE_KEYS && s.always.has_path(&(k.0.clone(), k.1.clone(), p.clone())) {
                        continue;
                    }
                    return Some(((&k.0, &k.1, p), CondGet::new(None, Some(abs.iter()))));
                }
                self.cur_cond = None;
            }
            let (k, leaves) = self.cond.next()?;
            self.cur_cond = Some((k, leaves.iter()));
        }
    }
}

/// The bound every column of the store meets.
pub trait Col: Clone + Eq + Hash + 'static {}
impl<T: Clone + Eq + Hash + 'static> Col for T {}

/// The write target of the full index: the one place rows enter the store.
pub struct FullWrite<'a, S, Ix>(&'a mut S, PhantomData<Ix>);

impl<S, Ix> RelIndexMerge for FullWrite<'_, S, Ix> {
    #[inline(always)]
    fn move_index_contents(_from: &mut Self, _to: &mut Self) {}
    #[inline(always)]
    fn merge_delta_to_total_new_to_delta(_new: &mut Self, _delta: &mut Self, _total: &mut Self) {}
}

/// A read view over the store. Each column order's index markers hand one out; the index it
/// serves is the marker's.
pub struct View<'a, S, Ix>(&'a S, PhantomData<Ix>);

/// Defines a zero-sized `ToRelIndex` marker `$to` for the store type `$store`, whose view is
/// `View<_, $to>`; the full index's marker writes through [`FullWrite`]. `S`, the store's
/// `Always` half, defaults to `$always`, and is bound by `$bound`.
macro_rules! marker {
    ($to:ident, $always:ty, $bound:path, $store:ty, $wrty:ty, $rel:ident => $wrbody:expr) => {
        pub struct $to<T0, T1, T2, T3, T4, S = $always>(PhantomData<(T0, T1, T2, T3, T4, S)>);
        impl<T0, T1, T2, T3, T4, S> Default for $to<T0, T1, T2, T3, T4, S> {
            fn default() -> Self {
                Self(PhantomData)
            }
        }
        impl<T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: $bound> ToRelIndex<$store>
            for $to<T0, T1, T2, T3, T4, S>
        {
            type RelIndex<'a>
                = View<'a, $store, $to<T0, T1, T2, T3, T4, S>>
            where
                Self: 'a,
                $store: 'a;
            #[inline]
            fn to_rel_index<'a>(&'a self, rel: &'a $store) -> Self::RelIndex<'a> {
                View(rel, PhantomData)
            }
            type RelIndexWrite<'a>
                = $wrty
            where
                Self: 'a,
                $store: 'a;
            #[inline]
            fn to_rel_index_write<'a>(
                &'a mut self,
                $rel: &'a mut $store,
            ) -> Self::RelIndexWrite<'a> {
                $wrbody
            }
        }
    };
}

/// `locals(F, V, P, M, Fp, Cond)` and `edge_split`: the store's own column order, grouped on
/// columns 0 and 1 and probed on 2. Indices `none`, `0_1`, `0_1_2` and the full index.
pub mod locals {
    use super::*;

    pub use crate::cond_trie_locals_rel_full_ind as rel_full_ind;
    pub use crate::cond_trie_locals_rel_ind as rel_ind;
    pub use crate::cond_trie_locals_rel_ind_common as rel_ind_common;
    pub use crate::cond_trie_rel as rel;
    pub use crate::cond_trie_rel_codegen as rel_codegen;

    pub type Store<T0, T1, T2, T3, T4, S = LocalsIndCommon<T0, T1, T2, T3, T4>> =
        CondTrie<T0, T1, T2, T3, T4, S>;
    type Row<T0, T1, T2, T3, T4> = (T0, T1, T2, T3, T4, Cond);

    /// The bound on a `locals`-order store's `Always` half.
    pub trait Always<T0: Col, T1: Col, T2: Col, T3: Col, T4: Col>:
        AlwaysSet<T0, T1, T2, T3, T4>
    {
    }
    impl<T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: AlwaysSet<T0, T1, T2, T3, T4>>
        Always<T0, T1, T2, T3, T4> for S
    {
    }

    marker!(ToNone, LocalsIndCommon<T0, T1, T2, T3, T4>, Always<T0, T1, T2, T3, T4>, Store<T0, T1, T2, T3, T4, S>, NoopWrite<(), Row<T0, T1, T2, T3, T4>>, _rel => NoopWrite::default());
    marker!(To01, LocalsIndCommon<T0, T1, T2, T3, T4>, Always<T0, T1, T2, T3, T4>, Store<T0, T1, T2, T3, T4, S>, NoopWrite<(T0, T1), (T2, T3, T4, Cond)>, _rel => NoopWrite::default());
    marker!(To012, LocalsIndCommon<T0, T1, T2, T3, T4>, Always<T0, T1, T2, T3, T4>, Store<T0, T1, T2, T3, T4, S>, NoopWrite<(T0, T1, T2), (T3, T4, Cond)>, _rel => NoopWrite::default());
    marker!(ToFull, LocalsIndCommon<T0, T1, T2, T3, T4>, Always<T0, T1, T2, T3, T4>, Store<T0, T1, T2, T3, T4, S>, FullWrite<'a, Store<T0, T1, T2, T3, T4, S>, ToFull<T0, T1, T2, T3, T4, S>>, rel => FullWrite(rel, PhantomData));

    impl<T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelFullIndexWrite
        for FullWrite<'_, Store<T0, T1, T2, T3, T4, S>, ToFull<T0, T1, T2, T3, T4, S>>
    {
        type Key = Row<T0, T1, T2, T3, T4>;
        type Value = ();
        #[inline]
        fn insert_if_not_present(&mut self, r: &Self::Key, _v: ()) -> bool {
            self.0.insert(&r.0, &r.1, &r.2, &r.3, &r.4, r.5)
        }
    }
    impl<T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>> RelIndexWrite
        for FullWrite<'_, Store<T0, T1, T2, T3, T4, S>, ToFull<T0, T1, T2, T3, T4, S>>
    {
        type Key = Row<T0, T1, T2, T3, T4>;
        type Value = ();
        #[inline]
        fn index_insert(&mut self, r: Self::Key, _v: ()) {
            self.0.insert(&r.0, &r.1, &r.2, &r.3, &r.4, r.5);
        }
    }

    // ---- none: every row ----
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexRead<'a> for View<'a, Store<T0, T1, T2, T3, T4, S>, ToNone<T0, T1, T2, T3, T4, S>>
    {
        type Key = ();
        type Value = (&'a T0, &'a T1, &'a T2, &'a T3, &'a T4, &'a Cond);
        type IteratorType = StoreRows<'a, T0, T1, T2, T3, T4, S>;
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
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexReadAll<'a>
        for View<'a, Store<T0, T1, T2, T3, T4, S>, ToNone<T0, T1, T2, T3, T4, S>>
    {
        type Key = ();
        type Value = (&'a T0, &'a T1, &'a T2, &'a T3, &'a T4, &'a Cond);
        type ValueIteratorType = StoreRows<'a, T0, T1, T2, T3, T4, S>;
        type AllIteratorType = std::iter::Once<((), Self::ValueIteratorType)>;
        #[inline]
        fn iter_all(&'a self) -> Self::AllIteratorType {
            std::iter::once(((), self.0.rows()))
        }
    }

    // ---- 0_1: (T0, T1) -> (T2, T3, T4, Cond) ----
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexRead<'a> for View<'a, Store<T0, T1, T2, T3, T4, S>, To01<T0, T1, T2, T3, T4, S>>
    {
        type Key = (T0, T1);
        type Value = (&'a T2, &'a T3, &'a T4, &'a Cond);
        type IteratorType = CondGroup<'a, T2, T3, T4, S::Group<'a>>;
        #[inline]
        fn index_get(&'a self, key: &(T0, T1)) -> Option<Self::IteratorType> {
            self.0.group(key)
        }
        #[inline]
        fn len_estimate(&self) -> usize {
            self.0.always.num_groups()
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexReadAll<'a>
        for View<'a, Store<T0, T1, T2, T3, T4, S>, To01<T0, T1, T2, T3, T4, S>>
    {
        type Key = (&'a T0, &'a T1);
        type Value = (&'a T2, &'a T3, &'a T4, &'a Cond);
        type ValueIteratorType = CondGroup<'a, T2, T3, T4, S::Group<'a>>;
        type AllIteratorType = Groups<'a, T0, T1, T2, T3, T4, S>;
        fn iter_all(&'a self) -> Self::AllIteratorType {
            self.0.groups()
        }
    }

    // ---- 0_1_2: (T0, T1, T2) -> (T3, T4, Cond), the exact-path probe ----
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexRead<'a> for View<'a, Store<T0, T1, T2, T3, T4, S>, To012<T0, T1, T2, T3, T4, S>>
    {
        type Key = (T0, T1, T2);
        type Value = (&'a T3, &'a T4, &'a Cond);
        type IteratorType = CondGet<'a, T2, T3, T4, S::Get<'a>>;
        #[inline]
        fn index_get(&'a self, key: &(T0, T1, T2)) -> Option<Self::IteratorType> {
            self.0.get(key)
        }
        #[inline]
        fn len_estimate(&self) -> usize {
            self.0.always.num_groups()
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexReadAll<'a>
        for View<'a, Store<T0, T1, T2, T3, T4, S>, To012<T0, T1, T2, T3, T4, S>>
    {
        type Key = (&'a T0, &'a T1, &'a T2);
        type Value = (&'a T3, &'a T4, &'a Cond);
        type ValueIteratorType = CondGet<'a, T2, T3, T4, S::Get<'a>>;
        type AllIteratorType = ByPath<'a, T0, T1, T2, T3, T4, S>;
        fn iter_all(&'a self) -> Self::AllIteratorType {
            self.0.by_path()
        }
    }

    // ---- full: coverage ----
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelFullIndexRead<'a>
        for View<'a, Store<T0, T1, T2, T3, T4, S>, ToFull<T0, T1, T2, T3, T4, S>>
    {
        type Key = Row<T0, T1, T2, T3, T4>;
        #[inline]
        fn contains_key(&'a self, r: &Self::Key) -> bool {
            self.0.covers_row(&r.0, &r.1, &r.2, &r.3, &r.4, r.5)
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexRead<'a> for View<'a, Store<T0, T1, T2, T3, T4, S>, ToFull<T0, T1, T2, T3, T4, S>>
    {
        type Key = Row<T0, T1, T2, T3, T4>;
        type Value = &'a ();
        type IteratorType = std::iter::Once<&'a ()>;
        #[inline]
        fn index_get(&'a self, r: &Self::Key) -> Option<Self::IteratorType> {
            (self.0.cond_at(&r.0, &r.1, &r.2, &r.3, &r.4) == Some(r.5))
                .then(|| std::iter::once(&()))
        }
        #[inline]
        fn len_estimate(&self) -> usize {
            self.0.len()
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexReadAll<'a>
        for View<'a, Store<T0, T1, T2, T3, T4, S>, ToFull<T0, T1, T2, T3, T4, S>>
    {
        type Key = (&'a T0, &'a T1, &'a T2, &'a T3, &'a T4, &'a Cond);
        type Value = &'a ();
        type ValueIteratorType = std::iter::Once<&'a ()>;
        type AllIteratorType = std::iter::Map<
            StoreRows<'a, T0, T1, T2, T3, T4, S>,
            fn(Self::Key) -> (Self::Key, Self::ValueIteratorType),
        >;
        fn iter_all(&'a self) -> Self::AllIteratorType {
            self.0.rows().map(|r| (r, std::iter::once(&())))
        }
    }

    /// The store's rows as [`Rows`].
    pub struct AsRows<
        'a,
        T0: Col,
        T1: Col,
        T2: Col,
        T3: Col,
        T4: Col,
        S = LocalsIndCommon<T0, T1, T2, T3, T4>,
    >(pub &'a Store<T0, T1, T2, T3, T4, S>);
    impl<T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        Rows<Row<T0, T1, T2, T3, T4>> for AsRows<'_, T0, T1, T2, T3, T4, S>
    {
        fn len(&self) -> usize {
            self.0.len()
        }
        fn stream(&self) -> Box<dyn StreamingIterator<Item = Row<T0, T1, T2, T3, T4>> + '_> {
            Box::new(streaming_iterator::convert(self.0.rows().map(
                |(a, b, c, d, e, f)| (a.clone(), b.clone(), c.clone(), d.clone(), e.clone(), *f),
            )))
        }
    }
}

/// `assign_like(F, Vd, Pd, Vs, Ps, Cond)` and `ext_dst`: an edge `Vd.Pd = Vs.Ps`, grouped on its
/// source `(F, Vs)` and probed on `Ps`, so the store's order is `(F, Vs, Ps, Vd, Pd)`. Indices
/// `none`, `0_3`, `0_3_4` and the full index.
pub mod assign {
    use super::*;

    pub use crate::cond_trie_assign_rel_full_ind as rel_full_ind;
    pub use crate::cond_trie_assign_rel_ind as rel_ind;
    pub use crate::cond_trie_assign_rel_ind_common as rel_ind_common;
    pub use crate::cond_trie_rel as rel;
    pub use crate::cond_trie_rel_codegen as rel_codegen;

    pub type Store<T0, T1, T2, T3, T4, S = LocalsIndCommon<T0, T3, T4, T1, T2>> =
        CondTrie<T0, T3, T4, T1, T2, S>;
    type Row<T0, T1, T2, T3, T4> = (T0, T1, T2, T3, T4, Cond);

    /// The bound on an `assign`-order store's `Always` half, in the relation's column order.
    pub trait Always<T0: Col, T1: Col, T2: Col, T3: Col, T4: Col>:
        AlwaysSet<T0, T3, T4, T1, T2>
    {
    }
    impl<T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: AlwaysSet<T0, T3, T4, T1, T2>>
        Always<T0, T1, T2, T3, T4> for S
    {
    }

    marker!(ToNone, LocalsIndCommon<T0, T3, T4, T1, T2>, Always<T0, T1, T2, T3, T4>, Store<T0, T1, T2, T3, T4, S>, NoopWrite<(), Row<T0, T1, T2, T3, T4>>, _rel => NoopWrite::default());
    marker!(To03, LocalsIndCommon<T0, T3, T4, T1, T2>, Always<T0, T1, T2, T3, T4>, Store<T0, T1, T2, T3, T4, S>, NoopWrite<(T0, T3), (T1, T2, T4, Cond)>, _rel => NoopWrite::default());
    marker!(To034, LocalsIndCommon<T0, T3, T4, T1, T2>, Always<T0, T1, T2, T3, T4>, Store<T0, T1, T2, T3, T4, S>, NoopWrite<(T0, T3, T4), (T1, T2, Cond)>, _rel => NoopWrite::default());
    marker!(ToFull, LocalsIndCommon<T0, T3, T4, T1, T2>, Always<T0, T1, T2, T3, T4>, Store<T0, T1, T2, T3, T4, S>, FullWrite<'a, Store<T0, T1, T2, T3, T4, S>, ToFull<T0, T1, T2, T3, T4, S>>, rel => FullWrite(rel, PhantomData));

    impl<T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelFullIndexWrite
        for FullWrite<'_, Store<T0, T1, T2, T3, T4, S>, ToFull<T0, T1, T2, T3, T4, S>>
    {
        type Key = Row<T0, T1, T2, T3, T4>;
        type Value = ();
        #[inline]
        fn insert_if_not_present(&mut self, r: &Self::Key, _v: ()) -> bool {
            self.0.insert(&r.0, &r.3, &r.4, &r.1, &r.2, r.5)
        }
    }
    impl<T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>> RelIndexWrite
        for FullWrite<'_, Store<T0, T1, T2, T3, T4, S>, ToFull<T0, T1, T2, T3, T4, S>>
    {
        type Key = Row<T0, T1, T2, T3, T4>;
        type Value = ();
        #[inline]
        fn index_insert(&mut self, r: Self::Key, _v: ()) {
            self.0.insert(&r.0, &r.3, &r.4, &r.1, &r.2, r.5);
        }
    }

    type RowRef<'a, T0, T1, T2, T3, T4> = (&'a T0, &'a T1, &'a T2, &'a T3, &'a T4, &'a Cond);

    /// The store's rows in the relation's column order.
    #[allow(clippy::type_complexity)]
    pub type AssignRows<'a, T0, T1, T2, T3, T4, S> = std::iter::Map<
        StoreRows<'a, T0, T3, T4, T1, T2, S>,
        fn(RowRef<'a, T0, T3, T4, T1, T2>) -> RowRef<'a, T0, T1, T2, T3, T4>,
    >;

    fn rows<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>(
        s: &'a Store<T0, T1, T2, T3, T4, S>,
    ) -> AssignRows<'a, T0, T1, T2, T3, T4, S> {
        s.rows()
            .map(|(f, vs, ps, vd, pd, c)| (f, vd, pd, vs, ps, c))
    }

    // ---- none: every row ----
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexRead<'a> for View<'a, Store<T0, T1, T2, T3, T4, S>, ToNone<T0, T1, T2, T3, T4, S>>
    {
        type Key = ();
        type Value = (&'a T0, &'a T1, &'a T2, &'a T3, &'a T4, &'a Cond);
        type IteratorType = AssignRows<'a, T0, T1, T2, T3, T4, S>;
        #[inline]
        fn index_get(&'a self, _key: &()) -> Option<Self::IteratorType> {
            Some(rows(self.0))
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
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexReadAll<'a>
        for View<'a, Store<T0, T1, T2, T3, T4, S>, ToNone<T0, T1, T2, T3, T4, S>>
    {
        type Key = ();
        type Value = (&'a T0, &'a T1, &'a T2, &'a T3, &'a T4, &'a Cond);
        type ValueIteratorType = AssignRows<'a, T0, T1, T2, T3, T4, S>;
        type AllIteratorType = std::iter::Once<((), Self::ValueIteratorType)>;
        #[inline]
        fn iter_all(&'a self) -> Self::AllIteratorType {
            std::iter::once(((), rows(self.0)))
        }
    }

    // ---- 0_3: (F, Vs) -> (Vd, Pd, Ps, Cond) ----
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexRead<'a> for View<'a, Store<T0, T1, T2, T3, T4, S>, To03<T0, T1, T2, T3, T4, S>>
    {
        type Key = (T0, T3);
        type Value = (&'a T1, &'a T2, &'a T4, &'a Cond);
        type IteratorType = std::iter::Map<
            CondGroup<'a, T4, T1, T2, S::Group<'a>>,
            fn((&'a T4, &'a T1, &'a T2, &'a Cond)) -> Self::Value,
        >;
        #[inline]
        fn index_get(&'a self, key: &(T0, T3)) -> Option<Self::IteratorType> {
            Some(self.0.group(key)?.map(|(ps, vd, pd, c)| (vd, pd, ps, c)))
        }
        #[inline]
        fn len_estimate(&self) -> usize {
            self.0.always.num_groups()
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexReadAll<'a>
        for View<'a, Store<T0, T1, T2, T3, T4, S>, To03<T0, T1, T2, T3, T4, S>>
    {
        type Key = (&'a T0, &'a T3);
        type Value = (&'a T1, &'a T2, &'a T4, &'a Cond);
        type ValueIteratorType = <Self as RelIndexRead<'a>>::IteratorType;
        type AllIteratorType = std::iter::Map<
            Groups<'a, T0, T3, T4, T1, T2, S>,
            fn(
                (Self::Key, CondGroup<'a, T4, T1, T2, S::Group<'a>>),
            ) -> (Self::Key, Self::ValueIteratorType),
        >;
        fn iter_all(&'a self) -> Self::AllIteratorType {
            self.0.groups().map(|(k, group)| {
                let it: Self::ValueIteratorType = group.map(|(ps, vd, pd, c)| (vd, pd, ps, c));
                (k, it)
            })
        }
    }

    // ---- 0_3_4: (F, Vs, Ps) -> (Vd, Pd, Cond), the exact-path probe ----
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexRead<'a> for View<'a, Store<T0, T1, T2, T3, T4, S>, To034<T0, T1, T2, T3, T4, S>>
    {
        type Key = (T0, T3, T4);
        type Value = (&'a T1, &'a T2, &'a Cond);
        type IteratorType = CondGet<'a, T4, T1, T2, S::Get<'a>>;
        #[inline]
        fn index_get(&'a self, key: &(T0, T3, T4)) -> Option<Self::IteratorType> {
            self.0.get(key)
        }
        #[inline]
        fn len_estimate(&self) -> usize {
            self.0.len()
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexReadAll<'a>
        for View<'a, Store<T0, T1, T2, T3, T4, S>, To034<T0, T1, T2, T3, T4, S>>
    {
        type Key = (&'a T0, &'a T3, &'a T4);
        type Value = (&'a T1, &'a T2, &'a Cond);
        type ValueIteratorType = CondGet<'a, T4, T1, T2, S::Get<'a>>;
        type AllIteratorType = ByPath<'a, T0, T3, T4, T1, T2, S>;
        fn iter_all(&'a self) -> Self::AllIteratorType {
            self.0.by_path()
        }
    }

    // ---- full: coverage ----
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelFullIndexRead<'a>
        for View<'a, Store<T0, T1, T2, T3, T4, S>, ToFull<T0, T1, T2, T3, T4, S>>
    {
        type Key = Row<T0, T1, T2, T3, T4>;
        #[inline]
        fn contains_key(&'a self, r: &Self::Key) -> bool {
            self.0.covers_row(&r.0, &r.3, &r.4, &r.1, &r.2, r.5)
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexRead<'a> for View<'a, Store<T0, T1, T2, T3, T4, S>, ToFull<T0, T1, T2, T3, T4, S>>
    {
        type Key = Row<T0, T1, T2, T3, T4>;
        type Value = &'a ();
        type IteratorType = std::iter::Once<&'a ()>;
        #[inline]
        fn index_get(&'a self, r: &Self::Key) -> Option<Self::IteratorType> {
            (self.0.cond_at(&r.0, &r.3, &r.4, &r.1, &r.2) == Some(r.5))
                .then(|| std::iter::once(&()))
        }
        #[inline]
        fn len_estimate(&self) -> usize {
            self.0.len()
        }
    }
    impl<'a, T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        RelIndexReadAll<'a>
        for View<'a, Store<T0, T1, T2, T3, T4, S>, ToFull<T0, T1, T2, T3, T4, S>>
    {
        type Key = (&'a T0, &'a T1, &'a T2, &'a T3, &'a T4, &'a Cond);
        type Value = &'a ();
        type ValueIteratorType = std::iter::Once<&'a ()>;
        type AllIteratorType = std::iter::Map<
            AssignRows<'a, T0, T1, T2, T3, T4, S>,
            fn(Self::Key) -> (Self::Key, Self::ValueIteratorType),
        >;
        fn iter_all(&'a self) -> Self::AllIteratorType {
            rows(self.0).map(|r| (r, std::iter::once(&())))
        }
    }

    /// The seed rows, all `Always`.
    impl<T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        FromRows<(T0, T1, T2, T3, T4)> for Store<T0, T1, T2, T3, T4, S>
    {
        fn from_rows(rows: Vec<(T0, T1, T2, T3, T4)>) -> Self {
            let mut store = Self::default();
            for (f, vd, pd, vs, ps) in rows {
                store.always.insert(&(f, vs, ps, vd, pd));
            }
            store
        }
    }

    /// The `Always` rows as `(F, Vd, Pd, Vs, Ps)`, consuming the store, which frees as the output
    /// fills.
    pub fn into_always_vec<
        T0: Col,
        T1: Col,
        T2: Col,
        T3: Col,
        T4: Col,
        S: Always<T0, T1, T2, T3, T4>,
        W: crate::index_engine::Without<T0, (T0, T1, T2, T3, T4)>,
    >(
        store: Store<T0, T1, T2, T3, T4, S>,
        without: &W,
    ) -> Vec<(T0, T1, T2, T3, T4)> {
        let always = store.always;
        let mut out = Vec::with_capacity(always.len());
        always.drain_groups(|f, vs, group| {
            let ask = without.asks(f);
            for (ps, vd, pd) in group {
                let row = (f.clone(), vd, pd, vs.clone(), ps);
                if !(ask && without.drops(&row)) {
                    out.push(row);
                }
            }
        });
        out
    }

    /// The store's rows as [`Rows`], in the relation's column order.
    pub struct AsRows<
        'a,
        T0: Col,
        T1: Col,
        T2: Col,
        T3: Col,
        T4: Col,
        S = LocalsIndCommon<T0, T3, T4, T1, T2>,
    >(pub &'a Store<T0, T1, T2, T3, T4, S>);
    impl<T0: Col, T1: Col, T2: Col, T3: Col, T4: Col, S: Always<T0, T1, T2, T3, T4>>
        Rows<Row<T0, T1, T2, T3, T4>> for AsRows<'_, T0, T1, T2, T3, T4, S>
    {
        fn len(&self) -> usize {
            self.0.len()
        }
        fn stream(&self) -> Box<dyn StreamingIterator<Item = Row<T0, T1, T2, T3, T4>> + '_> {
            Box::new(streaming_iterator::convert(rows(self.0).map(
                |(a, b, c, d, e, f)| (a.clone(), b.clone(), c.clone(), d.clone(), e.clone(), *f),
            )))
        }
    }
}

// ---------------------------------------------------------------------------
// The BYODS provider macros, `#[ds(cond_trie::locals)]` and `#[ds(cond_trie::assign)]`. As in
// [`super::locals_trie`], the fourth argument is `ser` under `ascent!` and `par` under
// `ascent_par!`, and selects the serial store here or the concurrent one in
// [`super::c_cond_trie`]. The physical relation counts pushes and holds no rows.
// ---------------------------------------------------------------------------

#[doc(hidden)]
#[macro_export]
macro_rules! cond_trie_rel_codegen {
    ($($tt:tt)*) => {};
}

#[doc(hidden)]
#[macro_export]
macro_rules! cond_trie_rel {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt) => {
        $crate::index_engine::locals_trie::CountingVec<($t0, $t1, $t2, $t3, $t4, $c)>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt) => {
        $crate::index_engine::c_locals_trie::CCountingVec<($t0, $t1, $t2, $t3, $t4, $c)>
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! cond_trie_locals_rel_ind_common {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt) => {
        $crate::index_engine::cond_trie::locals::Store<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt) => {
        $crate::index_engine::c_cond_trie::locals::Store<$t0, $t1, $t2, $t3, $t4>
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! cond_trie_locals_rel_full_ind {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt, $key:ty, $val:ty) => {
        $crate::index_engine::cond_trie::locals::ToFull<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt, $key:ty, $val:ty) => {
        $crate::index_engine::c_cond_trie::locals::ToFull<$t0, $t1, $t2, $t3, $t4>
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! cond_trie_locals_rel_ind {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt, [], $key:ty, $val:ty) => {
        $crate::index_engine::cond_trie::locals::ToNone<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt, [0, 1], $key:ty, $val:ty) => {
        $crate::index_engine::cond_trie::locals::To01<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt, [0, 1, 2], $key:ty, $val:ty) => {
        $crate::index_engine::cond_trie::locals::To012<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt, [], $key:ty, $val:ty) => {
        $crate::index_engine::c_cond_trie::locals::ToNone<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt, [0, 1], $key:ty, $val:ty) => {
        $crate::index_engine::c_cond_trie::locals::To01<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt, [0, 1, 2], $key:ty, $val:ty) => {
        $crate::index_engine::c_cond_trie::locals::To012<$t0, $t1, $t2, $t3, $t4>
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! cond_trie_assign_rel_ind_common {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt) => {
        $crate::index_engine::cond_trie::assign::Store<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt) => {
        $crate::index_engine::c_cond_trie::assign::Store<$t0, $t1, $t2, $t3, $t4>
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! cond_trie_assign_rel_full_ind {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt, $key:ty, $val:ty) => {
        $crate::index_engine::cond_trie::assign::ToFull<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt, $key:ty, $val:ty) => {
        $crate::index_engine::c_cond_trie::assign::ToFull<$t0, $t1, $t2, $t3, $t4>
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! cond_trie_assign_rel_ind {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt, [], $key:ty, $val:ty) => {
        $crate::index_engine::cond_trie::assign::ToNone<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt, [0, 3], $key:ty, $val:ty) => {
        $crate::index_engine::cond_trie::assign::To03<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt, [0, 3, 4], $key:ty, $val:ty) => {
        $crate::index_engine::cond_trie::assign::To034<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt, [], $key:ty, $val:ty) => {
        $crate::index_engine::c_cond_trie::assign::ToNone<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt, [0, 3], $key:ty, $val:ty) => {
        $crate::index_engine::c_cond_trie::assign::To03<$t0, $t1, $t2, $t3, $t4>
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt, [0, 3, 4], $key:ty, $val:ty) => {
        $crate::index_engine::c_cond_trie::assign::To034<$t0, $t1, $t2, $t3, $t4>
    };
}

#[cfg(test)]
// `generate_run_timeout`'s `run_timeout` lacks the `allow(clippy::all)` of `run`, so its rule
// code trips this lint.
#[allow(clippy::clone_on_copy)]
pub(crate) mod tests {
    use std::collections::BTreeSet;

    // Not `super::*`: the store's `ToRelIndex` in scope makes Ascent's generated calls ambiguous.
    use ascent::Lattice;
    use streaming_iterator::StreamingIterator;

    use super::{AlwaysSet, assign, covers, locals};
    use crate::index_engine::Rows;
    use crate::index_engine::decision::{Cond, DecisionId, DecisionSet};

    pub(crate) type Row = (u32, u32, u32, u32, u32, Cond);

    // The same rules over the store and over an Ascent lattice. `step` probes `0_1` and `link`
    // probes `0_1_2`; in `assign` order, `0_3` and `0_3_4`.
    ascent::ascent! {
        #![generate_run_timeout]
        struct StoreLocals;
        relation seed(u32, u32, u32, u32, u32, Cond);
        relation step(u32, u32, u32, Cond);
        relation link(u32, u32, u32, u32, Cond);
        #[ds(crate::index_engine::cond_trie::locals)]
        relation r(u32, u32, u32, u32, u32, Cond);
        r(a, b, p, m, fp, *c) <-- seed(a, b, p, m, fp, c);
        r(a, b2, p, m, fp, c) <-- step(a, b, b2, c2), r(a, b, p, m, fp, c1), if let Some(c) = c1.and(*c2);
        r(a, b, q, m, fp, c) <-- link(a, b, p, q, c2), r(a, b, p, m, fp, c1), if let Some(c) = c1.and(*c2);
    }
    ascent::ascent! {
        pub(crate) struct LatticeLocals;
        relation seed(u32, u32, u32, u32, u32, Cond);
        relation step(u32, u32, u32, Cond);
        relation link(u32, u32, u32, u32, Cond);
        lattice r(u32, u32, u32, u32, u32, Cond);
        r(a, b, p, m, fp, *c) <-- seed(a, b, p, m, fp, c);
        r(a, b2, p, m, fp, c) <-- step(a, b, b2, c2), r(a, b, p, m, fp, c1), if let Some(c) = c1.and(*c2);
        r(a, b, q, m, fp, c) <-- link(a, b, p, q, c2), r(a, b, p, m, fp, c1), if let Some(c) = c1.and(*c2);
    }
    ascent::ascent! {
        struct StoreAssign;
        relation seed(u32, u32, u32, u32, u32, Cond);
        relation step(u32, u32, u32, Cond);
        relation link(u32, u32, u32, u32, Cond);
        #[ds(crate::index_engine::cond_trie::assign)]
        relation r(u32, u32, u32, u32, u32, Cond);
        r(a, m, fp, b, p, *c) <-- seed(a, b, p, m, fp, c);
        r(a, m, fp, b2, p, c) <-- step(a, b, b2, c2), r(a, m, fp, b, p, c1), if let Some(c) = c1.and(*c2);
        r(a, m, fp, b, q, c) <-- link(a, b, p, q, c2), r(a, m, fp, b, p, c1), if let Some(c) = c1.and(*c2);
    }
    // The same stores with their `Always` rows in an LSM store.
    ascent::ascent! {
        struct LsmLocals;
        relation seed(u32, u32, u32, u32, u32, Cond);
        relation step(u32, u32, u32, Cond);
        relation link(u32, u32, u32, u32, Cond);
        #[ds(crate::index_engine::lsm_cond::locals)]
        relation r(u32, u32, u32, u32, u32, Cond);
        r(a, b, p, m, fp, *c) <-- seed(a, b, p, m, fp, c);
        r(a, b2, p, m, fp, c) <-- step(a, b, b2, c2), r(a, b, p, m, fp, c1), if let Some(c) = c1.and(*c2);
        r(a, b, q, m, fp, c) <-- link(a, b, p, q, c2), r(a, b, p, m, fp, c1), if let Some(c) = c1.and(*c2);
    }
    ascent::ascent! {
        struct LsmAssign;
        relation seed(u32, u32, u32, u32, u32, Cond);
        relation step(u32, u32, u32, Cond);
        relation link(u32, u32, u32, u32, Cond);
        #[ds(crate::index_engine::lsm_cond::assign)]
        relation r(u32, u32, u32, u32, u32, Cond);
        r(a, m, fp, b, p, *c) <-- seed(a, b, p, m, fp, c);
        r(a, m, fp, b2, p, c) <-- step(a, b, b2, c2), r(a, m, fp, b, p, c1), if let Some(c) = c1.and(*c2);
        r(a, m, fp, b, q, c) <-- link(a, b, p, q, c2), r(a, m, fp, b, p, c1), if let Some(c) = c1.and(*c2);
    }
    ascent::ascent! {
        pub(crate) struct LatticeAssign;
        relation seed(u32, u32, u32, u32, u32, Cond);
        relation step(u32, u32, u32, Cond);
        relation link(u32, u32, u32, u32, Cond);
        lattice r(u32, u32, u32, u32, u32, Cond);
        r(a, m, fp, b, p, *c) <-- seed(a, b, p, m, fp, c);
        r(a, m, fp, b2, p, c) <-- step(a, b, b2, c2), r(a, m, fp, b, p, c1), if let Some(c) = c1.and(*c2);
        r(a, m, fp, b, q, c) <-- link(a, b, p, q, c2), r(a, m, fp, b, p, c1), if let Some(c) = c1.and(*c2);
    }

    /// A small deterministic generator, so a failure reproduces.
    pub(crate) struct Lcg(pub(crate) u64);
    impl Lcg {
        fn next(&mut self, n: u32) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 33) % u64::from(n)) as u32
        }
        fn cond(&mut self, collapse: bool) -> Cond {
            match self.next(4) {
                0 => Cond::Always,
                _ => {
                    let ids: Vec<DecisionId> = (0..1 + self.next(2))
                        .map(|_| DecisionId::from_raw(self.next(4)))
                        .collect();
                    let mut ds = DecisionSet::singleton(ids[0], collapse);
                    for d in &ids[1..] {
                        ds = ds.union(DecisionSet::singleton(*d, collapse));
                    }
                    Cond::Under(ds)
                }
            }
        }
    }

    pub(crate) struct Input {
        pub(crate) seed: Vec<Row>,
        pub(crate) step: Vec<(u32, u32, u32, Cond)>,
        pub(crate) link: Vec<(u32, u32, u32, u32, Cond)>,
    }

    /// Few columns' values, so facts are re-derived under many conditions (under `ascent_par!`,
    /// often by several threads in one iteration) and groups grow past the small regime.
    pub(crate) fn input(rng: &mut Lcg, collapse: bool, vars: u32) -> Input {
        let seed = (0..40)
            .map(|_| {
                (
                    rng.next(2),
                    rng.next(vars),
                    rng.next(4),
                    rng.next(3),
                    rng.next(3),
                    rng.cond(collapse),
                )
            })
            .collect();
        let step = (0..60)
            .map(|_| {
                (
                    rng.next(2),
                    rng.next(vars),
                    rng.next(vars),
                    rng.cond(collapse),
                )
            })
            .collect();
        let link = (0..30)
            .map(|_| {
                (
                    rng.next(2),
                    rng.next(vars),
                    rng.next(4),
                    rng.next(4),
                    rng.cond(collapse),
                )
            })
            .collect();
        Input { seed, step, link }
    }

    macro_rules! run {
        ($prog:ident, $input:expr) => {{
            let mut prog = $prog::default();
            prog.seed = $input.seed.clone();
            prog.step = $input.step.clone();
            prog.link = $input.link.clone();
            prog.run();
            prog
        }};
    }

    /// The rows in a canonical order, each condition as `None` for `Always` or its set's members
    /// and whether it is ⊤.
    #[allow(clippy::type_complexity)]
    pub(crate) fn sorted(
        rows: impl IntoIterator<Item = Row>,
    ) -> Vec<(u32, u32, u32, u32, u32, Option<(bool, Vec<DecisionId>)>)> {
        let set: BTreeSet<_> = rows
            .into_iter()
            .map(|(a, b, c, d, e, f)| {
                (
                    a,
                    b,
                    c,
                    d,
                    e,
                    f.set().map(|ds| (ds.is_top(), ds.ids().collect())),
                )
            })
            .collect();
        set.into_iter().collect()
    }

    /// Also with the `Always` rows in an LSM store, whose tiny write buffer spills them into many
    /// runs.
    #[test]
    fn the_store_reaches_the_lattice_fixpoint() {
        // No test in this binary needs the default; the parallel store's test sets the same.
        lsm::ascent_provider::set_memtable_limit(3);
        for collapse in [false, true] {
            for case in 0..60u64 {
                let mut rng = Lcg(case + 1);
                let vars = if case % 3 == 0 { 2 } else { 6 };
                let input = input(&mut rng, collapse, vars);

                let want = sorted(run!(LatticeLocals, input).r);
                let store = run!(StoreLocals, input);
                let got = sorted(locals::AsRows(&store.__r_ind_common).stream().cloned());
                assert_eq!(got, want, "locals order, case {case}, collapse {collapse}");
                assert_eq!(store.__r_ind_common.len(), want.len());
                let store = run!(LsmLocals, input);
                let got = sorted(locals::AsRows(&store.__r_ind_common).stream().cloned());
                assert_eq!(
                    got, want,
                    "lsm locals order, case {case}, collapse {collapse}"
                );
                assert_eq!(store.__r_ind_common.len(), want.len());

                let want = sorted(run!(LatticeAssign, input).r);
                let store = run!(StoreAssign, input);
                let got = sorted(assign::AsRows(&store.__r_ind_common).stream().cloned());
                assert_eq!(got, want, "assign order, case {case}, collapse {collapse}");
                assert_eq!(store.__r_ind_common.len(), want.len());
                let store = run!(LsmAssign, input);
                let got = sorted(assign::AsRows(&store.__r_ind_common).stream().cloned());
                assert_eq!(
                    got, want,
                    "lsm assign order, case {case}, collapse {collapse}"
                );
                assert_eq!(store.__r_ind_common.len(), want.len());
            }
        }
    }

    /// A run stopped by a timeout or by `run_until` keeps what it derived before it stopped:
    /// each row it kept is covered by a row of the fixpoint (a later iteration can weaken a
    /// row's condition), and a later stop keeps no fewer rows.
    #[test]
    fn a_timed_out_run_keeps_its_partial_store() {
        let input = input(&mut Lcg(1), false, 6);
        let full = run!(StoreLocals, input);
        let want: Vec<Row> = locals::AsRows(&full.__r_ind_common)
            .stream()
            .cloned()
            .collect();

        let mut store = StoreLocals {
            seed: input.seed.clone(),
            step: input.step.clone(),
            link: input.link.clone(),
            ..Default::default()
        };
        assert!(!store.run_timeout(std::time::Duration::ZERO));
        let got: Vec<Row> = locals::AsRows(&store.__r_ind_common)
            .stream()
            .cloned()
            .collect();
        assert!(!got.is_empty(), "the timed-out run dropped its store");
        assert!(got.len() < want.len(), "the run did not stop early");

        // The stopped store counts by first column what its rows hold, the trie's group lengths
        // agreeing with a count of the groups' rows.
        let stopped = &store.__r_ind_common;
        let by_k1 = |rows: &mut dyn FnMut(&mut dyn FnMut(&u32, usize))| {
            let mut counts = std::collections::BTreeMap::new();
            rows(&mut |k1, n| *counts.entry(*k1).or_insert(0) += n);
            counts
        };
        let mut want_by_k1 = std::collections::BTreeMap::new();
        for r in &got {
            *want_by_k1.entry(r.0).or_insert(0) += 1;
        }
        assert!(stopped.conditional_len() > 0, "no conditional row to count");
        assert_eq!(by_k1(&mut |f| stopped.rows_by_k1(f)), want_by_k1);
        assert_eq!(want_by_k1.values().sum::<usize>(), stopped.len());
        let always = stopped.always();
        assert_eq!(
            by_k1(&mut |f| always.group_lens(f)),
            by_k1(&mut |f| always.groups().for_each(|((k1, _), g)| f(k1, g.count()))),
        );
        let covered = |got: &[Row]| {
            for &(a, b, p, m, fp, c) in got {
                assert!(
                    want.iter()
                        .any(|w| (w.0, w.1, w.2, w.3, w.4) == (a, b, p, m, fp) && covers(w.5, c)),
                    "{:?} is not covered by the fixpoint",
                    (a, b, p, m, fp, c)
                );
            }
        };
        covered(&got);

        let run_until = |stop: &mut dyn FnMut() -> bool| {
            let mut store = StoreLocals {
                seed: input.seed.clone(),
                step: input.step.clone(),
                link: input.link.clone(),
                ..Default::default()
            };
            let reached = store.run_until(stop);
            let rows: Vec<Row> = locals::AsRows(&store.__r_ind_common)
                .stream()
                .cloned()
                .collect();
            (reached, rows)
        };
        let mut before = 0;
        for k in 1..=3 {
            let mut calls = 0;
            let (reached, got) = run_until(&mut || {
                calls += 1;
                calls == k
            });
            assert!(!reached, "stopped at check {k}, yet reached the fixpoint");
            assert_eq!(calls, k, "the stop condition was not asked once per check");
            assert!(
                !got.is_empty(),
                "the run stopped at check {k} dropped its store"
            );
            assert!(
                got.len() >= before,
                "check {k} kept fewer rows than check {}",
                k - 1
            );
            covered(&got);
            before = got.len();
        }
        let (reached, got) = run_until(&mut || false);
        assert!(reached);
        assert_eq!(sorted(got), sorted(want.iter().cloned()));
    }

    #[test]
    fn coverage_is_the_join_order() {
        let d = |i| Cond::Under(DecisionSet::singleton(DecisionId::from_raw(i), false));
        let d01 = {
            let mut c = d(0);
            c.join_mut(d(1));
            c
        };
        assert!(covers(Cond::Always, Cond::Always));
        assert!(covers(Cond::Always, d(0)));
        assert!(!covers(d(0), Cond::Always));
        assert!(covers(d(0), d(0)));
        assert!(!covers(d(0), d(1)));
        assert!(covers(d01, d(1)));
        assert!(!covers(d(1), d01));
    }
}
