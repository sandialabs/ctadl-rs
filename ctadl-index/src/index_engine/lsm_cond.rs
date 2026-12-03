//! The [`cond_trie`](super::cond_trie) stores of `locals` and `assign_like` under `Storage::Lsm`:
//! their `Always` rows in an [`LsmStore`], their conditional rows in memory beside it.
//!
//! An `Always` row needs no lattice: a fact held `Always` covers every condition, so the
//! `Always` half is a plain set, which is what an `LsmStore` is. The lattice logic stays in
//! [`CondTrie`](super::cond_trie::CondTrie) and [`CCondTrie`](super::c_cond_trie::CCondTrie),
//! over the few conditional rows. A conditional fact whose join widens to `Always` moves into
//! the LSM set, as it moves into the trie in memory.
//!
//! The set's tuples are in the store's column order, `(K1, K2, P, A, B)`, read by their first two
//! columns (a group) and their first three (a path), so both reads are prefix reads of the one
//! set. A prefix the write buffer and several runs hold comes out of a scan of the groups or
//! paths once per source, so `UNIQUE_KEYS` is false: the conditional rows come apart from a
//! group's `Always` ones.
//!
//! `#[ds(lsm_cond::locals)]` and `#[ds(lsm_cond::assign)]` select these stores, in the column
//! orders of [`cond_trie::locals`](super::cond_trie::locals) and
//! [`cond_trie::assign`](super::cond_trie::assign).

use ascent::rayon::iter::ParallelIterator;
use lsm::ascent_provider::{LsmCol, LsmStore, PrefixGroupsIter, ScanIter, SeqPar, SuffixIter};

use super::c_cond_trie::{CAlwaysSet, CCol};
use super::cond_trie::{AlwaysSet, Col};

/// The prefix indices of the set: a group's two columns and a path's three.
pub const PREFIXES: u32 = lsm::ascent_provider::prefix_mask(&[&[0, 1], &[0, 1, 2]]);

type Row<K1, K2, P, A, B> = (K1, K2, P, A, B);

impl<K1, K2, P, A, B, const W: usize> AlwaysSet<K1, K2, P, A, B>
    for LsmStore<Row<K1, K2, P, A, B>, PREFIXES, W>
where
    K1: LsmCol + Col,
    K2: LsmCol + Col,
    P: LsmCol + Col,
    A: LsmCol + Col,
    B: LsmCol + Col,
{
    const UNIQUE_KEYS: bool = false;
    type Rows<'a> = ScanIter<'a, Row<K1, K2, P, A, B>, PREFIXES, W>;
    type Group<'a> = SuffixIter<'a, Row<K1, K2, P, A, B>, (P, A, B), PREFIXES, W>;
    type Get<'a> = SuffixIter<'a, Row<K1, K2, P, A, B>, (A, B), PREFIXES, W>;
    type Groups<'a> = PrefixGroupsIter<'a, Row<K1, K2, P, A, B>, (K1, K2), (P, A, B), PREFIXES, W>;
    type ByPath<'a> = PrefixGroupsIter<'a, Row<K1, K2, P, A, B>, (K1, K2, P), (A, B), PREFIXES, W>;

    #[inline]
    fn len(&self) -> usize {
        LsmStore::len(self)
    }
    #[inline]
    fn contains(&self, k1: &K1, k2: &K2, p: &P, a: &A, b: &B) -> bool {
        LsmStore::contains(self, &(*k1, *k2, *p, *a, *b))
    }
    #[inline]
    fn insert(&mut self, row: &Row<K1, K2, P, A, B>) -> bool {
        LsmStore::insert(self, row)
    }
    fn absorb(&mut self, from: &mut Self) {
        LsmStore::absorb(self, from)
    }
    fn rows(&self) -> Self::Rows<'_> {
        self.scan()
    }
    #[inline]
    fn group(&self, key: &(K1, K2)) -> Option<Self::Group<'_>> {
        self.prefix_get(key)
    }
    #[inline]
    fn get(&self, key: &(K1, K2, P)) -> Option<Self::Get<'_>> {
        self.prefix_get(key)
    }
    fn groups(&self) -> Self::Groups<'_> {
        self.prefix_groups()
    }
    fn by_path(&self) -> Self::ByPath<'_> {
        self.prefix_groups()
    }
    fn has_group(&self, key: &(K1, K2)) -> bool {
        self.prefix_get::<_, (P, A, B)>(key).is_some()
    }
    fn has_path(&self, key: &(K1, K2, P)) -> bool {
        self.prefix_get::<_, (A, B)>(key).is_some()
    }
    fn num_groups(&self) -> usize {
        self.distinct_prefixes(2)
    }
    fn drain_groups(self, f: impl FnMut(&K1, &K2, &mut dyn Iterator<Item = (P, A, B)>)) {
        drain_groups(&self, f)
    }
    fn after_merge(total: &mut Self, delta: &mut Self) {
        LsmStore::flush_idle(total, delta)
    }
}

