//! Root-path sets: the `Always` rows of one `locals` group `(f, v, p)` as one value.
//!
//! The rows of a group name the root paths `a.p4` its local path holds, and the copy and
//! concatenation rules move them a group at a time: a copy edge hands its source's whole set to
//! its destination, and a concatenation extends every member by the same `rest`. `locals_rp`
//! holds each group's set as a [`RootPathSet`], so those rules derive one value per edge instead
//! of one row per root path.
//!
//! A [`RootPathSet`] is a bitset over its function's root paths, numbered in the order the run
//! first meets them. The numbering lives in [`RootPaths`], the run's own table, which the rules
//! read through the `root_paths` relation; the bitset alone is enough to join and compare sets.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, RwLock};

use crate::facts::{FlowVariable, FunctionId, Path, Root};
use crate::index_engine::path_set::PathSet;

type Map<K, V> = hashbrown::HashMap<K, V, rustc_hash::FxBuildHasher>;

/// A set of one function's root paths: bit `i` is the function's `i`th root path in
/// [`RootPaths`]. Trailing zero words are trimmed, so equal sets are equal slices. Joined by
/// union.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub struct RootPathSet(Arc<[u64]>);

impl RootPathSet {
    fn from_bits(mut bits: Vec<u64>) -> Self {
        while bits.last() == Some(&0) {
            bits.pop();
        }
        RootPathSet(bits.into())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The number of root paths in the set.
    pub fn len(&self) -> usize {
        self.0.iter().map(|w| w.count_ones() as usize).sum()
    }

    pub(crate) fn is_subset(&self, other: &Self) -> bool {
        self.0.len() <= other.0.len() && self.0.iter().zip(other.0.iter()).all(|(x, y)| x & !y == 0)
    }

    fn members(&self) -> impl Iterator<Item = u32> + '_ {
        members_of(&self.0)
    }

    fn contains_index(&self, i: u32) -> bool {
        self.0
            .get((i / 64) as usize)
            .is_some_and(|w| w & (1 << (i % 64)) != 0)
    }

    /// The members of `self` not in `other`.
    pub(crate) fn without(&self, other: &Self) -> Self {
        if !self.0.iter().zip(other.0.iter()).any(|(x, y)| x & y != 0) {
            return self.clone();
        }
        RootPathSet::from_bits(
            self.0
                .iter()
                .enumerate()
                .map(|(i, w)| w & !other.0.get(i).copied().unwrap_or(0))
                .collect(),
        )
    }

    /// Unions `other` into `self`; whether that grew it.
    pub(crate) fn join_mut(&mut self, other: &Self) -> bool {
        if other.is_subset(self) {
            return false;
        }
        if self.is_subset(other) {
            *self = other.clone();
            return true;
        }
        let (long, short) = if self.0.len() >= other.0.len() {
            (&self.0, &other.0)
        } else {
            (&other.0, &self.0)
        };
        let mut bits = long.to_vec();
        for (x, y) in bits.iter_mut().zip(short.iter()) {
            *x |= y;
        }
        self.0 = bits.into();
        true
    }
}

impl std::fmt::Debug for RootPathSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.members()).finish()
    }
}

/// One function's root paths, numbered.
#[derive(Default)]
struct FnRootPaths {
    index: Map<(Root, Path), u32>,
    paths: Vec<(Root, Path)>,
}

impl FnRootPaths {
    fn number(&mut self, rp: (Root, Path)) -> u32 {
        let next = self.paths.len() as u32;
        *self.index.entry(rp).or_insert_with(|| {
            self.paths.push(rp);
            next
        })
    }

    fn decode(&self, bits: &[u64], out: &mut Vec<(Root, Path)>) {
        out.extend(members_of(bits).map(|i| self.paths[i as usize]));
    }
}

