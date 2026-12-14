//! The index engine: runs the analysis on index facts and returns the saved tables.

use ctadl_index::index_engine::{EngineInput, IndexResult};

/// Runs the analysis on `input` and returns the tables the index saves.
pub fn run(input: EngineInput<'_>) -> IndexResult {
    let _ = input;
    todo!()
}
