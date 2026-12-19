//! Stats, profile and the heavy-function notification for the analysis, and its relation dump.
//!
//! The analysis's points-to relation is `points`: the stats count its rows, and a stopped run's
//! heavy functions are the ones holding the most `points` rows.
//!
//! `CTADL_DUMP_RELATIONS` dumps every relation of the analysis through ctadl's
//! [`RelationDump`], one row at a time as the relation holds it. Each column is written by
//! content in the analysis's notation ([`crate::dump`]'s module docs), a function by its
//! name in the id map, so a guard, a condition and a set of conditions print their guards'
//! paths and outcomes, never an id the run minted.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

use ctadl_index::facts::{CallTargetObject, FunctionId, GLOBAL_FRAME, IdMap, InsnId};
use ctadl_index::index_engine::dump::{self, DumpCol, RelationDump, RelationWriter};
use ctadl_index::index_engine::profile::{
    HeavyFunctionProfile, IndexProfile, parse_relation_sizes,
};
use ctadl_index::index_engine::{
    FunctionRows, HEAVY_MIN_ROWS, HeavyFunction, IndexStats, func_name, heavy_functions,
};

use crate::access_path::{Cx, Names};
use crate::analysis::HybridAnalysis;
use crate::dump::Column;

/// The entries of each interner the fixpoint may not add to, before and after it ran
/// (`MemoryProfile::frozen_interner_entries`).
pub struct Interned {
    pub before: BTreeMap<&'static str, usize>,
    pub after: BTreeMap<&'static str, usize>,
}

/// Fills the stats and the profile a finished run can tell from the analysis's relations, and
/// dumps the relations if `CTADL_DUMP_RELATIONS` asks. `reached_fixpoint` is false when a limit
/// stopped the run; only then are each function's `points` rows counted, so a run that reaches
/// its fixpoint pays nothing. `force_partial`, the run's, lowers the rows that make a function
/// heavy.
pub fn collect(
    h: &HybridAnalysis,
    scc_times: &str,
    stats: &mut IndexStats,
    id_map: Option<&IdMap>,
    reached_fixpoint: bool,
    force_partial: Option<usize>,
    interned: Interned,
    threads: usize,
) {
    let relation_sizes = h.relation_sizes_summary();
    log::debug!("index scc times: {scc_times}");
    log::debug!("[relsizes] index relation sizes:\n{relation_sizes}");
    let IndexProfile {
        relations,
        sccs,
        update_indices_secs,
        ..
    } = IndexProfile::from_summaries(&relation_sizes, scc_times);
    let profile = &mut stats.profile;
    profile.relations = relations;
    profile.sccs = sccs;
    profile.update_indices_secs = update_indices_secs;
    profile.memory.fixpoint_interned = interned
        .after
        .into_iter()
        .map(|(name, n)| (name, n - interned.before[name]))
        .collect();
    profile
        .memory
        .interned
        .extend(crate::cond::interner_stats());

    let conditional_points = h.points.iter().filter(|r| !r.3.holds_always()).count();
    stats.final_points = h.points.len() - conditional_points;
    stats.conditional_points = conditional_points;
    stats.conditional_edge = h.edge.iter().filter(|r| !r.3.holds_always()).count();
    stats.conditional_summary = h.pub_edge.iter().filter(|r| !r.3.holds_always()).count();
    stats.reached_variables = h
        .points
        .iter()
        .filter(|r| r.3.holds_always())
        .map(|(p, w, ..)| (*p, w.base))
        .collect::<HashSet<_>>()
        .len();
    stats.final_resolve = h.resolve.len();
    stats.final_demand = h.demand.len();
    stats.final_raw = h.raw.len();

    if !reached_fixpoint {
        let scan_start = std::time::Instant::now();
        let mut rows = FunctionRows::with_functions(id_map.map_or(0, |m| m.functions().count()));
        for (p, ..) in &h.points {
            rows.add(*p, 1);
        }
        let total = rows.total();
        let found = heavy_functions(&rows, force_partial.unwrap_or(HEAVY_MIN_ROWS));
        let functions: Vec<_> = found
            .functions
            .iter()
            .map(|&(function, rows)| HeavyFunction {
                function,
                name: func_name(id_map, function).to_string(),
                rows,
            })
            .collect();
        log::info!(
            "counted each function's points rows in {:.2} s: {total} rows, {} heavy, top share {:?}%",
            scan_start.elapsed().as_secs_f64(),
            functions.len(),
            found.top_share_percent,
        );
        stats.profile.heavy_functions = functions
            .iter()
            .map(|f| HeavyFunctionProfile {
                name: f.name.clone(),
                rows: f.rows,
                share_percent: (f.rows as u128 * 100 / total as u128) as u32,
            })
            .collect();
        stats.points_total = total;
        stats.heavy_functions = functions;
        stats.top_share_percent = found.top_share_percent;
    }

    if let Some(dump) = RelationDump::from_env(id_map) {
        dump_relations(&dump, h, threads);
        dump.finish(
            parse_relation_sizes(&relation_sizes)
                .keys()
                .map(String::as_str),
        );
    }
}

