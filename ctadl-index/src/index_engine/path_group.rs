//! Everything known about one variable of one function, keyed by path.
//!
//! The BYODS stores ([`super::locals_trie`], [`super::c_locals_trie`], and the `Always` rows of
//! [`super::cond_trie`] and [`super::c_cond_trie`]) keep one *group* per `(function, variable)`.
//! For `locals` the group is what reaches that variable: each leaf is a path `p` of the
//! variable together with the formal `a.p4` that reaches `v.p`. For `assign_like` the group is the edges read from that variable: each leaf is a source path `p` together with the
//! destination vertex `v1.p1` that `v1.p1 = v.p` writes. In both, the path is the first
//! component of the leaf, and the local propagation rules probe it exactly: "which formals
//! reach `v.p`", "which edges read `v.p`".
//! So a group has to answer "the leaves at path `p`" without walking every leaf it holds.
//!
//! A [`HybridSet`] over the whole leaf cannot do that: it is keyed on the full tuple, so the
//! only way to find one path's leaves is a scan, and the scan is O(group). On the groups that
//! matter that is catastrophic — a dense binary function puts tens of thousands of leaves under
//! one variable (a call argument of a summary-instantiated call, or a formal that everything
//! reaches), and every exact probe would pay for all of them.
//!
//! So a group has three regimes, switched inside this one type:
//!
//! - **One.** Exactly one leaf, held inline in the group. That is the overwhelmingly common
//!   case (67 to 100% of groups hold exactly one leaf), so most groups allocate nothing, and a
//!   probe of one compares the leaf where the group already is instead of following a pointer.
//! - **Flat.** At most [`SMALL_THRESHOLD`] leaves, held in one [`HybridSet`] over the full leaf,
//!   which keeps the group to one allocation. An exact probe scans, which at this size is
//!   cheaper than a second hash lookup.
//! - **By path.** Above the threshold the leaves move into a map from path to a [`HybridSet`] of
//!   the remaining columns. An exact probe is now one hash lookup, and the leaves shrink by the
//!   width of the path they no longer repeat.
//!
//! The switches are one-way and happen on the insert that would take a group past its regime:
//! the second leaf, and the one past the threshold. Nothing outside this module sees the regime:
//! iteration yields `(&P, &A, &B)` whichever way the group is stored.

use std::hash::Hash;

use super::hybrid_set::{HybridSet, IntoIter as SetIntoIter, Iter as SetIter, SMALL_THRESHOLD};
use super::locals_trie::hb_bytes;

type Map<K, V> = hashbrown::HashMap<K, V, rustc_hash::FxBuildHasher>;
type Set<T> = HybridSet<T>;

/// The leaves of one group, keyed by their path `P`. See the module docs.
pub struct PathGroup<P, A, B> {
    inner: Inner<P, A, B>,
}

enum Inner<P, A, B> {
    One((P, A, B)),
    /// Empty only before the first insert.
    Flat(Set<(P, A, B)>),
    ByPath {
        map: Map<P, Set<(A, B)>>,
        len: usize,
    },
}

impl<P, A, B> Default for PathGroup<P, A, B>
where
    P: Clone + Eq + Hash,
    A: Clone + Eq + Hash,
    B: Clone + Eq + Hash,
{
    fn default() -> Self {
        Self::new()
    }
}

impl<P, A, B> Clone for PathGroup<P, A, B>
where
    P: Clone + Eq + Hash,
    A: Clone + Eq + Hash,
    B: Clone + Eq + Hash,
{
    fn clone(&self) -> Self {
        let inner = match &self.inner {
            Inner::One(leaf) => Inner::One(leaf.clone()),
            Inner::Flat(set) => Inner::Flat(set.clone()),
            Inner::ByPath { map, len } => Inner::ByPath {
                map: map.clone(),
                len: *len,
            },
        };
        Self { inner }
    }
}

