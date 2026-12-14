//! Counts read from a deep-model run's final relations, after the fixpoint: the conditional
//! inputs the deep-read rules skipped, the deep rows that a shorter row already covers, and each
//! function's deep-read rows against their bounds. Nothing here feeds the fixpoint.
//!
//! The skips are counted here rather than by rules beside the ones that skip them. `call_site`
//! and `points` are lattices on their condition, so a row that is conditional early and holds
//! always later would stay in a mirror relation and be counted, and a mirror of the `points`
//! matches would keep conditional `points` rows, with indices, in a relation of their own.
//!
//! Each engine hands its relations over in one shape, [`PointsRow`] and [`CallSiteRow`], with
//! the condition reduced to whether it holds always; [`MapRows`] maps a relation's rows into
//! it as they stream.

use std::hash::Hash;

use hashbrown::{HashMap, HashSet};
use streaming_iterator::StreamingIterator;

use crate::facts::{
    DeepResultId, FlowVariable, FormalType, FunctionId, GLOBAL_FRAME, IdMap, InsnId, Path, Root,
};
use crate::index_engine::path_set::PathSet;
use crate::index_engine::profile::{BoundCheck, BoundWorst, DeepBounds, IndexProfile};
use crate::index_engine::{AssignLikeRow, Rows, func_name};

pub type DeepSummaryRow = (FunctionId, Root, Path, Root, Path);
/// A call `(caller, insn, callee)`, and whether its condition holds always.
pub type CallSiteRow = (FunctionId, InsnId, FunctionId, bool);
/// A `points` row whose value is an access path: `x.p` holds `n.q`, and whether its condition
/// holds always. `n` is a formal, a global or a site. (The legacy engine's `locals` row
/// `(f, x, p, n, q, c)` is the same fact.)
pub type PointsRow = (FunctionId, FlowVariable, Path, Root, Path, bool);
pub type DeepUnderRow = (FunctionId, FlowVariable, Path, DeepResultId);
pub type DeepAboveRow = (FunctionId, FlowVariable, Path, DeepResultId, Path);
pub type DeepOutRow = (FunctionId, DeepResultId, Root, Path);
pub type SiteOutRow = (FunctionId, DeepResultId, FlowVariable, Path);
pub type FormalParamRow = (FunctionId, FlowVariable, FormalType);

/// The final relations the counts read.
pub struct DeepRelations<'a> {
    pub deep_summary: &'a dyn Rows<DeepSummaryRow>,
    pub deep_assign: &'a dyn Rows<AssignLikeRow>,
    pub call_site: &'a dyn Rows<CallSiteRow>,
    pub deep_under: &'a dyn Rows<DeepUnderRow>,
    pub deep_above: &'a dyn Rows<DeepAboveRow>,
    pub deep_out: &'a dyn Rows<DeepOutRow>,
    pub site_out: &'a dyn Rows<SiteOutRow>,
    pub formal_param: &'a dyn Rows<FormalParamRow>,
    pub points: &'a dyn Rows<PointsRow>,
    pub path_set: &'a PathSet,
    pub id_map: Option<&'a IdMap>,
}

/// A skipped site/row match: `(function, site, points row)`.
type SkipKey = (FunctionId, DeepResultId, FlowVariable, Path, Root, Path);

