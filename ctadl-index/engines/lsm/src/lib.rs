//! The index engine on one thread, with its largest relations in LSM stores
//! (`Storage::Lsm`): `ctadl_index::index_engine::index_rules` under `ascent!`. Each engine is its
//! own crate so that the engines compile in parallel.

// The `ascent!` block expands to code that trips several style lints (`.clone()` on Copy types,
// auto-borrows, unit-valued lets, and Default field reassignment). These are artifacts of the
// macro's generated code, not the hand-written rules.
#![allow(
    clippy::clone_on_copy,
    clippy::needless_borrow,
    clippy::let_unit_value,
    clippy::field_reassign_with_default
)]

use ctadl_index::index_engine::rules_prelude::*;
use ctadl_index::index_engine::{EngineInput, IndexResult};

ctadl_index::lsm_engine!(ascent::ascent, LsmIndexProg, cond_trie);

/// Runs the index rules to fixpoint on the calling thread.
pub fn run(input: EngineInput<'_>) -> IndexResult {
    ctadl_index::run_engine!(LsmIndexProg, input)
}