/// The bits set in `bits`, in order.
fn members_of(bits: &[u64]) -> impl Iterator<Item = u32> + '_ {
    bits.iter().enumerate().flat_map(|(w, &word)| {
        let mut x = word;
        std::iter::from_fn(move || {
            (x != 0).then(|| {
                let b = x.trailing_zeros();
                x &= x - 1;
                w as u32 * 64 + b
            })
        })
    })
}

/// The key of a memoised [`RootPaths::extend`].
type ExtendKey = (FunctionId, RootPathSet, Option<i64>, Path);

/// The functions whose root paths hash to one shard, with their memoised extensions.
#[derive(Default)]
struct FnShard {
    functions: Map<FunctionId, FnRootPaths>,
    extended: Map<ExtendKey, RootPathSet>,
}

const SHARDS: usize = 64;

/// A run's root-path numbering and the memo of [`Self::extend`]. Sharded by function, so the parallel engine's
/// threads rarely wait on one another.
pub struct RootPaths {
    functions: Box<[RwLock<FnShard>]>,
    extends: AtomicU64,
    extend_misses: AtomicU64,
}

impl Default for RootPaths {
    fn default() -> Self {
        RootPaths {
            functions: (0..SHARDS).map(|_| RwLock::default()).collect(),
            extends: AtomicU64::new(0),
            extend_misses: AtomicU64::new(0),
        }
    }
}

fn shard_of<K: std::hash::Hash>(k: &K) -> usize {
    use std::hash::BuildHasher;
    rustc_hash::FxBuildHasher.hash_one(k) as usize % SHARDS
}

impl RootPaths {
    fn shard(&self, f: FunctionId) -> &RwLock<FnShard> {
        &self.functions[shard_of(&f)]
    }

    /// The members of `s`, a set of `f`'s.
    pub fn paths(&self, f: FunctionId, s: &RootPathSet) -> Vec<(Root, Path)> {
        let mut out = Vec::new();
        if !s.is_empty() {
            self.shard(f).read().unwrap().functions[&f].decode(&s.0, &mut out);
        }
        out
    }

    /// Whether `a.p4` is in `s`, a set of `f`'s.
    pub fn contains(&self, f: FunctionId, s: &RootPathSet, a: Root, p4: Path) -> bool {
        let shard = self.shard(f).read().unwrap();
        shard
            .functions
            .get(&f)
            .and_then(|fp| fp.index.get(&(a, p4)))
            .is_some_and(|&i| s.contains_index(i))
    }

    /// `{a.p4}`, in `f`.
    pub fn single(&self, f: FunctionId, a: Root, p4: Path) -> RootPathSet {
        let i = self
            .shard(f)
            .write()
            .unwrap()
            .functions
            .entry(f)
            .or_default()
            .number((a, p4));
        let mut bits = vec![0; i as usize / 64 + 1];
        bits[i as usize / 64] = 1 << (i % 64);
        RootPathSet(bits.into())
    }

    /// `{a.(p4·[adj]·rest) | a.p4 in s}`, less the paths outside `ps`: the set an edge reading
    /// `rest` beyond the group's path gives its destination. Memoised per `(f, s, adj, rest)`.
    pub fn extend(
        &self,
        f: FunctionId,
        s: &RootPathSet,
        ps: &PathSet,
        adj: Option<i64>,
        rest: &Path,
    ) -> RootPathSet {
        self.extends.fetch_add(1, Relaxed);
        if s.is_empty() {
            return RootPathSet::default();
        }
        let key = (f, s.clone(), adj, *rest);
        let shard = self.shard(f);
        let mut members = Vec::new();
        {
            let shard = shard.read().unwrap();
            if let Some(m) = shard.extended.get(&key) {
                return m.clone();
            }
            shard.functions[&f].decode(&s.0, &mut members);
        }
        self.extend_misses.fetch_add(1, Relaxed);
        let extended: Vec<_> = members
            .into_iter()
            .filter_map(|(a, p4)| Some((a, ps.concat(&p4, adj, rest)?)))
            .collect();
        let mut shard = shard.write().unwrap();
        let fp = shard
            .functions
            .get_mut(&f)
            .expect("a set's function is numbered");
        let mut bits = Vec::new();
        for rp in extended {
            let i = fp.number(rp) as usize;
            if bits.len() <= i / 64 {
                bits.resize(i / 64 + 1, 0);
            }
            bits[i / 64] |= 1 << (i % 64);
        }
        let m = RootPathSet::from_bits(bits);
        shard.extended.insert(key, m.clone());
        m
    }

