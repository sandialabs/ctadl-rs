//! What the fixpoint did, in machine-readable form: every relation's tuple count and every SCC's
//! iterations and time, with each rule's time, the heap bytes of the `locals` store and of every
//! interner, and the process's peak memory footprint. `IndexResult::try_save` writes it next to
//! the index as `profile.json`, so runs can be compared relation by relation (across commits, or
//! against a run stopped at its time or memory limit) without rerunning them with logging on.
//!
//! The counts and times come from the summaries ascent generates (`relation_sizes_summary`,
//! `scc_times_summary`), which are the only form in which ascent exposes them; this module
//! parses that text.

use std::collections::BTreeMap;

use serde::Serialize;

pub use immortal::Stats;

use crate::facts::{CallDispatchKey, CallTargetObject, DeepResultId, PathId, Str};
use crate::index_engine::decision;
use crate::index_engine::locals_trie::HeapReport;
use crate::index_engine::stop::StopReason;

pub const PROFILE_FILE: &str = "profile.json";

#[derive(Debug, Clone, Default, Serialize)]
pub struct IndexProfile {
    /// False when a limit (`--index-timeout` or `CTADL_INDEX_TIMEOUT_SECS`, or the memory
    /// limit) stopped the run first; every number is then partial.
    pub reached_fixpoint: bool,
    pub timeout_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_limit_bytes: Option<u64>,
    /// Which limit stopped the run; `None` when it reached its fixpoint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<StopReason>,
    /// The footprint reading a memory stop stopped at, in bytes. `None` for a time stop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_footprint_bytes: Option<u64>,
    /// Wall time of the fixpoint itself, seeding and extraction excluded.
    pub fixpoint_secs: f64,
    /// The process's highest memory footprint in bytes, as `index_engine::peak_footprint_bytes`
    /// gives it when `IndexResult::try_save` writes the profile, after the index's tables.
    /// `None` until then, and on a platform with no footprint reading.
    pub peak_footprint_bytes: Option<u64>,
    pub update_indices_secs: f64,
    /// Tuple count of every relation, by name.
    pub relations: BTreeMap<String, usize>,
    /// The bytes each LSM-stored relation spends per row on its tuple, by name; empty unless the
    /// run used `Storage::Lsm`.
    pub bytes_per_row: BTreeMap<String, usize>,
    pub sccs: Vec<SccProfile>,
    pub memory: MemoryProfile,
    /// How many times a rule asked the path set to split a path that is not in it. Each is a
    /// bug that drops rows, so this is 0.
    pub split_misses: usize,
    /// The `locals` rows whose source is a site root, `Always` ones. Only when the run has
    /// deep sites, as are the next two.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_source_locals_always: Option<usize>,
    /// The conditional `locals` rows whose source is a site root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_source_locals_conditional: Option<usize>,
    /// The largest number of sites in one function.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_sites_per_function: Option<usize>,
    /// How many scans of `locals` the rule that finds each site's whole result started. 0 when
    /// the run has no deep summary: the rule is then never evaluated.
    #[serde(skip_serializing_if = "is_zero")]
    pub site_out_scans: usize,
    /// The distinct `(caller, insn, callee)` whose call holds only under a decision, with a
    /// callee that has a deep summary: calls that got no deep site. This and the next five are
    /// present only when the run has a deep summary or a deep site, and are read from the final
    /// relations after the fixpoint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep_skip_calls: Option<usize>,
    /// The distinct `(function, site, locals row)` for which a deep-read rule would derive a row
    /// if that conditional `locals` row held unconditionally, all its other premises holding.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep_skip_matches: Option<usize>,
    /// The `deep_out` rows `(f, s, n, q·r)`, `r` non-empty, with `(f, s, n, q)` also a row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep_out_subsumed: Option<usize>,
    /// The `deep_summary` rows `(f, n1, p1, n, q·r)`, `r` non-empty, with `(f, n1, p1, n, q)`
    /// also a row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep_summary_subsumed: Option<usize>,
    /// Per-function checks of the bounds on the deep-read relations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep_bounds: Option<DeepBounds>,
    /// The functions that held the largest shares of `locals` when the run stopped, most rows
    /// first. Absent when it reached its fixpoint.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub heavy_functions: Vec<HeavyFunctionProfile>,
}

