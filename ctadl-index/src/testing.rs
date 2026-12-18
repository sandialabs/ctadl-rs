//! Property-test strategies that more than one of this crate's property modules uses, beside
//! ctadl-ir's case counts, own-process runner and segment-list strategies, re-exported here.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

use proptest::prelude::*;
use proptest::sample::{select, subsequence};

#[allow(unused_imports, reason = "the property modules import these from here")]
pub(crate) use ctadl_ir::testing::{
    config, field_name, in_own_process, normal_segments, offset, scale, segments,
};

use crate::facts::{CallTargetObject, CallTargetObjectKind, FormalIndex, FunctionId, Path};
use crate::index_engine::{Cond, Decision, DecisionId, DecisionSet};

/// Access paths built from [`segments`], so normal; shrinks through the segment list.
pub(crate) fn facts_path() -> impl Strategy<Value = Path> {
    segments().prop_map(Path::from_accesses)
}

/// `n` field names that no earlier draw in this process made, in a permuted order: interning
/// them in the order given interns each for the first time, in an order unrelated to their
/// content. Interned values keep their ids for the life of the process, so this is how a test
/// varies intern order. Every draw, shrinks included, takes a new prefix.
pub(crate) fn fresh_names(n: usize) -> impl Strategy<Value = Vec<String>> {
    static PREFIX: AtomicU64 = AtomicU64::new(0);
    Just((0..n).collect::<Vec<_>>())
        .prop_shuffle()
        .prop_map(|order| {
            let prefix = PREFIX.fetch_add(1, Ordering::Relaxed);
            order
                .into_iter()
                .map(|i| format!("fresh{prefix}/{i}"))
                .collect()
        })
}

/// A set's members as indices into its [`DecisionPool`]; `None` is ⊤.
pub(crate) type Members = Option<BTreeSet<usize>>;

/// One case's decisions, minted, and the kind of set built from them: one index run uses one
/// kind.
#[derive(Debug, Clone)]
pub(crate) struct DecisionPool {
    pub(crate) collapse: bool,
    /// Distinct, 1..=8 of them.
    pub(crate) ids: Vec<DecisionId>,
}

impl DecisionPool {
    /// ⊤ of the pool's kind.
    pub(crate) fn top(&self) -> DecisionSet {
        if self.collapse {
            DecisionSet::top()
        } else {
            DecisionSet::top_exact()
        }
    }
}

fn call_target() -> impl Strategy<Value = CallTargetObject> {
    let name = || select(vec!["A", "B", "C"]);
    prop_oneof![
        name().prop_map(|n| CallTargetObjectKind::Symbol(n.into())),
        (0u32..4).prop_map(|i| CallTargetObjectKind::FunctionId(FunctionId::new(i))),
        name().prop_map(|n| CallTargetObjectKind::LuaClass(n.into())),
        name().prop_map(|n| CallTargetObjectKind::CilClass(n.into())),
    ]
    .prop_map(CallTargetObject::from)
}

fn decision() -> impl Strategy<Value = Decision> {
    (-2i16..4, facts_path(), call_target()).prop_map(|(formal, path, target)| Decision {
        formal: FormalIndex::new(formal),
        path,
        target,
    })
}

/// A kind, exact or collapsing, and 1..=8 distinct decisions minted with [`DecisionId::of`].
/// Shrinks toward a smaller pool.
pub(crate) fn decision_pool() -> impl Strategy<Value = DecisionPool> {
    (any::<bool>(), prop::collection::vec(decision(), 1..=8)).prop_map(|(collapse, decisions)| {
        let mut ids: Vec<DecisionId> = Vec::new();
        for id in decisions.into_iter().map(DecisionId::of) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        DecisionPool { collapse, ids }
    })
}

/// A set of the pool's kind with the members drawn for it: ⊤ (10%), else the union of the
/// singletons of a subset of the pool. A collapsing union of two or more decisions is ⊤, so
/// for a collapsing pool the drawn members are what was joined, not the set's own. Shrinks
/// toward fewer members.
pub(crate) fn decision_set(
    pool: &DecisionPool,
) -> impl Strategy<Value = (Members, DecisionSet)> + use<> {
    let pool = pool.clone();
    let indices: Vec<usize> = (0..pool.ids.len()).collect();
    let len = indices.len();
    prop_oneof![
        1 => Just((None, pool.top())),
        9 => subsequence(indices, 0..=len).prop_map(move |members| {
            let set = members.iter().fold(DecisionSet::empty(), |set, &i| {
                set.union(pool.ids[i].singleton(pool.collapse))
            });
            (Some(members.into_iter().collect()), set)
        }),
    ]
}

/// A condition over the pool: `Always` (20%), drawn as `None`, else [`Cond::under`] a
/// [`decision_set`], drawn with its members.
pub(crate) fn cond(pool: &DecisionPool) -> impl Strategy<Value = (Option<Members>, Cond)> + use<> {
    prop_oneof![
        1 => Just((None, Cond::Always)),
        4 => decision_set(pool).prop_map(|(members, set)| (Some(members), Cond::under(set))),
    ]
}

#[cfg(test)]
mod tests {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    use super::*;

    #[test]
    fn decision_sets_reach_top_and_singletons() {
        let mut runner = TestRunner::deterministic();
        let strategy = decision_pool()
            .prop_flat_map(|pool| (Just(pool.clone()), decision_set(&pool), cond(&pool)));
        // Per kind (exact, collapsing): ⊤, the empty set, a singleton.
        let mut seen = [[false; 3]; 2];
        let (mut always, mut under) = (false, false);
        for _ in 0..500 {
            let (pool, (_, set), (_, c)) = strategy.new_tree(&mut runner).unwrap().current();
            let kind = &mut seen[usize::from(pool.collapse)];
            kind[0] |= set == pool.top();
            kind[1] |= set.is_empty();
            kind[2] |= set.len() == 1 && set.is_collapsing() == pool.collapse;
            always |= c.is_always();
            under |= !c.is_always();
        }
        assert_eq!(
            seen, [[true; 3]; 2],
            "[exact, collapsing] × [⊤, empty, singleton]"
        );
        assert!(always && under, "a condition kind never appeared");
    }

    #[test]
    fn fresh_names_are_fresh() {
        let mut runner = TestRunner::deterministic();
        let strategy = fresh_names(5);
        let a = strategy.new_tree(&mut runner).unwrap().current();
        let b = strategy.new_tree(&mut runner).unwrap().current();
        assert_eq!(a.len(), 5);
        assert_eq!(
            a.iter().collect::<BTreeSet<_>>().len(),
            5,
            "{a:?} repeats a name"
        );
        assert!(
            a.iter().all(|n| !b.contains(n)),
            "{a:?} and {b:?} share a name"
        );
    }
}
