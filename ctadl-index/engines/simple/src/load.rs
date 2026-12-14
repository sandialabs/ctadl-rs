//! The loader: ctadl's index facts into the analysis's program.

use ctadl_index::facts::schema::globals;
use ctadl_index::facts::{FunctionId, InsnId};
use ctadl_index::index_engine::{FunctionSummary, GlobalFlow, IndexFacts};

use crate::ir::Program;

/// The facts the run needs after loading, which no relation of [`Program`] holds.
#[derive(Debug, Default)]
pub struct Rest {
    /// The models' summaries.
    pub summary: Vec<FunctionSummary>,
    /// The models' deep summaries.
    pub deep_summary: Vec<FunctionSummary>,
    /// The functions with no body ctadl can see.
    pub external_function: Vec<(FunctionId,)>,
    /// The project's globals.
    pub globals: Vec<globals::Record>,
    /// The flows between global paths a `--summary` project brings.
    pub global_flow: Vec<GlobalFlow>,
}

/// The program `facts` encode, and the facts the run needs beside it. `call` is `facts.call`
/// unpacked into `(caller, insn, callee)`, as the engine receives it.
///
/// Takes the facts by value, so that each row moves into the program rather than being copied.
pub fn load(facts: IndexFacts, call: Vec<(FunctionId, InsnId, FunctionId)>) -> (Program, Rest) {
    let _ = (facts, call);
    todo!()
}