/// Hands every fact of `store` to `f` a group at a time.
fn drain_groups<K1, K2, P, A, B, const W: usize>(
    store: &LsmStore<Row<K1, K2, P, A, B>, PREFIXES, W>,
    mut f: impl FnMut(&K1, &K2, &mut dyn Iterator<Item = (P, A, B)>),
) where
    K1: LsmCol,
    K2: LsmCol,
    P: LsmCol,
    A: LsmCol,
    B: LsmCol,
{
    for ((k1, k2), group) in store.prefix_groups::<(K1, K2), (P, A, B)>() {
        f(k1, k2, &mut group.map(|(p, a, b)| (*p, *a, *b)));
    }
}

impl<K1, K2, P, A, B, const W: usize> CAlwaysSet<K1, K2, P, A, B>
    for LsmStore<Row<K1, K2, P, A, B>, PREFIXES, W>
where
    K1: LsmCol + CCol,
    K2: LsmCol + CCol,
    P: LsmCol + CCol,
    A: LsmCol + CCol,
    B: LsmCol + CCol,
{
    const UNIQUE_KEYS: bool = false;
    type Group<'a> = SuffixIter<'a, Row<K1, K2, P, A, B>, (P, A, B), PREFIXES, W>;
    type Get<'a> = SuffixIter<'a, Row<K1, K2, P, A, B>, (A, B), PREFIXES, W>;

    #[inline]
    fn len(&self) -> usize {
        LsmStore::len(self)
    }
    #[inline]
    fn contains(&self, k1: &K1, k2: &K2, p: &P, a: &A, b: &B) -> bool {
        LsmStore::contains(self, &(*k1, *k2, *p, *a, *b))
    }
    #[inline]
    fn contains_new(&self, k1: &K1, k2: &K2, p: &P, a: &A, b: &B) -> bool {
        self.c_contains(&(*k1, *k2, *p, *a, *b))
    }
    #[inline]
    fn c_insert(&self, row: &Row<K1, K2, P, A, B>) -> bool {
        LsmStore::c_insert(self, row)
    }
    fn settle(&mut self) {
        ascent::internal::Freezable::freeze(self);
    }
    fn absorb(&mut self, from: &mut Self) {
        LsmStore::absorb(self, from)
    }
    fn has_group(&self, key: &(K1, K2)) -> bool {
        self.prefix_get::<_, (P, A, B)>(key).is_some()
    }
    fn for_each_row(&self, mut f: impl FnMut((&K1, &K2, &P, &A, &B))) {
        self.scan().for_each(&mut f);
    }
    fn rows(&self) -> Box<dyn Iterator<Item = Row<K1, K2, P, A, B>> + '_> {
        Box::new(self.scan().map(|(k1, k2, p, a, b)| (*k1, *k2, *p, *a, *b)))
    }
    fn frozen_rows(&self) -> impl Iterator<Item = (&K1, &K2, &P, &A, &B)> + '_ {
        self.scan()
    }
    #[inline]
    fn group(&self, key: &(K1, K2)) -> Option<Self::Group<'_>> {
        self.prefix_get(key)
    }
    #[inline]
    fn get(&self, key: &(K1, K2, P)) -> Option<Self::Get<'_>> {
        self.prefix_get(key)
    }
    fn groups(&self) -> impl Iterator<Item = ((&K1, &K2), Self::Group<'_>)> + '_ {
        self.prefix_groups::<(K1, K2), (P, A, B)>()
    }
    fn par_rows(&self) -> impl ParallelIterator<Item = (&K1, &K2, &P, &A, &B)> + '_ {
        self.par_scan()
    }
    fn par_groups<'a, R: Send + 'a>(
        &'a self,
        f: impl Fn((&'a K1, &'a K2), Self::Group<'a>) -> R + Send + Sync + 'a,
    ) -> impl ParallelIterator<Item = R> + 'a {
        self.par_prefix_groups::<(K1, K2), (P, A, B)>()
            .map(move |(key, SeqPar(group))| f(key, group))
    }
    fn num_groups(&self) -> usize {
        self.distinct_prefixes(2)
    }
    fn groups_estimate(&self) -> usize {
        LsmStore::len(self)
    }
    fn drain_groups(self, f: impl FnMut(&K1, &K2, &mut dyn Iterator<Item = (P, A, B)>)) {
        drain_groups(&self, f)
    }
    fn after_merge(total: &mut Self, delta: &mut Self) {
        LsmStore::flush_idle(total, delta)
    }
}