/// Applies `$m` to `[$args]` and the name of every relation the rules derive, apart from
/// `path_set`, in declaration order. A relation added to the rules and not here makes
/// [`RelationDump::finish`] panic.
macro_rules! derived_relations {
    ($m:ident $(, $args:tt)*) => {
        $m! {
            [$($args),*]
            eff_direct,
            critical,
            known_proc,
            crit_origin,
            call_crit,
            load_crit,
            store_crit,
            index_crit,
            intent_crit,
            delivery_arg,
            crit_sig,
            dispatch_classes,
            crit_dispatch,
            decisive_slot,
            decisive_key,
            formal_ty,
            edge,
            points,
            path_used,
            edge_at_offset,
            call_in,
            pub_root,
            out_root,
            pub_edge,
            pub_points,
            call_site,
            arg_points,
            demand,
            demand_arg,
            witness,
            witness_const,
            witness_alloc,
            resolve,
            intent_str,
            index_acc,
            raw,
            global_frame,
            frame_key,
            frame_offset_key,
            global_store,
            store_at,
            arg_store_at,
            frame_edge,
            frame_points,
            frame_alias,
            frame_store_at,
            frame_used_prefix,
            frame_sym_at,
            root_key,
            out_key,
            pub_src,
            key_prefix,
            offset_key,
            edge_ext,
            used_prefix,
            open_guard,
            guard_alt,
            deep_on,
            deep_summary,
            deep_assign,
            deep_str_at,
            deep_under,
            deep_above,
            deep_out,
            site_out,
            site_nest,
            site_dst,
        }
    };
}
pub(crate) use derived_relations;

/// Writes every relation of `h` to `dump`: the EDB, every derived relation, and `path_set` as
/// one row per admissible suffix.
/// Writes every relation of `h` to `dump`, each relation a task on a pool of `threads` threads.
pub fn dump_relations(dump: &RelationDump<'_>, h: &HybridAnalysis, threads: usize) {
    let pool = ascent::rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .expect("the dump's thread pool");
    pool.scope(|s| {
        macro_rules! spawn_dumps {
            ([$s:ident, $dump:ident, $h:ident] $($name:ident),* $(,)?) => {
                $($s.spawn(move |_| dump_relation($dump, stringify!($name), &$h.$name));)*
            };
        }
        crate::dump::edb_relations!(spawn_dumps, s, dump, h);
        derived_relations!(spawn_dumps, s, dump, h);
        s.spawn(move |_| {
            dump.relation("path_set", |w| {
                for (paths,) in &h.path_set {
                    for suffix in paths.0.iter() {
                        w.row(&(InRow::new(GLOBAL_FRAME, &suffix),));
                    }
                }
            })
        });
    });
}

fn dump_relation<R: Row>(dump: &RelationDump<'_>, name: &str, rows: &[R]) {
    dump.relation(name, |w| {
        for r in rows {
            r.write(w);
        }
    });
}