/// Sets the profile's deep counts from `r`, each `Some`.
pub fn record(r: &DeepRelations<'_>, profile: &mut IndexProfile) {
    let ps = r.path_set;

    // Deep summaries, distinct (a seeded relation keeps a row given twice), by callee.
    let mut summaries: HashSet<DeepSummaryRow> = HashSet::new();
    let mut it = r.deep_summary.stream();
    while let Some(row) = it.next() {
        summaries.insert(*row);
    }
    let mut per_callee: HashMap<FunctionId, usize> = HashMap::new();
    for row in &summaries {
        *per_callee.entry(row.0).or_default() += 1;
    }

    // Skipped calls, and each caller's unconditional call triples to a callee with a deep
    // summary.
    let mut skip_calls: HashSet<(FunctionId, InsnId, FunctionId)> = HashSet::new();
    let mut eligible: HashSet<(FunctionId, InsnId, FunctionId)> = HashSet::new();
    let mut it = r.call_site.stream();
    while let Some(&(caller, insn, callee, always)) = it.next() {
        if per_callee.contains_key(&callee) {
            if always {
                eligible.insert((caller, insn, callee));
            } else {
                skip_calls.insert((caller, insn, callee));
            }
        }
    }
    let mut site_bound: HashMap<FunctionId, usize> = HashMap::new();
    for (caller, _, callee) in &eligible {
        *site_bound.entry(*caller).or_default() += per_callee[callee];
    }

    // Each function's sites, its deep-read destinations, and `deep_assign` rows.
    let mut sites: HashMap<FunctionId, HashSet<(FlowVariable, Path)>> = HashMap::new();
    let mut assign_rows: HashMap<FunctionId, usize> = HashMap::new();
    let mut it = r.deep_assign.stream();
    while let Some(&(f, y, d, ..)) = it.next() {
        sites.entry(f).or_default().insert((y, d));
        *assign_rows.entry(f).or_default() += 1;
    }

    // The `points` keys the two `deep_out` rules probe, with what each joins.
    let mut under: HashMap<(FunctionId, FlowVariable, Path), Vec<DeepResultId>> = HashMap::new();
    let mut it = r.deep_under.stream();
    while let Some(&(f, x, k, s)) = it.next() {
        under.entry((f, x, k)).or_default().push(s);
    }
    let mut above: HashMap<(FunctionId, FlowVariable, Path), Vec<(DeepResultId, Path)>> =
        HashMap::new();
    let mut it = r.deep_above.stream();
    while let Some(&(f, x, k, s, rest)) = it.next() {
        above.entry((f, x, k)).or_default().push((s, rest));
    }

    // `deep_out`, distinct, and for each `(f, s)` with a row whether one has a non-global source.
    let mut deep_out: HashSet<((FunctionId, DeepResultId, Root), Path)> = HashSet::new();
    let mut it = r.deep_out.stream();
    while let Some(&(f, s, n, q)) = it.next() {
        deep_out.insert(((f, s, n), q));
    }
    let mut out_of_site: HashMap<(FunctionId, DeepResultId), bool> = HashMap::new();
    let mut out_rows: HashMap<FunctionId, usize> = HashMap::new();
    for ((f, s, n), _) in &deep_out {
        *out_of_site.entry((*f, *s)).or_default() |= !n.is_global();
        *out_rows.entry(*f).or_default() += 1;
    }

    let mut site_out_rows: HashMap<FunctionId, usize> = HashMap::new();
    let mut it = r.site_out.stream();
    while let Some(&(f, ..)) = it.next() {
        *site_out_rows.entry(f).or_default() += 1;
    }

    let mut formals: HashMap<(FunctionId, FlowVariable), FormalType> = HashMap::new();
    let mut it = r.formal_param.stream();
    while let Some(&(f, v, ty)) = it.next() {
        if sites.contains_key(&f) {
            formals.insert((f, v), ty);
        }
    }

    // One pass over `points`, in the functions with a site: every row a deep-read rule reads
    // there is in one.
    let mut skips: HashSet<SkipKey> = HashSet::new();
    let mut pairs: HashSet<(FunctionId, Root, Path)> = HashSet::new();
    let mut site_sources: HashMap<FunctionId, usize> = HashMap::new();
    let mut it = r.points.stream();
    while let Some(&(f, x, p, n, q, always)) = it.next() {
        if !sites.contains_key(&f) {
            continue;
        }
        let under_sites = under.get(&(f, x, p)).map_or(&[][..], Vec::as_slice);
        if let Some(s2) = n.as_site() {
            *site_sources.entry(f).or_default() += 1;
            if always || !q.is_empty() {
                continue;
            }
            // `x.p` holds `s2`'s whole result under a decision. Through `site_dst`, it would
            // be a deep summary at an out-root destination for a pair of `s2`'s.
            if let Some(&non_global) = out_of_site.get(&(f, s2)) {
                let passes = |n1: Root| !n1.is_global() || non_global;
                let to_formal = formals.get(&(f, x)).is_some_and(|ty| {
                    x.as_root()
                        .is_some_and(|n1| n1.isout(*ty, &p) && passes(n1))
                });
                let to_global =
                    f != GLOBAL_FRAME && x.as_global().is_some_and(|g| passes(Root::global(g)));
                if to_formal || to_global {
                    skips.insert((f, s2, x, p, n, q));
                }
                // Through `site_nest`, a site whose key `x.p` is under would read `s2`'s pairs.
                for &s in under_sites {
                    skips.insert((f, s, x, p, n, q));
                }
            }
            continue;
        }
        if always {
            pairs.insert((f, n, q));
        } else {
            for &s in under_sites {
                skips.insert((f, s, x, p, n, q));
            }
        }
        for &(s, rest) in above.get(&(f, x, p)).map_or(&[][..], Vec::as_slice) {
            if let Some(q2) = ps.concat(&q, None, &rest) {
                if always {
                    pairs.insert((f, n, q2));
                } else {
                    skips.insert((f, s, x, p, n, q));
                }
            }
        }
    }
    let mut pairs_of: HashMap<FunctionId, usize> = HashMap::new();
    for (f, ..) in &pairs {
        *pairs_of.entry(*f).or_default() += 1;
    }

    let summary_rows: HashSet<((FunctionId, Root, Path, Root), Path)> = summaries
        .iter()
        .map(|&(f, n1, p1, n, q)| ((f, n1, p1, n), q))
        .collect();

    profile.deep_skip_calls = Some(skip_calls.len());
    profile.deep_skip_matches = Some(skips.len());
    profile.deep_out_subsumed = Some(count_subsumed(&deep_out, ps));
    profile.deep_summary_subsumed = Some(count_subsumed(&summary_rows, ps));

    let id_map = r.id_map;
    let count = |n: &HashMap<FunctionId, usize>, f: &FunctionId| n.get(f).copied().unwrap_or(0);
    profile.deep_bounds = Some(DeepBounds {
        deep_assign: check(
            assign_rows
                .iter()
                .map(|(f, &rows)| (*f, rows, count(&site_bound, f), None)),
            id_map,
        ),
        site_out: check(
            site_out_rows
                .iter()
                .map(|(f, &rows)| (*f, rows, count(&site_sources, f), None)),
            id_map,
        ),
        deep_out: check(
            out_rows.iter().map(|(f, &rows)| {
                let s = sites.get(f).map_or(0, HashSet::len);
                let p = count(&pairs_of, f);
                (*f, rows, s * p, Some((s, p)))
            }),
            id_map,
        ),
    });
}

