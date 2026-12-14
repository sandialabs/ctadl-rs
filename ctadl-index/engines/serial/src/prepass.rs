//! What this engine derives from the facts before its fixpoint, beyond the shared
//! [`EngineInput`]: the seed of `assign_like`, `prog_store` and `alias_of_formal`.

use ascent::ascent_run;
use ctadl_index::index_engine::rules_prelude::*;
use ctadl_index::index_engine::{AssignLikeRow, EngineInput, phys_footprint_mb, unpack_site};

/// The relations this engine seeds from the facts, and the fact counts its stats compare the
/// result against.
pub(crate) struct Seeds {
    pub assign_like: Vec<AssignLikeRow>,
    pub prog_store: Vec<(FunctionId, FlowVariable, Path)>,
    pub alias_of_formal: Vec<(FunctionId, FlowVariable, Root)>,
    pub initial_assign: usize,
    pub initial_call_target_assign: usize,
    pub initial_summary: usize,
    pub initial_formals: usize,
}

impl Seeds {
    /// Takes `assign` and `global_flow` out of `input.facts`: they are in `assign_like`.
    pub(crate) fn take_from(input: &mut EngineInput<'_>) -> Self {
        let facts = &mut input.facts;
        let initial_assign = facts.assign.len();
        let initial_call_target_assign = facts.call_target_assign.len();
        let initial_summary = facts.summary.len();
        let initial_formals = facts.formal_param.len();

        // Whole-variable copies (`x = y`, both sides empty path) from the ORIGINAL program
        // assignments only -- NOT the derived `assign_like` closure (which also contains
        // inter-procedural argument copies and summary-induced edges). Used to compute
        // `alias_of_formal` for the aliasing summary rule.
        let copy_edge: Vec<_> = facts
            .assign
            .iter()
            .filter(|(_, dst, src)| dst.1.is_empty() && src.1.is_empty())
            .map(|(site, dst, src)| (unpack_site(site).func_id, dst.0, src.0))
            .collect();
        log::debug!(
            "[mem cp] + copy_edge ({} rows): {:.1} MB",
            copy_edge.len(),
            phys_footprint_mb()
        );
        // Assignments from the original program whose destination path is non-empty.
        let prog_store: Vec<_> = facts
            .assign
            .iter()
            .filter(|(_, dst, _)| !dst.1.is_empty())
            .map(|(site, dst, _)| (unpack_site(site).func_id, dst.0, dst.1))
            .collect();
        log::debug!(
            "[mem cp] + prog_store ({} rows): {:.1} MB",
            prog_store.len(),
            phys_footprint_mb()
        );
        let mut assign_like: Vec<_> = std::mem::take(&mut facts.assign)
            .into_iter()
            .map(|(site, dst, src)| (unpack_site(&site).func_id, dst.0, dst.1, src.0, src.1))
            .collect();
        // A `--summary` project's program-level flows are edges of the global frame.
        assign_like.extend(std::mem::take(&mut facts.global_flow).into_iter().map(
            |(dst, p1, src, p2)| {
                (
                    GLOBAL_FRAME,
                    FlowVariable::global(dst),
                    p1,
                    FlowVariable::global(src),
                    p2,
                )
            },
        ));
        // Semantics: S10's copies `p_i = a_i` and `r = ret`, written as edges in both directions
        // between the actual and the call-arg vertex. The reverse edge stands for S8's backward
        // rule through the copy, filtered by `isout` and the formal's `FormalType`:
        // `SharedFields` is S8's "the empty suffix moves forward only". `Shared` also writes the
        // whole variable back ("shared formals" row, adds), and `Copied` writes nothing back
        // ("copied formals" row, loses). They are facts, so they are built here, straight into
        // `assign_like`'s seed, rather than derived in the fixpoint and merged through its delta.
        assign_like.reserve(2 * facts.actual_param.len());
        for (site, n, FlowVertex(v, p, ..)) in &facts.actual_param {
            let InsnSiteId { func_id, insn_id } = unpack_site(site);
            let cv = call_arg!(insn_id, *n);
            assign_like.push((func_id, *v, *p, cv, Path::empty()));
            assign_like.push((func_id, cv, Path::empty(), *v, *p));
        }
        log::debug!(
            "[mem cp] + assign_like ({} rows, facts.assign consumed): {:.1} MB",
            assign_like.len(),
            phys_footprint_mb()
        );
        let alias_of_formal = compute_alias_of_formal(&facts.formal_param, copy_edge);
        log::debug!(
            "[mem cp] + alias_of_formal ({} rows), about to enter ascent_run: {:.1} MB",
            alias_of_formal.len(),
            phys_footprint_mb()
        );
        Seeds {
            assign_like,
            prog_store,
            alias_of_formal,
            initial_assign,
            initial_call_target_assign,
            initial_summary,
            initial_formals,
        }
    }
}

