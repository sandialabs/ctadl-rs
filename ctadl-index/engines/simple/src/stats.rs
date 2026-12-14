//! Stats, profile and the heavy-function notification for the analysis.

use ctadl_index::facts::IdMap;
use ctadl_index::index_engine::IndexStats;

use crate::analysis::HybridAnalysis;

/// Fills the stats and the profile a finished run can tell from the analysis's relations.
/// `reached_fixpoint` is false when a limit stopped the run. Nothing yet beyond what the engine
/// fills itself.
pub fn collect(
    _h: &HybridAnalysis,
    _stats: &mut IndexStats,
    _id_map: Option<&IdMap>,
    _reached_fixpoint: bool,
) {
}