/// A relation's rows, each mapped by `f` as they stream, and left out where it gives `None`.
pub struct MapRows<'a, A, B> {
    rows: &'a dyn Rows<A>,
    f: fn(&A) -> Option<B>,
}

impl<'a, A, B> MapRows<'a, A, B> {
    pub fn new(rows: &'a dyn Rows<A>, f: fn(&A) -> Option<B>) -> Self {
        MapRows { rows, f }
    }
}

impl<A, B> Rows<B> for MapRows<'_, A, B> {
    /// The rows `f` keeps, counted by streaming them.
    fn len(&self) -> usize {
        self.stream().count()
    }

    fn stream(&self) -> Box<dyn StreamingIterator<Item = B> + '_> {
        Box::new(self.rows.stream().filter_map(self.f))
    }
}

/// The rows `(key, q·r)`, `r` non-empty, with `(key, q)` also among `rows`.
fn count_subsumed<K: Copy + Eq + Hash>(rows: &HashSet<(K, Path)>, ps: &PathSet) -> usize {
    // A member of the path set has its prefixes precomputed. A path outside it, which the rules
    // do not make, is compared with every path of its key.
    let mut outside: HashMap<K, Vec<Path>> = HashMap::new();
    for (k, p) in rows {
        if !p.is_empty() && !ps.contains(p) {
            outside.entry(*k).or_default();
        }
    }
    if !outside.is_empty() {
        for (k, p) in rows {
            if let Some(v) = outside.get_mut(k) {
                v.push(*p);
            }
        }
    }
    rows.iter()
        .filter(|(k, p)| {
            if p.is_empty() {
                false
            } else if ps.contains(p) {
                ps.splits(p)
                    .iter()
                    .any(|(q, rest)| !rest.is_empty() && rows.contains(&(*k, *q)))
            } else {
                outside[k]
                    .iter()
                    .any(|q| q != p && p.strip_exact_prefix(q).is_some())
            }
        })
        .count()
}

/// Checks each `(function, rows, bound, factors)`.
fn check(
    per_function: impl Iterator<Item = (FunctionId, usize, usize, Option<(usize, usize)>)>,
    id_map: Option<&IdMap>,
) -> BoundCheck {
    let mut out = BoundCheck::default();
    let mut worst: Option<(FunctionId, usize, usize, Option<(usize, usize)>)> = None;
    for item @ (f, rows, bound, _) in per_function {
        out.functions += 1;
        out.violations += usize::from(rows > bound);
        // Larger `rows / bound` is worse, compared as fractions; then more rows; then the
        // smaller id, so that the answer does not depend on iteration order.
        let worse = match worst {
            None => true,
            Some((wf, wrows, wbound, _)) => {
                let (a, b) = (rows as u128 * wbound as u128, wrows as u128 * bound as u128);
                a > b
                    || (a == b
                        && (rows, std::cmp::Reverse(f.id)) > (wrows, std::cmp::Reverse(wf.id)))
            }
        };
        if worse {
            worst = Some(item);
        }
    }
    out.worst = worst.map(|(f, rows, bound, factors)| BoundWorst {
        function: func_name(id_map, f).to_string(),
        function_id: f.id,
        rows,
        bound,
        sites: factors.map(|(s, _)| s),
        pairs: factors.map(|(_, p)| p),
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A function over its bound is a violation, and the worst one is the largest ratio.
    #[test]
    fn check_counts_violations_and_finds_the_worst() {
        let f = |id| FunctionId { id };
        let c = check(
            [
                (f(1), 2, 4, None),
                (f(2), 3, 2, None),
                (f(3), 5, 0, Some((0, 7))),
                (f(4), 6, 4, None),
            ]
            .into_iter(),
            None,
        );
        assert_eq!((c.functions, c.violations), (4, 3));
        let worst = c.worst.unwrap();
        assert_eq!((worst.function_id, worst.rows, worst.bound), (3, 5, 0));
        assert_eq!((worst.sites, worst.pairs), (Some(0), Some(7)));
        // Equal ratios: the one with more rows.
        let c = check([(f(1), 2, 1, None), (f(2), 4, 2, None)].into_iter(), None);
        assert_eq!(c.worst.unwrap().function_id, 2);
    }
}