impl<P, A, B> PathGroup<P, A, B>
where
    P: Clone + Eq + Hash,
    A: Clone + Eq + Hash,
    B: Clone + Eq + Hash,
{
    /// An empty group. Does not allocate.
    pub fn new() -> Self {
        Self {
            inner: Inner::Flat(Set::new()),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        match &self.inner {
            Inner::One(_) => 1,
            Inner::Flat(set) => set.len(),
            Inner::ByPath { len, .. } => *len,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// True once the group has switched to the by-path regime.
    #[inline]
    pub fn is_large(&self) -> bool {
        matches!(self.inner, Inner::ByPath { .. })
    }

    /// Number of distinct paths in the group. O(group) in the flat regime.
    pub fn num_paths(&self) -> usize {
        match &self.inner {
            Inner::One(_) => 1,
            Inner::Flat(set) => {
                let mut seen: Vec<&P> = Vec::with_capacity(set.len());
                for (p, _, _) in set.iter() {
                    if !seen.contains(&p) {
                        seen.push(p);
                    }
                }
                seen.len()
            }
            Inner::ByPath { map, .. } => map.len(),
        }
    }

    /// Heap bytes the group holds, load-factor slack included.
    pub fn heap_bytes(&self) -> usize {
        match &self.inner {
            Inner::One(_) => 0,
            Inner::Flat(set) => set.heap_bytes(),
            Inner::ByPath { map, .. } => {
                hb_bytes(map.capacity(), std::mem::size_of::<(P, Set<(A, B)>)>())
                    + map.values().map(Set::heap_bytes).sum::<usize>()
            }
        }
    }

    #[inline]
    pub fn contains(&self, p: &P, a: &A, b: &B) -> bool {
        match &self.inner {
            Inner::One((pp, aa, bb)) => pp == p && aa == a && bb == b,
            Inner::Flat(set) => set.contains(&(p.clone(), a.clone(), b.clone())),
            Inner::ByPath { map, .. } => map
                .get(p)
                .is_some_and(|set| set.contains(&(a.clone(), b.clone()))),
        }
    }

    /// Inserts a leaf. Returns true if it was new to the group.
    pub fn insert(&mut self, leaf: (P, A, B)) -> bool {
        match &mut self.inner {
            Inner::One(one) => {
                if *one == leaf {
                    return false;
                }
            }
            Inner::Flat(set) => {
                if set.is_empty() {
                    self.inner = Inner::One(leaf);
                    return true;
                }
                if set.len() < SMALL_THRESHOLD {
                    return set.insert(leaf);
                }
                // The insert that would take a flat group past the threshold promotes it. A
                // duplicate at exactly the threshold promotes a little early, which is harmless.
                self.promote();
                return self.insert(leaf);
            }
            Inner::ByPath { map, len } => {
                let (p, a, b) = leaf;
                let added = map.entry(p).or_default().insert((a, b));
                if added {
                    *len += 1;
                }
                return added;
            }
        }
        // A second leaf moves the group into a set sized for both, the size growing a set one
        // leaf at a time reaches.
        let Inner::One(one) =
            std::mem::replace(&mut self.inner, Inner::Flat(Set::with_capacity(2)))
        else {
            unreachable!()
        };
        let Inner::Flat(set) = &mut self.inner else {
            unreachable!()
        };
        set.insert(one);
        set.insert(leaf);
        true
    }

    fn promote(&mut self) {
        let old = std::mem::replace(
            &mut self.inner,
            Inner::ByPath {
                map: Map::default(),
                len: 0,
            },
        );
        let Inner::Flat(set) = old else {
            unreachable!("promote() called on a group that is not flat")
        };
        let Inner::ByPath { map, len } = &mut self.inner else {
            unreachable!()
        };
        for (p, a, b) in set {
            if map.entry(p).or_default().insert((a, b)) {
                *len += 1;
            }
        }
    }

    /// Takes the union with `other`, returning how many leaves were new. Costs O(|other|).
    pub fn merge(&mut self, mut other: Self) -> usize {
        if other.is_empty() {
            return 0;
        }
        if self.is_empty() {
            let n = other.len();
            *self = other;
            return n;
        }
        if matches!(self.inner, Inner::One(_)) && !matches!(other.inner, Inner::One(_)) {
            // Insert this group's one leaf into the other, rather than every leaf of the other
            // into this one. The union gained `other`'s leaves less the one it may share.
            std::mem::swap(self, &mut other);
            let Inner::One(leaf) = other.inner else {
                unreachable!()
            };
            let theirs = self.len();
            return theirs - usize::from(!self.insert(leaf));
        }
        let incoming = other.len();
        match (&mut self.inner, &mut other.inner) {
            (Inner::Flat(set), _) if set.len() + incoming <= SMALL_THRESHOLD => {
                // Grow once to the size the inserts below would grow to one doubling at a time.
                // That is exact when the two share no leaf, as the delta->total merge's never
                // do, and the union stays flat either way.
                set.reserve(incoming);
            }
            (Inner::ByPath { map, len }, Inner::ByPath { map: theirs, .. }) => {
                // Path by path: a path new to this group takes the other's set whole.
                let before = *len;
                for (p, set) in theirs.drain() {
                    match map.entry(p) {
                        hashbrown::hash_map::Entry::Occupied(mut e) => {
                            *len += e.get_mut().merge(set)
                        }
                        hashbrown::hash_map::Entry::Vacant(e) => {
                            *len += set.len();
                            e.insert(set);
                        }
                    }
                }
                return *len - before;
            }
            _ => {}
        }
        let mut added = 0;
        for leaf in other {
            if self.insert(leaf) {
                added += 1;
            }
        }
        added
    }

    /// Every leaf, as `(&path, &a, &b)`.
    #[inline]
    pub fn iter(&self) -> Iter<'_, P, A, B> {
        match &self.inner {
            Inner::One(leaf) => Iter::One(Some(leaf)),
            Inner::Flat(set) => Iter::Flat(set.iter()),
            Inner::ByPath { map, .. } => Iter::ByPath {
                outer: map.iter(),
                cur: None,
            },
        }
    }

    /// The leaves at exactly path `p`, or `None` if there are none. In the flat regime this is
    /// one scan of at most [`SMALL_THRESHOLD`] leaves; in the by-path regime it is one hash
    /// lookup.
    #[inline]
    pub fn get(&self, p: &P) -> Option<Get<'_, P, A, B>> {
        match &self.inner {
            Inner::One((pp, a, b)) => (pp == p).then_some(Get::One(Some((a, b)))),
            Inner::Flat(set) => {
                if !set.iter().any(|(pp, _, _)| pp == p) {
                    return None;
                }
                Some(Get::Flat {
                    it: set.iter(),
                    p: p.clone(),
                })
            }
            Inner::ByPath { map, .. } => map.get(p).map(|set| Get::ByPath(set.iter())),
        }
    }

    /// Each distinct path with its leaves, as [`Self::get`] gives them. Allocates nothing: in
    /// the flat regime a path is yielded at its first leaf, found by rescanning the leaves
    /// before it, so a group of `n` leaves costs O(n²) comparisons with `n` at most
    /// [`SMALL_THRESHOLD`].
    #[inline]
    pub fn paths(&self) -> Paths<'_, P, A, B> {
        match &self.inner {
            Inner::One(leaf) => Paths::One(Some(leaf)),
            Inner::Flat(set) => Paths::Flat {
                start: set.iter(),
                it: set.iter(),
                seen: 0,
            },
            Inner::ByPath { map, .. } => Paths::ByPath(map.iter()),
        }
    }
}

