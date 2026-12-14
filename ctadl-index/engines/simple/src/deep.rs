//! Deep reads: the rules that summarize reads below a path.

use ascent::ascent_source;
use ctadl_index::index_engine::{AssignLikeRow, FunctionSummary};

use crate::analysis::HybridAnalysis;

// The deep-read rules, which the analysis includes after its own. Empty: no
// rule reads below a path yet.
ascent_source! { deep_rules: }

/// Seeds the deep summaries into the analysis, before its run. Nothing yet: no rule reads them.
pub fn seed(_h: &mut HybridAnalysis, _deep_summary: Vec<FunctionSummary>) {}

/// The saved `deep_summary` and `deep_assign` tables, each distinct. Empty yet.
pub fn output(_h: &HybridAnalysis) -> (Vec<FunctionSummary>, Vec<AssignLikeRow>) {
    (Vec::new(), Vec::new())
}
