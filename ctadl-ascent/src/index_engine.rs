//! The index engine: everything in [`ctadl_index::index_engine`], plus [`taint_index`] and
//! [`taint_index_with_config`], which run it. The engine is a crate of its own that depends on
//! `ctadl-index`, so these two live here, downstream of it.
//!
//! ```
//! use ctadl_ascent::index_engine::{IndexFacts, taint_index};
//! use ctadl_ascent::index_engine::source_info::IndexSourceInfo;
//! use ctadl_ascent::facts::Function;
//! let mut facts = IndexFacts::default();
//! let mut source_info = IndexSourceInfo::default();
//! // ... generate facts
//! let name_id = source_info.sites.get_or_add_function(Function("name".into()));
//! // ... save the source_info
//! let result = taint_index(facts);
//! ```

pub use ctadl_index::index_engine::*;

use crate::facts::{FlowVariable, IdMap};

/// Creates a data flow graph for taint analysis.
pub fn taint_index(facts: IndexFacts) -> IndexResult {
    taint_index_with_config(facts, IndexConfig::default(), None)
}

/// Creates a data flow graph for taint analysis, under `config`, with the engine it names.
pub fn taint_index_with_config(
    facts: IndexFacts,
    config: IndexConfig,
    id_map: Option<&IdMap>,
) -> IndexResult {
    let engine = config.engine;
    let input = EngineInput::new(facts, config, id_map);
    let result = match engine {
        Engine::Legacy => ctadl_index_serial::run(input),
        Engine::Simple => ctadl_index_simple::engine::run(input),
    };
    log::trace!("index result: {}", result.display(id_map));
    log::debug!(
        "flow variable size: {}",
        std::mem::size_of::<FlowVariable>()
    );
    result
}