/// Iterator over a group's distinct paths. See [`PathGroup::paths`].
pub enum Paths<'a, P, A, B> {
    One(Option<&'a (P, A, B)>),
    Flat {
        start: SetIter<'a, (P, A, B), SMALL_THRESHOLD>,
        it: SetIter<'a, (P, A, B), SMALL_THRESHOLD>,
        seen: usize,
    },
    ByPath(hashbrown::hash_map::Iter<'a, P, Set<(A, B)>>),
}

impl<'a, P, A, B> Iterator for Paths<'a, P, A, B>
where
    P: Clone + Eq + Hash,
    A: Clone + Eq + Hash,
    B: Clone + Eq + Hash,
{
    type Item = (&'a P, Get<'a, P, A, B>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Paths::One(leaf) => leaf.take().map(|(p, a, b)| (p, Get::One(Some((a, b))))),
            Paths::Flat { start, it, seen } => loop {
                let (p, _, _) = it.next()?;
                let before = *seen;
                *seen += 1;
                if !start.clone().take(before).any(|(pp, _, _)| pp == p) {
                    return Some((
                        p,
                        Get::Flat {
                            it: start.clone(),
                            p: p.clone(),
                        },
                    ));
                }
            },
            Paths::ByPath(it) => it.next().map(|(p, set)| (p, Get::ByPath(set.iter()))),
        }
    }
}