/// A heavy function of [`IndexProfile::heavy_functions`].
#[derive(Debug, Clone, Serialize)]
pub struct HeavyFunctionProfile {
    pub name: String,
    pub rows: usize,
    /// Its share of all `locals` rows, in percent rounded down.
    pub share_percent: u32,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Each function's rows of a deep-read relation against their bound, which is computed from
/// other relations.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DeepBounds {
    /// `deep_assign` rows against the sum, over the function's unconditional call triples, of
    /// the callee's deep summaries.
    pub deep_assign: BoundCheck,
    /// `site_out` rows against the function's `locals` rows with a site source.
    pub site_out: BoundCheck,
    /// `deep_out` rows against `sites × pairs`: the function's distinct site IDs, and the
    /// distinct formal or global source pairs `(n, q)` its deep-read rules could pair with a
    /// site, counted from `locals` and `deep_above` without `deep_out`.
    pub deep_out: BoundCheck,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct BoundCheck {
    /// The functions with a row of the relation.
    pub functions: usize,
    /// The functions whose rows exceed their bound. 0 unless the index engine has a bug.
    pub violations: usize,
    /// The function with the largest rows-to-bound ratio.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worst: Option<BoundWorst>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct BoundWorst {
    pub function: String,
    pub function_id: u32,
    pub rows: usize,
    pub bound: usize,
    /// The two factors of a `deep_out` bound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sites: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pairs: Option<usize>,
}

/// Where the index's bytes are, so a memory regression can be traced to a store.
#[derive(Debug, Clone, Default, Serialize)]
pub struct MemoryProfile {
    /// The `locals` store's heap report at the fixpoint. `None` under `Storage::Lsm`, whose
    /// store is not on the heap.
    pub locals: Option<HeapReport>,
    /// Entries and heap bytes of each store of interned values, by name. See
    /// [`MemoryProfile::read_interned`].
    pub interned: BTreeMap<&'static str, Stats>,
    /// The entries each interner that the fixpoint may only read gained while it ran. All 0
    /// when this process built one index at a time.
    pub fixpoint_interned: BTreeMap<&'static str, usize>,
}

impl MemoryProfile {
    /// Reads the size of each `id_handle!` interner into `interned`, beside the frozen path set
    /// that the engine put there (`PathSet`, whose entries are its members). Interned values are
    /// never freed, so the sizes cover every index this process has built, up to the moment of
    /// the call.
    pub fn read_interned(&mut self) {
        self.interned.extend([
            ("Str", Str::stats()),
            ("CallTargetObject", CallTargetObject::stats()),
            ("CallDispatchKey", CallDispatchKey::stats()),
            ("Path", PathId::stats()),
            ("DeepResultId", DeepResultId::stats()),
        ]);
        self.interned.extend(decision::interner_stats());
    }

    /// The entries of each interner that the fixpoint may not add to, by name.
    pub fn frozen_interner_entries() -> BTreeMap<&'static str, usize> {
        BTreeMap::from([
            ("Str", Str::stats().entries),
            ("CallTargetObject", CallTargetObject::stats().entries),
            ("CallDispatchKey", CallDispatchKey::stats().entries),
            ("Path", PathId::stats().entries),
        ])
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SccProfile {
    pub iterations: usize,
    pub secs: f64,
    pub rules: Vec<RuleProfile>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RuleProfile {
    /// The rule as ascent summarizes it, e.g. `reach <-- edge, reach`.
    pub rule: String,
    pub secs: f64,
}

impl IndexProfile {
    /// `relation_sizes` and `scc_times` are the program's `relation_sizes_summary()` and
    /// `scc_times_summary()`. A relation held in a store of its own reads 0 in the first; pass its
    /// real count in `store_sizes`, which takes precedence.
    pub fn from_summaries(
        relation_sizes: &str,
        scc_times: &str,
        store_sizes: &[(&str, usize)],
    ) -> Self {
        let mut relations = parse_relation_sizes(relation_sizes);
        for (name, n) in store_sizes {
            relations.insert((*name).to_string(), *n);
        }
        let (update_indices_secs, sccs) = parse_scc_times(scc_times);
        IndexProfile {
            relations,
            sccs,
            update_indices_secs,
            ..Default::default()
        }
    }
}

/// Lines of the form `<relation> size: <n>`.
pub(crate) fn parse_relation_sizes(text: &str) -> BTreeMap<String, usize> {
    text.lines()
        .filter_map(|line| {
            let (name, n) = line.rsplit_once(" size: ")?;
            Some((name.trim().to_string(), n.trim().parse().ok()?))
        })
        .collect()
}

/// The layout ascent writes:
///
/// ```text
/// update_indices time: <dur>
/// scc <i>: iterations: <n>, time: <dur>
///   sum of rule times: <dur>
///   rule <summary>
///     time: <dur>
/// -----------------------------------------
/// ```
///
/// Durations are `Debug`-formatted. A rule summary may span lines; everything up to its `time:`
/// line belongs to it.
fn parse_scc_times(text: &str) -> (f64, Vec<SccProfile>) {
    let mut update_indices = 0.0;
    let mut sccs: Vec<SccProfile> = Vec::new();
    let mut rule: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(d) = trimmed.strip_prefix("update_indices time: ") {
            update_indices = parse_debug_duration(d).unwrap_or(0.0);
        } else if let Some(rest) = trimmed.strip_prefix("scc ") {
            let iterations = rest
                .split_once("iterations: ")
                .and_then(|(_, r)| r.split_once(','))
                .and_then(|(n, _)| n.trim().parse().ok())
                .unwrap_or(0);
            let secs = rest
                .rsplit_once("time: ")
                .and_then(|(_, d)| parse_debug_duration(d))
                .unwrap_or(0.0);
            sccs.push(SccProfile {
                iterations,
                secs,
                rules: Vec::new(),
            });
            rule = None;
        } else if let Some(summary) = trimmed.strip_prefix("rule ") {
            rule = Some(summary.to_string());
        } else if let Some(d) = trimmed.strip_prefix("time: ") {
            if let (Some(r), Some(scc)) = (rule.take(), sccs.last_mut()) {
                scc.rules.push(RuleProfile {
                    rule: r,
                    secs: parse_debug_duration(d).unwrap_or(0.0),
                });
            }
        } else if let Some(r) = rule.as_mut() {
            r.push('\n');
            r.push_str(trimmed);
        }
    }
    (update_indices, sccs)
}

/// Seconds from a `Duration`'s `Debug` form: `1.5s`, `250ms`, `3.2µs`, `10ns`.
fn parse_debug_duration(text: &str) -> Option<f64> {
    let text = text.trim();
    let (number, scale) = [("ns", 1e-9), ("µs", 1e-6), ("ms", 1e-3), ("s", 1.0)]
        .iter()
        .find_map(|(unit, scale)| text.strip_suffix(unit).map(|n| (n, *scale)))?;
    Some(number.parse::<f64>().ok()? * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_debug_duration("1.5s"), Some(1.5));
        assert_eq!(parse_debug_duration("250ms"), Some(0.25));
        assert!((parse_debug_duration("3.2µs").unwrap() - 3.2e-6).abs() < 1e-12);
        assert_eq!(parse_debug_duration("0ns"), Some(0.0));
        assert_eq!(parse_debug_duration("soon"), None);
    }