/// The names a column prints: a function, and a function pointer's target, as ctadl's dump
/// prints them, by the function's name in the id map.
struct DumpNames<'c, 'a>(&'c dump::Cx<'a>);

impl DumpNames<'_, '_> {
    fn col(&self, c: &impl DumpCol) -> Cow<'_, str> {
        let mut s = String::new();
        c.dump_col(self.0, &mut s);
        Cow::Owned(s)
    }
}

impl Names for DumpNames<'_, '_> {
    fn function(&self, f: FunctionId) -> Cow<'_, str> {
        self.col(&f)
    }

    fn object(&self, t: CallTargetObject) -> Cow<'_, str> {
        self.col(&t)
    }

    fn statement(&self, _holder: FunctionId, s: InsnId) -> Cow<'_, str> {
        Cow::Owned(format!("s{}", s.id))
    }
}

/// One column of a row, written in its notation in the row's holder, the procedure whose
/// `par_i@p` and calls' vertices it names. This is the dump's column for every relation's
/// columns: a [`Guard`](crate::cond::Guard), [`Cond`](crate::cond::Cond) and
/// [`Conds`](crate::cond::Conds) by their guards' content, an access path, a points-to value
/// and a raw fact by their roots and accessors.
pub struct InRow<'v, T> {
    holder: FunctionId,
    value: &'v T,
}

impl<'v, T> InRow<'v, T> {
    pub fn new(holder: FunctionId, value: &'v T) -> Self {
        InRow { holder, value }
    }
}

impl<T: Column> DumpCol for InRow<'_, T> {
    fn dump_col(&self, cx: &dump::Cx<'_>, out: &mut String) {
        let names = DumpNames(cx);
        self.value.put(Cx::new(&names, self.holder), out);
    }
}

/// A relation's row, written column by column in its holder: its first column that names a
/// procedure, or the global frame. A row with no procedure column, such as an `assign` row,
/// prints a parameter root as the global frame's, `par_0@<globals>`.
trait Row {
    fn write(&self, w: &mut RelationWriter<'_, '_>);
}

macro_rules! row_tuple {
    ($($t:ident $i:tt),+) => {
        impl<$($t: Column),+> Row for ($($t,)+) {
            fn write(&self, w: &mut RelationWriter<'_, '_>) {
                let holder = None$(.or_else(|| self.$i.holder()))+.unwrap_or(GLOBAL_FRAME);
                w.row(&($(InRow::new(holder, &self.$i),)+));
            }
        }
    };
}
row_tuple!(A 0);
row_tuple!(A 0, B 1);
row_tuple!(A 0, B 1, C 2);
row_tuple!(A 0, B 1, C 2, D 3);
row_tuple!(A 0, B 1, C 2, D 3, E 4);

#[cfg(test)]
mod tests {
    use super::*;

    /// Every relation of the analysis is dumped: [`RelationDump::finish`] panics naming any
    /// relation of the program that [`dump_relations`] leaves out. Each column is written by
    /// content, the conditions included.
    #[test]
    fn every_relation_is_dumped() {
        let h = crate::analysis::run_hybrid(&crate::figure1::program());
        let dir = std::env::temp_dir().join(format!(
            "ctadl-simple-every-relation-is-dumped-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let dump = RelationDump::new(dir.clone(), None);
        dump_relations(&dump, &h, 4);
        let relations = parse_relation_sizes(&h.relation_sizes_summary());
        assert!(relations.contains_key("points"), "{relations:?}");
        dump.finish(relations.keys().map(String::as_str));
        for name in relations.keys() {
            assert!(dir.join(format!("{name}.tsv")).exists(), "{name}");
        }
        let pub_edge = std::fs::read_to_string(dir.join("pub_edge.tsv")).unwrap();
        // A guarded summary edge prints its guard: a receiver, `:` and its classes.
        assert!(
            pub_edge.lines().any(|l| l.contains(" : ")),
            "no guard in pub_edge: {pub_edge}"
        );
        assert!(
            pub_edge.lines().all(|l| l.ends_with('}')),
            "each row ends in its set of conditions: {pub_edge}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