impl<P, A, B> IntoIterator for PathGroup<P, A, B>
where
    P: Clone + Eq + Hash,
    A: Clone + Eq + Hash,
    B: Clone + Eq + Hash,
{
    type Item = (P, A, B);
    type IntoIter = IntoIter<P, A, B>;
    fn into_iter(self) -> IntoIter<P, A, B> {
        match self.inner {
            Inner::One(leaf) => IntoIter::One(Some(leaf)),
            Inner::Flat(set) => IntoIter::Flat(set.into_iter()),
            Inner::ByPath { map, .. } => IntoIter::ByPath {
                outer: map.into_iter(),
                cur: None,
            },
        }
    }
}

/// Owning iterator over a group's leaves.
pub enum IntoIter<P, A, B> {
    One(Option<(P, A, B)>),
    Flat(SetIntoIter<(P, A, B), SMALL_THRESHOLD>),
    ByPath {
        outer: hashbrown::hash_map::IntoIter<P, Set<(A, B)>>,
        cur: Option<(P, SetIntoIter<(A, B), SMALL_THRESHOLD>)>,
    },
}

impl<P, A, B> Iterator for IntoIter<P, A, B>
where
    P: Clone + Eq + Hash,
    A: Clone + Eq + Hash,
    B: Clone + Eq + Hash,
{
    type Item = (P, A, B);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            IntoIter::One(leaf) => leaf.take(),
            IntoIter::Flat(it) => it.next(),
            IntoIter::ByPath { outer, cur } => loop {
                if let Some((p, it)) = cur {
                    if let Some((a, b)) = it.next() {
                        return Some((p.clone(), a, b));
                    }
                    *cur = None;
                }
                let (p, set) = outer.next()?;
                *cur = Some((p, set.into_iter()));
            },
        }
    }
}

/// Borrowing iterator over a group's leaves.
pub enum Iter<'a, P, A, B> {
    One(Option<&'a (P, A, B)>),
    Flat(SetIter<'a, (P, A, B), SMALL_THRESHOLD>),
    ByPath {
        outer: hashbrown::hash_map::Iter<'a, P, Set<(A, B)>>,
        cur: Option<(&'a P, SetIter<'a, (A, B), SMALL_THRESHOLD>)>,
    },
}

impl<'a, P, A, B> Iterator for Iter<'a, P, A, B>
where
    P: Clone + Eq + Hash,
    A: Clone + Eq + Hash,
    B: Clone + Eq + Hash,
{
    type Item = (&'a P, &'a A, &'a B);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Iter::One(leaf) => leaf.take().map(|(p, a, b)| (p, a, b)),
            Iter::Flat(it) => it.next().map(|(p, a, b)| (p, a, b)),
            Iter::ByPath { outer, cur } => loop {
                if let Some((p, it)) = cur {
                    if let Some((a, b)) = it.next() {
                        return Some((p, a, b));
                    }
                    *cur = None;
                }
                let (p, set) = outer.next()?;
                *cur = Some((p, set.iter()));
            },
        }
    }
}

impl<P, A, B> Clone for Iter<'_, P, A, B>
where
    P: Clone + Eq + Hash,
    A: Clone + Eq + Hash,
    B: Clone + Eq + Hash,
{
    fn clone(&self) -> Self {
        match self {
            Iter::One(leaf) => Iter::One(*leaf),
            Iter::Flat(it) => Iter::Flat(it.clone()),
            Iter::ByPath { outer, cur } => Iter::ByPath {
                outer: outer.clone(),
                cur: cur.as_ref().map(|(p, it)| (*p, it.clone())),
            },
        }
    }
}

