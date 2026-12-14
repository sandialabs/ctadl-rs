//! What the fixpoint did, in machine-readable form: every relation's tuple count and every SCC's
//! iterations and time, with each rule's time, the heap bytes of every interner, and the process's peak memory footprint. `IndexResult::try_save` writes it next to
//! the index as `profile.json`, so runs can be compared relation by relation (across commits, or
//! against a run stopped at its time or memory limit) without rerunning them with logging on.
//!
//! An engine fills it in; `ctadl-index-serial` reads the counts and times from the summaries
//! ascent generates.

use std::collections::BTreeMap;

use serde::Serialize;

pub use immortal::Stats;

use crate::facts::{CallDispatchKey, CallTargetObject, DeepResultId, PathId, Str};
use crate::index_engine::decision;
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
    pub sccs: Vec<SccProfile>,
    pub memory: MemoryProfile,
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

/// Where the interned values' bytes are.
#[derive(Debug, Clone, Default, Serialize)]
pub struct MemoryProfile {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_reports_each_interner() {
        Str::intern("memory_reports_each_interner");
        let target = CallTargetObject::intern(&crate::facts::CallTargetObjectKind::Symbol(
            "memory_reports_each_interner".into(),
        ));
        CallDispatchKey::c();
        let path = crate::facts::Path::from_symbol_names(["memory_reports_each_interner"]);
        // Mints the decision's singleton set.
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
            "DecisionSet",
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
}
