//! The index engine: `ctadl_index::index_engine::{index_rules, hybrid_inlining_rules}` under
//! `ascent!`, on one thread.

// The `ascent!` block expands to code that trips several style lints (`.clone()` on Copy types,
// auto-borrows, unit-valued lets, and Default field reassignment). These are artifacts of the
// macro's generated code, not the hand-written rules.
#![allow(
    clippy::clone_on_copy,
    clippy::needless_borrow,
    clippy::let_unit_value,
    clippy::field_reassign_with_default
)]

mod diagnostics;
mod dump;
mod prepass;

use ascent::ascent;
use ctadl_index::index_engine::rules_prelude::*;
use ctadl_index::index_engine::{CallTargetAssignLikeRow, EngineInput, IndexResult};

ascent! {
    #![measure_rule_times]
    #![generate_run_timeout]
    struct IndexProg;
    include_source!(ctadl_index::index_engine::index_rules);
    include_source!(ctadl_index::index_engine::hybrid_inlining_rules);
}

/// Relations this engine derives that the index does not save. Tests read them.
#[derive(Debug, Clone, Default)]
pub struct UnsavedRelations {
    /// The call targets each vertex holds.
    pub call_target_assign_like: Vec<CallTargetAssignLikeRow>,
    /// The constant strings each vertex holds, in an intent frame.
    pub const_reaches: Vec<(FunctionId, FlowVariable, Path, Str)>,
}

/// Runs the index rules to fixpoint on the calling thread. See [`run_with_unsaved`].
pub fn run(input: EngineInput<'_>) -> IndexResult {
    run_with_unsaved(input).0
}

