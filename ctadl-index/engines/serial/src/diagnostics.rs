//! Checks and debug-log reports on this engine's own relations.

use ctadl_index::facts::{CallTargetObjectKind, IdMap};
use ctadl_index::index_engine::path_set::PathSet;
use ctadl_index::index_engine::rules_prelude::*;
use ctadl_index::index_engine::{
    AssignLikeCondRow, CallTargetAssignLikeRow, CriticalSummaryRow, LocalsCondRow, ResolventRow,
    Rows, SummaryCondRow, conditional_count, func_name, vertex_str,
};
use hashbrown::hash_map::HashMap;
use streaming_iterator::StreamingIterator;

/// Where the conditional rows are, for the debug log: per function, the conditional rows of
/// `locals`, the decisions reaching it (`resolvent`), the distinct decision sets its
/// rows hold and the sum of their sizes -- the last is what a run keyed by decision instead of
/// by decision set would hold as rows. The top functions by row count are listed.
pub fn context_histogram(
    locals: &dyn Rows<LocalsCondRow>,
    resolvent: &dyn Rows<ResolventRow>,
    id_map: Option<&IdMap>,
) -> String {
    use std::fmt::Write as _;
    #[derive(Default)]
    struct Per {
        rows: usize,
        memberships: usize,
        max_set: usize,
        sets: hashbrown::HashSet<DecisionSet>,
        decisions: usize,
    }
    let mut per: HashMap<FunctionId, Per> = HashMap::new();
    let mut all_sets: hashbrown::HashSet<DecisionSet> = hashbrown::HashSet::new();
    let mut rows = locals.stream();
    while let Some((f, _, _, _, _, cond)) = rows.next() {
        let Some(ds) = cond.set() else { continue };
        let ds = &ds;
        let e = per.entry(*f).or_default();
        e.rows += 1;
        e.memberships += ds.len();
        e.max_set = e.max_set.max(ds.len());
        e.sets.insert(*ds);
        all_sets.insert(*ds);
    }
    let mut rows = resolvent.stream();
    while let Some((f, _, _, _, _)) = rows.next() {
        per.entry(*f).or_default().decisions += 1;
    }

    let total_rows: usize = per.values().map(|p| p.rows).sum();
    let total_memberships: usize = per.values().map(|p| p.memberships).sum();
    let total_set_elements: usize = all_sets.iter().map(|s| s.len()).sum();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "conditional locals by function: rows={} memberships={} (rows a per-decision keying would hold) \
         distinct sets={} (elements {}) functions={}; {}",
        total_rows,
        total_memberships,
        all_sets.len(),
        total_set_elements,
        per.values().filter(|p| p.rows > 0).count(),
        decision::stats()
    );
    let mut top: Vec<(&FunctionId, &Per)> = per.iter().filter(|(_, p)| p.rows > 0).collect();
    top.sort_by_key(|(_, p)| std::cmp::Reverse(p.rows));
    for (f, p) in top.into_iter().take(12) {
        let name = func_name(id_map, *f);
        let _ = writeln!(
            out,
            "  rows={:>9} memberships={:>10} sets={:>6} max_set={:>5} decisions={:>5} {}({})",
            p.rows,
            p.memberships,
            p.sets.len(),
            p.max_set,
            p.decisions,
            name,
            f.id
        );
    }
    out
}

/// Panics unless every path the rules take as admissible without asking the path set is in
/// it: every non-empty `critical_summary` path (rules 2.1 and 1.2 test membership, so one
/// outside would silently resolve nothing), and every non-empty `locals` path and edge source
/// path (the field rules match them against prefixes without asking).
pub fn assert_admissible(
    path_set: &PathSet,
    critical_summary: &dyn Rows<CriticalSummaryRow>,
    locals: &dyn Rows<LocalsCondRow>,
    assign_like: &dyn Rows<AssignLikeCondRow>,
) {
    let admissible = |p: &Path| p.is_empty() || path_set.contains(p);
    let mut rows = critical_summary.stream();
    while let Some((f, n, p)) = rows.next() {
        assert!(
            admissible(p),
            "critical_summary({f:?}, {n:?}, {p}) has a path outside the path set"
        );
    }
    let mut rows = locals.stream();
    while let Some((f, v, p, ..)) = rows.next() {
        assert!(
            admissible(p),
            "locals({f:?}, {v:?}, {p}, ..) has a path outside the path set"
        );
    }
    let mut rows = assign_like.stream();
    while let Some((f, _, _, v, p, _)) = rows.next() {
        assert!(
            admissible(p),
            "assign_like({f:?}, .., {v:?}, {p}, ..) reads a path outside the path set"
        );
    }
}

