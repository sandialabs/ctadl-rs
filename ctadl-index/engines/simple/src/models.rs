//! Models and external functions, attached to the analysis's relations.
//!
//! A model summary, and a `--summary` project's imported summary, is a published flow of its
//! function: it is seeded into `pub_edge`, holding always, and the analysis instantiates it at
//! each call as it does a body's summary. No rule is added. A summary row carries no tag or
//! constant, so nothing is seeded into `pub_points`. An imported project's flows between
//! globals are edges of the global frame.

use ctadl_index::facts::{FlowVariable, GLOBAL_FRAME, Root, RootKind};
use ctadl_index::index_engine::{FunctionSummary, GlobalFlow};

use crate::access_path::AccessPath;
use crate::analysis::HybridAnalysis;
use crate::cond::Conds;

/// Seeds the models' summaries and a `--summary` project's flows between globals into the
/// analysis, before its run. Each row is seeded once: a summary given twice (a model and an
/// import of it) is one row.
pub fn seed(
    h: &mut HybridAnalysis,
    mut summary: Vec<FunctionSummary>,
    mut global_flow: Vec<GlobalFlow>,
) {
    summary.sort_unstable();
    summary.dedup();
    h.pub_edge
        .extend(summary.into_iter().map(|(f, n1, p1, n2, p2)| {
            (
                f,
                AccessPath::with_accessors(root_variable(n1), p1),
                AccessPath::with_accessors(root_variable(n2), p2),
                Conds::always(),
            )
        }));

    global_flow.sort_unstable();
    global_flow.dedup();
    h.edge
        .extend(global_flow.into_iter().map(|(g1, p1, g2, p2)| {
            (
                GLOBAL_FRAME,
                AccessPath::with_accessors(FlowVariable::global(g1), p1),
                AccessPath::with_accessors(FlowVariable::global(g2), p2),
                Conds::always(),
            )
        }));
}

/// The variable root `r` is in its own function: a formal (a return slot is a negative one) or
/// a global.
fn root_variable(r: Root) -> FlowVariable {
    match r.kind() {
        RootKind::Formal(i) => FlowVariable::formal_index(i),
        RootKind::Global(g) => FlowVariable::global(g),
        RootKind::Site(s) => {
            unreachable!("{s} in a summary: a site root is only in a deep summary")
        }
    }
}