/// Runs the index rules to fixpoint on the calling thread: seeds the program from `input` and
/// this engine's own pre-pass, runs it, logs what it found, and returns the [`IndexResult`] with
/// the [`UnsavedRelations`].
//
// Relation inputs are set here rather than as inline `= <init>` initializers, because the
// declared struct's `Default::default()`, where ascent would place those, has no access to
// these locals.
pub fn run_with_unsaved(mut input: EngineInput<'_>) -> (IndexResult, UnsavedRelations) {
    let seeds = prepass::Seeds::take_from(&mut input);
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
    let mut prog = IndexProg::default();
    prog.formal_param = facts.formal_param.into_iter().collect();
    prog.actual_param = facts.actual_param.into_iter().collect();
    prog.call = call.into_iter().collect();
    prog.call_target_assign = facts
        .call_target_assign
        .into_iter()
        .map(|(site_id, vx, obj)| {
            let ctadl_index::facts::InsnSiteId { func_id, .. } =
                ctadl_index::index_engine::unpack_site(&site_id);
            (func_id, vx, obj)
        })
        .collect();
    prog.callee_info = facts
        .callee_info
        .into_iter()
        .map(|(site_id, vx, dispatch_key)| {
            let ctadl_index::facts::InsnSiteId { func_id, insn_id } =
                ctadl_index::index_engine::unpack_site(&site_id);
            (func_id, insn_id, vx.0, vx.1, dispatch_key)
        })
        .collect();
    prog.callee_resolvents = facts.callee_resolvents.into_iter().collect();
    prog.summary =
        ctadl_index::index_engine::distinct_seed(facts.summary.into_iter().map(
            |(f, n1, p1, n2, p2)| (f, n1, p1, n2, p2, ctadl_index::index_engine::Cond::Always),
        ));
    prog.deep_summary = facts.deep_summary.to_vec();
    let deep_on = ctadl_index::index_engine::site::DeepOn::default();
    if !facts.deep_summary.is_empty() {
        prog.deep_on = vec![(deep_on.clone(),)].into_iter().collect();
    }
    prog.const_str_assign = facts
        .const_str_assign
        .into_iter()
        .map(|(site_id, vx, value)| {
            let ctadl_index::facts::InsnSiteId { func_id, .. } =
                ctadl_index::index_engine::unpack_site(&site_id);
            (func_id, vx.0, vx.1, value)
        })
        .collect();
    prog.intent_frame = facts.intent_frame.into_iter().collect();
    prog.intent_send = facts.intent_send.into_iter().collect();
    prog.intent_filter = facts.intent_filter.into_iter().collect();
    prog.intent_component = facts.intent_component.into_iter().collect();
    let force_partial = config.force_partial;
    prog.config = vec![(config,)].into_iter().collect();
    prog.assign_like =
        ctadl_index::index_engine::distinct_seed(seeds.assign_like.into_iter().map(
            |(f, v1, p1, v2, p2)| (f, v1, p1, v2, p2, ctadl_index::index_engine::Cond::Always),
        ));
    prog.prog_store = seeds.prog_store.into_iter().collect();
    prog.alias_of_formal = seeds.alias_of_formal.into_iter().collect();
    prog.paths = paths.to_vec();
    prog.path_set = vec![(path_set.clone(),)].into_iter().collect();
    // `fnptr_call` compares against `C`'s handle: intern it here, not mid-run.
    ctadl_index::facts::CallDispatchKey::c();

    let interned_before =
        ctadl_index::index_engine::profile::MemoryProfile::frozen_interner_entries();
    let fixpoint_start = std::time::Instant::now();
    let mut stop_policy =
        ctadl_index::index_engine::stop::StopPolicy::new(index_timeout, index_memory_limit);
    let ran_to_fixpoint = prog.run_until(|| {
        stop_policy
            .check(
                fixpoint_start.elapsed(),
                ctadl_index::index_engine::footprint_bytes,
            )
            .is_some()
    });
    let reached_fixpoint = ran_to_fixpoint && force_partial.is_none();
    let fixpoint_secs = fixpoint_start.elapsed().as_secs_f64();
    // A run that `force_partial` treats as stopped reports a time stop.
    let stop_reason = (!reached_fixpoint).then(|| {
        stop_policy
            .reason()
            .unwrap_or(ctadl_index::index_engine::stop::StopReason::Timeout)
    });
    let stop_footprint_bytes = stop_policy.stop_footprint_bytes();
    #[cfg(debug_assertions)]
    diagnostics::assert_admissible(
        &path_set,
        &prog.critical_summary,
        &prog.locals,
        &prog.assign_like,
    );
    let interned_after =
        ctadl_index::index_engine::profile::MemoryProfile::frozen_interner_entries();
    if reached_fixpoint {
        log::info!("index fixpoint reached in {fixpoint_secs:.1} s");
    } else if ran_to_fixpoint {
        log::warn!(
            "index fixpoint reached in {fixpoint_secs:.1} s, but treated as stopped (force_partial)"
        );
    } else if let (Some(limit), Some(footprint)) = (index_memory_limit, stop_footprint_bytes) {
        log::warn!(
            "index run stopped at its memory limit ({:.1} GiB; footprint {:.1} GiB) without \
             reaching fixpoint; results and stats below are PARTIAL",
            limit as f64 / (1u64 << 30) as f64,
            footprint as f64 / (1u64 << 30) as f64,
        );
    } else {
        log::warn!(
            "index run TIMED OUT after {:?} without reaching fixpoint; results and stats below are PARTIAL",
            index_timeout
        );
    }
    log::debug!(
        "[mem cp] ascent_run returned (transient input buffers dropped): {:.1} MB",
        ctadl_index::index_engine::phys_footprint_mb()
    );
    log::debug!("index scc times: {}", prog.scc_times_summary());
    // Every relation's tuple count, straight from ascent's own generated summary. This
    // is the census the rule-time ranking is normalized against (time per tuple), so it
    // has to cover ALL relations. The counts describe the fixpoint's state at the moment it
    // stopped -- which, under `CTADL_INDEX_TIMEOUT_SECS`, is the partial state we are trying
    // to characterize.
    log::debug!(
        "[relsizes] index relation sizes:\n{}",
        prog.relation_sizes_summary()
    );
    let has_deep_sites = !prog.deep_assign.is_empty();
    let conditional_locals = ctadl_index::index_engine::conditional_count(&prog.locals);
    let conditional_assign_like = ctadl_index::index_engine::conditional_count(&prog.assign_like);
    log::debug!(
        "[relsizes] conditional rows: assign_like {}, locals {}",
        conditional_assign_like,
        conditional_locals,
    );
    let mut profile = ctadl_index::index_engine::profile::IndexProfile {
        reached_fixpoint,
        timeout_secs: (index_timeout != std::time::Duration::MAX)
            .then_some(index_timeout.as_secs()),
        memory_limit_bytes: index_memory_limit,
        stop_reason,
        stop_footprint_bytes,
        fixpoint_secs,
        ..ctadl_index::index_engine::profile::IndexProfile::from_summaries(
            &prog.relation_sizes_summary(),
            &prog.scc_times_summary(),
        )
    };
    log::debug!(
        "[mem cp] after relation census (nothing drained yet): {:.1} MB",
        ctadl_index::index_engine::phys_footprint_mb()
    );
    profile.memory.fixpoint_interned = interned_after
        .into_iter()
        .map(|(name, n)| (name, n - interned_before[name]))
        .collect();
    profile.memory.interned.insert(
        "PathSet",
        ctadl_index::index_engine::profile::Stats {
            entries: path_set.len(),
            bytes: path_set.bytes(),
        },
    );
    // Counted only on a stopped run, so a run that reaches its fixpoint pays nothing.
    let heavy = (!reached_fixpoint).then(|| {
        let scan_start = std::time::Instant::now();
        let rows = ctadl_index::index_engine::locals_rows_by_function(
            &prog.locals,
            id_map.map_or(0, |m| m.functions().count()),
        );
        let total = rows.total();
        let found = ctadl_index::index_engine::heavy_functions(
            &rows,
            force_partial.unwrap_or(ctadl_index::index_engine::HEAVY_MIN_ROWS),
        );
        let functions: Vec<_> = found
            .functions
            .iter()
            .map(|&(function, rows)| ctadl_index::index_engine::HeavyFunction {
                function,
                name: ctadl_index::index_engine::func_name(id_map, function).to_string(),
                rows,
            })
            .collect();
        log::info!(
            "counted each function's locals rows in {:.2} s: {total} rows, {} heavy, top share {:?}%",
            scan_start.elapsed().as_secs_f64(),
            functions.len(),
            found.top_share_percent,
        );
        (total, functions, found.top_share_percent)
    });
    let (locals_total, heavy_functions, top_share_percent) = heavy.unwrap_or_default();
    profile.heavy_functions = heavy_functions
        .iter()
        .map(
            |h| ctadl_index::index_engine::profile::HeavyFunctionProfile {
                name: h.name.clone(),
                rows: h.rows,
                share_percent: (h.rows as u128 * 100 / locals_total as u128) as u32,
            },
        )
        .collect();
    profile.site_out_scans = deep_on.scans();
    if has_deep_sites {
        let (always, conditional) = ctadl_index::index_engine::site_source_counts(&prog.locals);
        profile.site_source_locals_always = Some(always);
        profile.site_source_locals_conditional = Some(conditional);
        profile.max_sites_per_function = Some(ctadl_index::index_engine::max_sites_per_function(
            prog.deep_assign.iter(),
        ));
    }
    if has_deep_sites || !facts.deep_summary.is_empty() {
        use ctadl_index::index_engine::deep_counts;
        deep_counts::record(
            &deep_counts::DeepRelations {
                deep_summary: &prog.deep_summary,
                deep_assign: &prog.deep_assign,
                call_site: &deep_counts::MapRows::new(
                    &prog.call_site,
                    |&(caller, insn, callee, c)| Some((caller, insn, callee, c.is_always())),
                ),
                deep_under: &prog.deep_under,
                deep_above: &prog.deep_above,
                deep_out: &prog.deep_out,
                site_out: &prog.site_out,
                formal_param: &prog.formal_param,
                points: &deep_counts::MapRows::new(&prog.locals, |&(f, x, p, n, q, c)| {
                    Some((f, x, p, n, q, c.is_always()))
                }),
                path_set: &path_set,
                id_map,
            },
            &mut profile,
        );
    }
    if let Some(mut dump) = ctadl_index::index_engine::dump::RelationDump::from_env(id_map) {
        dump::dump_relations(&mut dump, &prog);
        let relations = ctadl_index::index_engine::profile::parse_relation_sizes(
            &prog.relation_sizes_summary(),
        );
        dump.finish(relations.keys().map(String::as_str));
    }
    let call_target_assign_like_out = std::mem::take(&mut prog.call_target_assign_like);
    log::trace!(
        "hybrid inlining relations:\n{}",
        diagnostics::HybridInliningRelations {
            critical_summary: &prog.critical_summary,
            resolvent: &prog.resolvent,
            call_target_assign_like: &call_target_assign_like_out,
            assign_like: &prog.assign_like,
            locals: &prog.locals,
            summary: &prog.summary,
            id_map,
        }
    );

    let mut assign_like_out = ctadl_index::index_engine::always_rows(&prog.assign_like);
    let summary_out = ctadl_index::index_engine::always_rows(&prog.summary);
    let global_flow_out = ctadl_index::index_engine::global_flow_rows(&assign_like_out);
    // Saved grouped by function, so a reader can find one function's rows without the
    // whole table. The order within a function is the relation's; nothing relies on it.
    // Sorted after `global_flow_rows` so that table keeps the relation's order.
    assign_like_out.sort_unstable_by_key(|r| r.0);
    let deep_assign_out = ctadl_index::index_engine::distinct_rows(prog.deep_assign.iter());

    let stats = ctadl_index::index_engine::IndexStats {
        profile,
        initial_assign: seeds.initial_assign,
        final_assign_like: assign_like_out.len(),
        initial_formals: seeds.initial_formals,
        final_points: prog.locals.len() - conditional_locals,
        initial_call_target_assign: seeds.initial_call_target_assign,
        final_call_target_assign_like: call_target_assign_like_out.len(),
        initial_summary: seeds.initial_summary,
        final_summary: summary_out.len(),
        num_functions,
        num_variables,
        reached_variables: ctadl_index::index_engine::reached_variables(&prog.locals),
        initial_callee_info: prog.callee_info.len(),
        final_resolved_call: prog.resolved_call.len(),
        hybrid_critical_summary: prog.critical_summary.len(),
        hybrid_resolvent: prog.resolvent.len(),
        conditional_assign_like,
        conditional_points: conditional_locals,
        conditional_summary: ctadl_index::index_engine::conditional_count(&prog.summary),
        heavy_functions,
        points_total: locals_total,
        top_share_percent,
        // The simple engine's relations.
        final_resolve: 0,
        final_demand: 0,
        final_raw: 0,
    };
    stats.log();
    if stats.conditional_points > 0 {
        log::debug!(
            "{}",
            diagnostics::context_histogram(&prog.locals, &prog.resolvent, id_map).trim_end()
        );
    }

    let result = IndexResult {
        summary: summary_out,
        assign_like: assign_like_out,
        resolved_call: prog.resolved_call.into_iter().collect(),
        intent_pair: prog.intent_pair.into_iter().collect(),
        paths: prog.paths.into_iter().collect(),
        external_function: facts.external_function,
        global_flow: global_flow_out,
        deep_summary: ctadl_index::index_engine::distinct_rows(prog.deep_summary.iter()),
        deep_assign: deep_assign_out,
        stats,
    };
    let unsaved = UnsavedRelations {
        call_target_assign_like: call_target_assign_like_out,
        const_reaches: prog.const_reaches.into_iter().collect(),
    };
    (result, unsaved)
}