pub struct HybridInliningRelations<'a> {
    pub critical_summary: &'a dyn Rows<CriticalSummaryRow>,
    pub resolvent: &'a dyn Rows<ResolventRow>,
    pub call_target_assign_like: &'a dyn Rows<CallTargetAssignLikeRow>,
    pub assign_like: &'a dyn Rows<AssignLikeCondRow>,
    pub locals: &'a dyn Rows<LocalsCondRow>,
    pub summary: &'a dyn Rows<SummaryCondRow>,
    pub id_map: Option<&'a IdMap>,
}

impl std::fmt::Display for HybridInliningRelations<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "Critical Summary ({}):", self.critical_summary.len())?;
        let mut rows = self.critical_summary.stream();
        while let Some((func_id, formal_index, path)) = rows.next() {
            let name = func_name(self.id_map, *func_id);

            writeln!(
                f,
                "  {}({}): arg{} {}",
                name,
                func_id.id,
                formal_index,
                path.to_dot_string(),
            )?;
        }

        writeln!(f, "\nResolvent ({}):", self.resolvent.len())?;
        let mut rows = self.resolvent.stream();
        while let Some((func_id, formal_index, path, resolvent, _)) = rows.next() {
            let name = func_name(self.id_map, *func_id);

            writeln!(
                f,
                "  {}({}): arg{} {} resolves to {}",
                name,
                func_id.id,
                formal_index,
                path.to_dot_string(),
                resolvent
            )?;
        }

        writeln!(
            f,
            "\nCall Target Assign-Like ({}):",
            self.call_target_assign_like.len()
        )?;
        let mut rows = self.call_target_assign_like.stream();
        while let Some((func_id, var, path, tgt)) = rows.next() {
            let name = func_name(self.id_map, *func_id);
            let tgt_str = match tgt.kind() {
                CallTargetObjectKind::FunctionId(tgt) => {
                    let tgt_name = func_name(self.id_map, *tgt);
                    format!("ptr {}({})", tgt_name, tgt.id)
                }
                CallTargetObjectKind::Symbol(cls) => format!("java<{cls}>"),
                CallTargetObjectKind::LuaClass(cls) => format!("lua<{cls}>"),
                CallTargetObjectKind::CilClass(cls) => format!("cil<{cls}>"),
            };

            writeln!(
                f,
                "  {}({}): {} = {}",
                name,
                func_id.id,
                vertex_str(var, path),
                tgt_str
            )?;
        }

        writeln!(
            f,
            "\nConditional Assign ({}):",
            conditional_count(self.assign_like)
        )?;
        let mut rows = self.assign_like.stream();
        while let Some((func_id, dest_var, dest_path, src_var, src_path, cond)) = rows.next() {
            if cond.is_always() {
                continue;
            }
            let cs = cond.to_string();
            let dest_str = vertex_str(dest_var, dest_path);
            let src_str = vertex_str(src_var, src_path);

            let name = func_name(self.id_map, *func_id);

            writeln!(
                f,
                "  {} {}({}): {} = {}",
                cs, name, func_id.id, dest_str, src_str
            )?;
        }

        writeln!(
            f,
            "\nConditional Locals ({}):",
            conditional_count(self.locals)
        )?;
        let mut rows = self.locals.stream();
        while let Some((func_id, var, path, formal_idx, formal_path, cond)) = rows.next() {
            if cond.is_always() {
                continue;
            }
            let cs = cond.to_string();
            let name = func_name(self.id_map, *func_id);
            // A site prints as `site#N`, which needs no `arg` prefix.
            let arg = if formal_idx.is_site() { "" } else { "arg" };

            writeln!(
                f,
                "  {} {}({}): {} from {}{}{}",
                cs,
                name,
                func_id.id,
                vertex_str(var, path),
                arg,
                formal_idx,
                formal_path.to_dot_string()
            )?;
        }

        writeln!(
            f,
            "\nConditional Summary ({}):",
            conditional_count(self.summary)
        )?;
        let mut rows = self.summary.stream();
        while let Some((func_id, dest_idx, dest_path, src_idx, src_path, cond)) = rows.next() {
            if cond.is_always() {
                continue;
            }
            let cs = cond.to_string();
            let name = func_name(self.id_map, *func_id);

            writeln!(
                f,
                "  {} {}({}): arg{}{} = arg{}{}",
                cs,
                name,
                func_id.id,
                dest_idx,
                dest_path.to_dot_string(),
                src_idx,
                src_path.to_dot_string()
            )?;
        }
        Ok(())
    }
}