/// Computes `alias_of_formal`: the whole-variable copy-closure of the formals and globals over
/// ORIGINAL program copies. A variable `v` aliases formal `i` (in function `f`) when `v` is
/// reachable FROM `f`'s formal `i`, following whole-variable copies (`copy_edge`) present in the
/// original program in the direction of assignment only. The closure is inclusion-based
/// (Andersen-style), not unification-based (Steensgaard-style): a copy `dst = src` lets `dst`
/// inherit `src`'s formal-aliases and never the reverse, so a formal's alias set only ever grows
/// downstream of the formal itself.
///
/// This depends only on `formal_param` and `copy_edge`, so it is computed in its own small fixpoint
/// BEFORE the main ascent. Doing so keeps `copy_edge` out of the main engine entirely (one fewer
/// relation + index there) and lets the aliasing summary rule consume `alias_of_formal` as a plain
/// pre-populated input.
fn compute_alias_of_formal(
    formal_param: &[(FunctionId, FlowVariable, FormalType)],
    mut copy_edge: Vec<(FunctionId, FlowVariable, FlowVariable)>,
) -> Vec<(FunctionId, FlowVariable, Root)> {
    // Base case: a formal whole-aliases itself. A `Copied` formal shares nothing with the caller,
    // so a store through it or its aliases is no summary, and it gets no aliases at all. A
    // global copied in a function aliases itself there too.
    let mut alias_base: Vec<_> = formal_param
        .iter()
        .filter(|(_, _, ty)| *ty != FormalType::Copied)
        .filter_map(|(infunc, v1, _)| v1.as_formal().map(|i| (*infunc, *v1, Root::formal(i))))
        .collect();
    alias_base.extend(
        copy_edge
            .iter()
            .filter_map(|(f, _, src)| src.as_global().map(|g| (*f, *src, Root::global(g)))),
    );
    alias_base.sort_unstable();
    alias_base.dedup();
    // Keep only the copies that flow AWAY from a formal.
    let before = copy_edge.len();
    copy_edge.retain(|(_, dst, _)| dst.as_formal().is_none());
    log::debug!(
        "alias_of_formal: dropped {} formal-destination copy edges ({} of {} retained)",
        before - copy_edge.len(),
        copy_edge.len(),
        before
    );
    let pre = ascent_run! {
        relation alias_of_formal(FunctionId, FlowVariable, Root) = alias_base;
        relation copy_edge(FunctionId, FlowVariable, FlowVariable) = copy_edge;
        // A destination of an original copy inherits the source's formal-aliases. Recursive
        // relation FIRST so the join drives by the `alias_of_formal` delta and probes `copy_edge`
        // via its `0_2` index, rather than re-scanning all of `copy_edge` each iteration.
        alias_of_formal(infunc, dst, i) <--
            alias_of_formal(infunc, src, i),
            copy_edge(infunc, dst, src);
    };
    pre.alias_of_formal
}