/// The `Always` half of a store whose columns, in the store's order, are `$t`.
#[doc(hidden)]
#[macro_export]
macro_rules! lsm_cond_always {
    ($t:ty) => {
        ::lsm::ascent_provider::LsmStore<
            $t,
            { $crate::index_engine::lsm_cond::PREFIXES },
            { ::lsm::lsm_tuple_words!($t, $crate::index_engine::lsm_cond::PREFIXES) },
        >
    };
}

// ---------------------------------------------------------------------------
// The BYODS provider macros, `#[ds(lsm_cond::locals)]` and `#[ds(lsm_cond::assign)]`: the
// `cond_trie` providers' types with the `Always` half in an `LsmStore`.
// ---------------------------------------------------------------------------

#[doc(hidden)]
#[macro_export]
macro_rules! lsm_cond_locals_rel_ind_common {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt) => {
        $crate::index_engine::cond_trie::locals::Store<
            $t0, $t1, $t2, $t3, $t4,
            $crate::lsm_cond_always!(($t0, $t1, $t2, $t3, $t4)),
        >
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt) => {
        $crate::index_engine::c_cond_trie::locals::Store<
            $t0, $t1, $t2, $t3, $t4,
            $crate::lsm_cond_always!(($t0, $t1, $t2, $t3, $t4)),
        >
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! lsm_cond_locals_rel_full_ind {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt, $key:ty, $val:ty) => {
        $crate::index_engine::cond_trie::locals::ToFull<
            $t0, $t1, $t2, $t3, $t4,
            $crate::lsm_cond_always!(($t0, $t1, $t2, $t3, $t4)),
        >
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt, $key:ty, $val:ty) => {
        $crate::index_engine::c_cond_trie::locals::ToFull<
            $t0, $t1, $t2, $t3, $t4,
            $crate::lsm_cond_always!(($t0, $t1, $t2, $t3, $t4)),
        >
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! lsm_cond_locals_rel_ind {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, $par:ident, $args:tt, [], $key:ty, $val:ty) => {
        $crate::lsm_cond_marker!(
            $par,
            locals,
            ToNone,
            ($t0, $t1, $t2, $t3, $t4),
            ($t0, $t1, $t2, $t3, $t4)
        )
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, $par:ident, $args:tt, [0, 1], $key:ty, $val:ty) => {
        $crate::lsm_cond_marker!(
            $par,
            locals,
            To01,
            ($t0, $t1, $t2, $t3, $t4),
            ($t0, $t1, $t2, $t3, $t4)
        )
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, $par:ident, $args:tt, [0, 1, 2], $key:ty, $val:ty) => {
        $crate::lsm_cond_marker!(
            $par,
            locals,
            To012,
            ($t0, $t1, $t2, $t3, $t4),
            ($t0, $t1, $t2, $t3, $t4)
        )
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! lsm_cond_assign_rel_ind_common {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt) => {
        $crate::index_engine::cond_trie::assign::Store<
            $t0, $t1, $t2, $t3, $t4,
            $crate::lsm_cond_always!(($t0, $t3, $t4, $t1, $t2)),
        >
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt) => {
        $crate::index_engine::c_cond_trie::assign::Store<
            $t0, $t1, $t2, $t3, $t4,
            $crate::lsm_cond_always!(($t0, $t3, $t4, $t1, $t2)),
        >
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! lsm_cond_assign_rel_full_ind {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, ser, $args:tt, $key:ty, $val:ty) => {
        $crate::index_engine::cond_trie::assign::ToFull<
            $t0, $t1, $t2, $t3, $t4,
            $crate::lsm_cond_always!(($t0, $t3, $t4, $t1, $t2)),
        >
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, par, $args:tt, $key:ty, $val:ty) => {
        $crate::index_engine::c_cond_trie::assign::ToFull<
            $t0, $t1, $t2, $t3, $t4,
            $crate::lsm_cond_always!(($t0, $t3, $t4, $t1, $t2)),
        >
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! lsm_cond_assign_rel_ind {
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, $par:ident, $args:tt, [], $key:ty, $val:ty) => {
        $crate::lsm_cond_marker!(
            $par,
            assign,
            ToNone,
            ($t0, $t1, $t2, $t3, $t4),
            ($t0, $t3, $t4, $t1, $t2)
        )
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, $par:ident, $args:tt, [0, 3], $key:ty, $val:ty) => {
        $crate::lsm_cond_marker!(
            $par,
            assign,
            To03,
            ($t0, $t1, $t2, $t3, $t4),
            ($t0, $t3, $t4, $t1, $t2)
        )
    };
    ($name:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty, $c:ty), $inds:tt, $par:ident, $args:tt, [0, 3, 4], $key:ty, $val:ty) => {
        $crate::lsm_cond_marker!(
            $par,
            assign,
            To034,
            ($t0, $t1, $t2, $t3, $t4),
            ($t0, $t3, $t4, $t1, $t2)
        )
    };
}

/// The index marker `$to` of the `$order` store (`locals` or `assign`), serial or concurrent by
/// `$par`, for the relation columns `($t0, ..., $t4)` whose store order is `$store`.
#[doc(hidden)]
#[macro_export]
macro_rules! lsm_cond_marker {
    (ser, $order:ident, $to:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty), $store:ty) => {
        $crate::index_engine::cond_trie::$order::$to<$t0, $t1, $t2, $t3, $t4, $crate::lsm_cond_always!($store)>
    };
    (par, $order:ident, $to:ident, ($t0:ty, $t1:ty, $t2:ty, $t3:ty, $t4:ty), $store:ty) => {
        $crate::index_engine::c_cond_trie::$order::$to<$t0, $t1, $t2, $t3, $t4, $crate::lsm_cond_always!($store)>
    };
}

/// `#[ds(lsm_cond::locals)]`: [`super::cond_trie::locals`] with its `Always` rows in an LSM store.
pub mod locals {
    pub use crate::cond_trie_rel as rel;
    pub use crate::cond_trie_rel_codegen as rel_codegen;
    pub use crate::lsm_cond_locals_rel_full_ind as rel_full_ind;
    pub use crate::lsm_cond_locals_rel_ind as rel_ind;
    pub use crate::lsm_cond_locals_rel_ind_common as rel_ind_common;
}

/// `#[ds(lsm_cond::assign)]`: [`super::cond_trie::assign`] with its `Always` rows in an LSM store.
pub mod assign {
    pub use crate::cond_trie_rel as rel;
    pub use crate::cond_trie_rel_codegen as rel_codegen;
    pub use crate::lsm_cond_assign_rel_full_ind as rel_full_ind;
    pub use crate::lsm_cond_assign_rel_ind as rel_ind;
    pub use crate::lsm_cond_assign_rel_ind_common as rel_ind_common;
}
