//! The simple index engine: a Hybrid Inlining analysis, run on ctadl's index facts.

// The `ascent!` block expands to code that trips several style lints (`.clone()` on Copy types,
// auto-borrows and unit-valued lets). These are artifacts of the macro's generated code, not the
// hand-written rules. Default field reassignment is hand-written: `from_program` and `report`
// fill the fields of an Ascent-generated struct, whose private index fields rule out a struct
// literal.
#![allow(
    clippy::clone_on_copy,
    clippy::needless_borrow,
    clippy::let_unit_value,
    clippy::field_reassign_with_default
)]

pub mod access_path;
pub mod analysis;
pub mod cond;
pub mod deep;
pub mod dump;
pub mod engine;
pub mod families;
pub mod figure1;
pub mod figure5;
pub mod grouped;
pub mod ir;
pub mod lat;
pub mod load;
pub mod models;
pub mod names;
pub mod output;
pub mod path_set;
pub mod ptset;
pub mod report;
pub mod small_scan;
pub mod stats;
/// The old-vs-new check of [`cond`] and its microbenchmark's workload.
#[cfg(any(test, feature = "cond-bench"))]
pub mod cond_oracle;
#[cfg(any(test, feature = "cond-bench"))]
pub mod testing;
