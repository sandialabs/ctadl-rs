//! Models and external functions, attached to the analysis's relations.

use ctadl_index::index_engine::{FunctionSummary, GlobalFlow};

use crate::analysis::HybridAnalysis;

/// Seeds the models' summaries and a `--summary` project's flows between globals into the
/// analysis, before its run. Nothing yet: no model is seeded.
pub fn seed(
    _h: &mut HybridAnalysis,
    _summary: Vec<FunctionSummary>,
    _global_flow: Vec<GlobalFlow>,
) {
}
