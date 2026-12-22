//! The index engine: runs the analysis on index facts and returns the saved tables.
//!
//! The facts are loaded into a [`crate::ir::Program`] and moved into the analysis, never
//! copied, so the fixpoint holds only the analysis's relations. The path set is ctadl's
//! computed one, as it is: the paths the query is gated by are exactly the ones the analysis
//! may build. The engine numbers no name, so it runs on any thread: a statement it prints shows
//! as `s<id>`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ctadl_index::index_engine::profile::MemoryProfile;
use ctadl_index::index_engine::stop::{StopPolicy, StopReason};
use ctadl_index::index_engine::{
    EngineInput, IndexResult, IndexStats, footprint_bytes, global_flow_rows,
};

use crate::analysis::{self, HybridAnalysis};
use crate::path_set::{PathSet, PathSetRef};
use crate::{cond, deep, load, models, output, stats};

/// Runs the analysis on `input` and returns the tables the index saves.
pub fn run(input: EngineInput<'_>) -> IndexResult {
    run_keeping_analysis(input).0
}

/// [`run`], also returning the analysis after its run, so a caller can read the relations the
/// index does not save.
pub fn run_keeping_analysis(input: EngineInput<'_>) -> (IndexResult, HybridAnalysis) {
    let EngineInput {
        facts,
        call,
        config,
        paths,
        path_set,
        index_timeout,
        index_memory_limit,
        id_map,
        num_functions,
        num_variables,
    } = input;
    let mut stats = IndexStats {
        initial_assign: facts.assign.len(),
        initial_formals: facts.formal_param.len(),
        initial_call_target_assign: facts.call_target_assign.len(),
        initial_callee_info: facts.callee_info.len(),
        initial_summary: facts.summary.len(),
        num_functions,
        num_variables,
        ..IndexStats::default()
    };

    // The mode is process-wide, so it is set on every run, the default included.
    cond::set_mode(match config.cond_mode {
        ctadl_index::index_engine::CondMode::Dnf => cond::CondMode::Dnf,
        ctadl_index::index_engine::CondMode::Cartesian => cond::CondMode::Cartesian,
    });
    stats.profile.conds = config.cond_mode;
    let (program, rest) = load::load(facts, call);
    let paths_ref = PathSetRef(Arc::new(PathSet::from_frozen(path_set)));
    let mut h = HybridAnalysis::from_program(program, paths_ref);
    models::seed(&mut h, rest.summary, rest.global_flow);
    deep::seed(&mut h, rest.deep_summary);

    let interned_before = MemoryProfile::frozen_interner_entries();
    let conds_before = cond::work();
    let fixpoint_start = Instant::now();
    let mut stop_policy = StopPolicy::new(index_timeout, index_memory_limit);
    let stop = || {
        stop_policy
            .check(fixpoint_start.elapsed(), footprint_bytes)
            .is_some()
    };
    let (ran_to_fixpoint, scc_times) = if config.fixpoint_threads > 1 {
        log::info!("index fixpoint on {} threads", config.fixpoint_threads);
        analysis::parallel::run_until(&mut h, config.fixpoint_threads, stop)
    } else {
        let ran = h.run_until(stop);
        h.collect_lat_rows();
        (ran, h.scc_times_summary())
    };
    let force_partial = config.force_partial;
    let reached_fixpoint = ran_to_fixpoint && force_partial.is_none();
    let fixpoint_secs = fixpoint_start.elapsed().as_secs_f64();
    stats.profile.conds_work = cond::work().since(&conds_before);
    let interned = stats::Interned {
        before: interned_before,
        after: MemoryProfile::frozen_interner_entries(),
    };
    // A run that `force_partial` treats as stopped reports a time stop.
    let stop_reason =
        (!reached_fixpoint).then(|| stop_policy.reason().unwrap_or(StopReason::Timeout));
    if reached_fixpoint {
        log::info!("index fixpoint reached in {fixpoint_secs:.1} s");
    } else if ran_to_fixpoint {
        log::warn!(
            "index fixpoint reached in {fixpoint_secs:.1} s, but treated as stopped (force_partial)"
        );
    } else {
        log::warn!(
            "index run stopped ({stop_reason:?}) after {fixpoint_secs:.1} s without reaching \
             fixpoint; results and stats below are PARTIAL"
        );
    }
    stats.profile.reached_fixpoint = reached_fixpoint;
    stats.profile.timeout_secs =
        (index_timeout != Duration::MAX).then_some(index_timeout.as_secs());
    stats.profile.memory_limit_bytes = index_memory_limit;
    stats.profile.stop_reason = stop_reason;
    stats.profile.stop_footprint_bytes = stop_policy.stop_footprint_bytes();
    stats.profile.fixpoint_secs = fixpoint_secs;

    // The settlement runs to completion, outside the stop policy: it is small beside the
    // fixpoint, and a stopped run's partial conditions are settled as a finished one's are.
    let settle_start = Instant::now();
    let settle = h.settle();
    stats.profile.settle_secs = settle_start.elapsed().as_secs_f64();
    log::info!(
        "index settlement: {} rows in {:.1} s",
        settle.settle.len(),
        stats.profile.settle_secs
    );

    let summary = output::summary(&h);
    let mut assign_like = output::assign(&h);
    let global_flow = global_flow_rows(&assign_like);
    // Saved grouped by function, the global frame (the largest id) last. Sorted after
    // `global_flow_rows`, so that table keeps the relation's order.
    assign_like.sort_unstable_by_key(|r| r.0);
    let resolved_call = output::resolved_call(&h);
    let intent_pair = output::intent_pair(&h);
    let conditional = output::conditional(&h, &settle);
    drop(settle);
    let (deep_summary, deep_assign) = deep::output(&h);
    deep::record(&h, &mut stats.profile, id_map);

    stats.final_summary = summary.len();
    stats.final_assign_like = assign_like.len();
    stats.final_resolved_call = resolved_call.len();
    stats::collect(
        &h,
        &scc_times,
        &mut stats,
        id_map,
        reached_fixpoint,
        force_partial,
        interned,
        config.fixpoint_threads,
    );
    stats.log();

    let result = IndexResult {
        summary,
        assign_like,
        resolved_call,
        intent_pair,
        paths,
        external_function: rest.external_function,
        global_flow,
        deep_summary,
        deep_assign,
        cond_edge: conditional.cond_edge,
        cond_call: conditional.cond_call,
        cond_guard: conditional.cond_guard,
        settle: conditional.settle,
        stats,
    };
    (result, h)
}