    #[test]
    fn memory_reports_each_interner() {
        Str::intern("memory_reports_each_interner");
        let target = CallTargetObject::intern(&crate::facts::CallTargetObjectKind::Symbol(
            "memory_reports_each_interner".into(),
        ));
        CallDispatchKey::c();
        let path = crate::facts::Path::from_symbol_names(["memory_reports_each_interner"]);
        // Mints the decision's singleton set of each kind.
        crate::index_engine::DecisionId::of(crate::index_engine::Decision {
            formal: crate::facts::FormalIndex::new(0),
            path,
            target,
        });
        let mut p = IndexProfile::default();
        p.memory.read_interned();
        let json = serde_json::to_value(&p).unwrap();
        for name in [
            "Str",
            "CallTargetObject",
            "CallDispatchKey",
            "Path",
            "DecisionSet.exact",
            "DecisionSet.collapsing",
        ] {
            let s = &json["memory"]["interned"][name];
            assert!(s["entries"].as_u64().unwrap() >= 1, "{name}");
            assert!(s["bytes"].as_u64().unwrap() > 0, "{name}");
        }
        assert!(json["memory"]["locals"].is_null());
        // A run that reached its fixpoint keeps the keys it had; a stopped one lists its heavy
        // functions.
        assert!(json.get("heavy_functions").is_none());
        for key in ["memory_limit_bytes", "stop_reason", "stop_footprint_bytes"] {
            assert!(json.get(key).is_none(), "{key}");
        }
        let stopped = serde_json::to_value(IndexProfile {
            memory_limit_bytes: Some(4 << 30),
            stop_reason: Some(StopReason::MemoryLimit),
            stop_footprint_bytes: Some(5 << 30),
            ..p.clone()
        })
        .unwrap();
        assert_eq!(stopped["memory_limit_bytes"], 4u64 << 30);
        assert_eq!(stopped["stop_reason"], "memory-limit");
        assert_eq!(stopped["stop_footprint_bytes"], 5u64 << 30);
        p.heavy_functions.push(HeavyFunctionProfile {
            name: "FUN_004a64a4".into(),
            rows: 71_000_000,
            share_percent: 91,
        });
        assert_eq!(
            serde_json::to_value(&p).unwrap()["heavy_functions"],
            serde_json::json!([{"name": "FUN_004a64a4", "rows": 71_000_000, "share_percent": 91}])
        );
    }

    #[test]
    fn summaries() {
        let sizes = "edge size: 3\nreach size: 12\nassign_like size: 0\n";
        let times = "update_indices time: 2ms\n\
                     scc 0: iterations: 1, time: 1ms\n\
                     scc 1: iterations: 4, time: 1.5s\n  \
                     sum of rule times: 1.4s\n  \
                     rule reach <-- edge\n    time: 400ms\n  \
                     rule reach <-- reach,\n  edge\n    time: 1s\n\
                     -----------------------------------------\n";
        let p = IndexProfile::from_summaries(sizes, times, &[("assign_like", 7)]);
        assert_eq!(p.relations["reach"], 12);
        assert_eq!(p.relations["assign_like"], 7);
        assert_eq!(p.update_indices_secs, 0.002);
        assert_eq!(p.sccs.len(), 2);
        assert_eq!(p.sccs[1].iterations, 4);
        assert_eq!(p.sccs[1].secs, 1.5);
        assert_eq!(p.sccs[1].rules.len(), 2);
        assert_eq!(p.sccs[1].rules[0].rule, "reach <-- edge");
        assert_eq!(p.sccs[1].rules[1].rule, "reach <-- reach,\nedge");
        assert_eq!(p.sccs[1].rules[1].secs, 1.0);
    }
}