    /// The root paths numbered, over every function.
    pub fn len(&self) -> usize {
        self.functions
            .iter()
            .map(|s| {
                s.read()
                    .unwrap()
                    .functions
                    .values()
                    .map(|fp| fp.paths.len())
                    .sum::<usize>()
            })
            .sum()
    }

    /// Counts for the debug log.
    pub fn stats(&self) -> String {
        let (mut functions, mut paths, mut largest, mut memo) = (0, 0, 0, 0);
        for shard in &self.functions {
            let shard = shard.read().unwrap();
            functions += shard.functions.len();
            memo += shard.extended.len();
            for fp in shard.functions.values() {
                paths += fp.paths.len();
                largest = largest.max(fp.paths.len());
            }
        }
        format!(
            "root paths: {paths} in {functions} functions (largest {largest}); extensions {} \
             ({} computed, {memo} memoised)",
            self.extends.load(Relaxed),
            self.extend_misses.load(Relaxed),
        )
    }
}

/// The run's [`RootPaths`], as the one row of the `root_paths` relation. Two are equal only if
/// they are the same table.
#[derive(Clone, Default)]
pub struct RootPathsRef(pub Arc<RootPaths>);

impl PartialEq for RootPathsRef {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for RootPathsRef {}

impl std::hash::Hash for RootPathsRef {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state)
    }
}

impl std::fmt::Debug for RootPathsRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RootPaths")
    }
}

impl std::ops::Deref for RootPathsRef {
    type Target = RootPaths;
    fn deref(&self) -> &RootPaths {
        &self.0
    }
}

/// Whether every group of `v` is flattened into `locals`: a formal, the return or a global, whose
/// rows the summary rules read, or a call argument, whose rows the critical-path and deep-read
/// rules read. The
/// other groups are flattened only where `locals_read` says a rule reads them.
pub fn flattened_whole(v: &FlowVariable) -> bool {
    v.as_root().is_some() || v.is_global() || v.is_call_arg()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn set(members: &[u32]) -> RootPathSet {
        let mut bits = Vec::new();
        for &i in members {
            let w = i as usize / 64;
            if bits.len() <= w {
                bits.resize(w + 1, 0);
            }
            bits[w] |= 1 << (i % 64);
        }
        RootPathSet::from_bits(bits)
    }

    #[test]
    fn join_is_union_and_reports_growth() {
        let mut a = set(&[1, 70]);
        assert!(!a.join_mut(&set(&[70])));
        assert!(!a.join_mut(&RootPathSet::default()));
        assert!(a.join_mut(&set(&[2, 200])));
        assert_eq!(a, set(&[1, 2, 70, 200]));
        assert_eq!(a.len(), 4);
        assert_eq!(a.members().collect::<Vec<_>>(), [1, 2, 70, 200]);
    }

    #[test]
    fn without_drops_the_shared_members() {
        assert_eq!(set(&[1, 70, 200]).without(&set(&[70, 200, 300])), set(&[1]));
        assert_eq!(set(&[1, 70]).without(&set(&[2])), set(&[1, 70]));
        assert!(set(&[1]).without(&set(&[1, 2])).is_empty());
        assert!(set(&[1]).is_subset(&set(&[1, 130])));
        assert!(!set(&[1, 130]).is_subset(&set(&[1])));
    }
}
