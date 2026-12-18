//! The integration tests, as one binary: each file under `tests/` would otherwise be its own
//! binary, and every one of them links all of `ctadl-ascent` and its dependencies.

mod common;

mod bridging_end_to_end;
mod bridging_models;
mod class_predicates;
mod cli;
mod default_models;
mod determinism;
mod diff_index;
mod diff_query;
mod dispatch_models;
mod flowy_tests;
mod global_ports;
mod jni_summary;
mod json_error_handling;
mod local_ports;
mod lua_model_externals;
mod migration_equivalence;
mod mixed_directory;
mod model_check;
mod models_loading;
mod multi_import_sarif;
mod port_semantics;
mod query_contract;
mod reference_parity;
mod sarif_uris;
mod shipped_deep_defaults;
mod simple_deep;
mod simple_engine;
mod simple_models;
mod step_props;
mod store_relocation;
mod xapk_bundle;