/// The leaves at one path, as `(&a, &b)`.
pub enum Get<'a, P, A, B> {
    One(Option<(&'a A, &'a B)>),
    Flat {
        it: SetIter<'a, (P, A, B), SMALL_THRESHOLD>,
        p: P,
    },
    ByPath(SetIter<'a, (A, B), SMALL_THRESHOLD>),
}

impl<'a, P, A, B> Iterator for Get<'a, P, A, B>
where
    P: Clone + Eq + Hash,
    A: Clone + Eq + Hash,
    B: Clone + Eq + Hash,
{
    type Item = (&'a A, &'a B);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Get::One(leaf) => leaf.take(),
            Get::Flat { it, p } => loop {
                let (pp, a, b) = it.next()?;
                if pp == p {
                    return Some((a, b));
                }
            },
            Get::ByPath(it) => it.next().map(|(a, b)| (a, b)),
        }
    }
}

impl<P, A, B> Clone for Get<'_, P, A, B>
where
    P: Clone + Eq + Hash,
    A: Clone + Eq + Hash,
    B: Clone + Eq + Hash,
{
    fn clone(&self) -> Self {
        match self {
            Get::One(leaf) => Get::One(*leaf),
            Get::Flat { it, p } => Get::Flat {
                it: it.clone(),
                p: p.clone(),
            },
            Get::ByPath(it) => Get::ByPath(it.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regimes_agree() {
        let mut g: PathGroup<u32, u16, u64> = PathGroup::new();
        assert!(g.get(&1).is_none());
        for i in 0..200u32 {
            assert!(g.insert((i % 7, (i % 3) as u16, i as u64)));
            assert!(!g.insert((i % 7, (i % 3) as u16, i as u64)));
        }
        assert_eq!(g.len(), 200);
        assert!(g.is_large());
        assert_eq!(g.num_paths(), 7);
        assert_eq!(g.iter().count(), 200);
        let at3: Vec<_> = g.get(&3).unwrap().collect();
        assert_eq!(at3.len(), 200 / 7 + usize::from(3 < 200 % 7));
        assert!(at3.iter().all(|(_, b)| **b % 7 == 3));
        assert!(g.get(&9).is_none());
        assert!(g.contains(&3, &0, &3));
        assert!(!g.contains(&3, &1, &3));

        let mut small: PathGroup<u32, u16, u64> = PathGroup::new();
        for i in 0..10u32 {
            small.insert((i % 2, 0, i as u64));
        }
        assert!(!small.is_large());
        assert_eq!(small.get(&1).unwrap().count(), 5);
        assert!(small.get(&2).is_none());

        // Only `(0, 0, 0)` is shared between the two groups.
        assert_eq!(g.merge(small), 9);
        let mut other: PathGroup<u32, u16, u64> = PathGroup::new();
        other.insert((100, 100, 100));
        assert_eq!(g.merge(other), 1);
        assert_eq!(g.len(), 210);
        assert_eq!(g.into_iter().count(), 210);
    }
}

#[cfg(test)]
mod one_tests {
    use super::*;

    fn group(leaves: &[(u32, u16, u64)]) -> PathGroup<u32, u16, u64> {
        let mut g = PathGroup::new();
        for &l in leaves {
            g.insert(l);
        }
        g
    }

    #[test]
    fn one_leaf_is_inline() {
        let mut g = group(&[(1, 2, 3)]);
        assert!(matches!(g.inner, Inner::One(_)));
        assert_eq!(g.heap_bytes(), 0);
        assert!(g.contains(&1, &2, &3));
        assert!(!g.contains(&1, &2, &4));
        assert!(g.get(&2).is_none());
        assert_eq!(g.get(&1).unwrap().collect::<Vec<_>>(), vec![(&2, &3)]);
        assert_eq!(g.paths().count(), 1);
        assert!(!g.insert((1, 2, 3)));
        assert!(g.insert((1, 2, 4)));
        assert!(matches!(g.inner, Inner::Flat(_)));
        assert_eq!(g.len(), 2);
        assert_eq!(g.get(&1).unwrap().count(), 2);
    }

    #[test]
    fn merge_counts_new_leaves() {
        let one = [(1, 0, 1)];
        let two = [(1, 0, 1), (2, 0, 2)];
        let other_two = [(3, 0, 3), (4, 0, 4)];
        for (a, b, added, len) in [
            (&one[..], &one[..], 0, 1),
            (&one[..], &[(5, 0, 5)][..], 1, 2),
            (&one[..], &two[..], 1, 2),
            (&one[..], &other_two[..], 2, 3),
            (&two[..], &one[..], 0, 2),
            (&two[..], &other_two[..], 2, 4),
            (&[][..], &one[..], 1, 1),
        ] {
            let mut g = group(a);
            assert_eq!(g.merge(group(b)), added, "{a:?} + {b:?}");
            assert_eq!(g.len(), len, "{a:?} + {b:?}");
            let got: std::collections::HashSet<_> =
                g.iter().map(|(p, x, y)| (*p, *x, *y)).collect();
            let want: std::collections::HashSet<_> = a.iter().chain(b).copied().collect();
            assert_eq!(got, want, "{a:?} + {b:?}");
        }
    }
}

#[cfg(test)]
mod model_tests {
    use super::*;
    use std::collections::HashSet;

    /// A cheap deterministic generator, so the test needs no dependency.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }
    }

    /// Random inserts, merges and probes against a plain set, across both regimes.
    #[test]
    fn agrees_with_a_set_model() {
        let mut rng = Lcg(7);
        for round in 0..200 {
            let paths = 1 + (rng.next() % 40) as u32;
            let mut g: PathGroup<u32, u16, u64> = PathGroup::new();
            let mut model: HashSet<(u32, u16, u64)> = HashSet::new();
            let mut other: PathGroup<u32, u16, u64> = PathGroup::new();
            let mut other_model: HashSet<(u32, u16, u64)> = HashSet::new();
            let n = (rng.next() % 300) as usize;
            for _ in 0..n {
                let leaf = (
                    (rng.next() % paths as u64) as u32,
                    (rng.next() % 5) as u16,
                    rng.next() % 50,
                );
                if rng.next().is_multiple_of(3) {
                    assert_eq!(
                        other.insert(leaf),
                        other_model.insert(leaf),
                        "round {round}"
                    );
                } else {
                    assert_eq!(g.insert(leaf), model.insert(leaf), "round {round}");
                }
                assert_eq!(g.len(), model.len());
                let probe = (
                    (rng.next() % paths as u64) as u32,
                    (rng.next() % 5) as u16,
                    rng.next() % 50,
                );
                assert_eq!(
                    g.contains(&probe.0, &probe.1, &probe.2),
                    model.contains(&probe)
                );
            }
            let before = model.len();
            let added = g.merge(other);
            model.extend(other_model.iter().copied());
            assert_eq!(added, model.len() - before, "round {round}");
            assert_eq!(g.len(), model.len());
            let all: HashSet<_> = g.iter().map(|(p, a, b)| (*p, *a, *b)).collect();
            assert_eq!(all, model, "round {round}");
            for p in 0..paths {
                let expect: HashSet<_> = model
                    .iter()
                    .filter(|l| l.0 == p)
                    .map(|l| (l.1, l.2))
                    .collect();
                let got: HashSet<_> = g
                    .get(&p)
                    .into_iter()
                    .flatten()
                    .map(|(a, b)| (*a, *b))
                    .collect();
                assert_eq!(got, expect, "round {round} path {p}");
                assert_eq!(g.get(&p).is_some(), !expect.is_empty());
            }
            assert_eq!(
                g.num_paths(),
                model.iter().map(|l| l.0).collect::<HashSet<_>>().len()
            );
            // `paths` yields each path once, with exactly its leaves.
            let mut by_path: Vec<(u32, u16, u64)> = Vec::new();
            let mut seen = HashSet::new();
            for (p, leaves) in g.paths() {
                assert!(seen.insert(*p), "round {round}: path {p} twice");
                by_path.extend(leaves.map(|(a, b)| (*p, *a, *b)));
            }
            assert_eq!(seen.len(), g.num_paths());
            assert_eq!(by_path.len(), model.len());
            assert_eq!(by_path.into_iter().collect::<HashSet<_>>(), model);
            let owned: HashSet<_> = g.into_iter().collect();
            assert_eq!(owned, model);
        }
    }
}
