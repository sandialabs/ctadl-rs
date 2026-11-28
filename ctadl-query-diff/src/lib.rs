//! Compares two SARIF files written by `ctadl query`, by content: their results, their
//! execution notifications, their invocations' statuses and the queries their runs answered.
//!
//! The parser reads each file into `sarif_canon`'s raw runs, over atoms that one [`Atoms`]
//! table shares between both files, keeping only the fields the comparison uses.
//! `sarif_canon` turns those into canonical results, sorted by its verified order, and
//! [`multiset_diff`](multiset_diff::multiset_diff) compares the two sorted multisets under that
//! same order. Only the sampled differences are ordered by their printed form. The same parse
//! gives each notification, each status and each run's query as one canonical JSON string,
//! and those are compared as sorted multisets of strings, under every mode.
//!
//! Under [`Mode::LabelPairs`] the path results, those of [`ENDPOINTS_RULE`] and kind `fail`,
//! are taken out of the parsed runs before the rest is made canonical. Each gives up its
//! `taintLabels` and `sinkLabels` and is dropped, and only the distinct pairs of lists are
//! kept. From those `sarif_canon` forms the label pairs the file witnesses, sorted and without
//! repeats, or refuses the file if a path result lacks either list. The two files' pairs are
//! compared as sets under that order. The rest of each file is compared as in the full
//! comparison.

mod atoms;
mod driver;
mod parse;
mod render;
mod report;
#[cfg(test)]
mod tests;

use std::fmt;
use std::path::PathBuf;

pub use atoms::Atoms;
pub use diff_report::{Sample, Samples};
pub use driver::{ENDPOINTS_RULE, Mode, Options, diff_query};
pub use parse::{Error as ParseError, Owner as PropertyOwner, Parsed, read_runs};
pub use report::{LabelPairs, Report};
pub use sarif_canon::types::Error as CanonError;

/// Why two SARIF files could not be compared: one of them could not be read, has a result with
/// no canonical form, or, when label pairs are compared, has a path result that does not say
/// which label pairs it witnesses.
#[derive(Debug)]
pub struct Error {
    /// The file the error is about, as given.
    pub file: PathBuf,
    pub kind: ErrorKind,
}

#[derive(Debug)]
pub enum ErrorKind {
    /// The file is unreadable, not SARIF, or holds a property of the wrong shape.
    Parse(ParseError),
    /// A result cannot be made canonical.
    Canon(CanonError),
    /// A path result lacks `property`, `taintLabels` or `sinkLabels`, so the file does not say
    /// which label pairs it witnesses. `sinkLabels` is named when some path result lacks it.
    NoLabels { property: &'static str },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.file.display())?;
        match &self.kind {
            ErrorKind::Parse(e) => write!(f, "{e}"),
            ErrorKind::Canon(CanonError::OutOfRange) => f.write_str(
                "a logical location index is past the end of the run's `logicalLocations`",
            ),
            ErrorKind::Canon(CanonError::NotIncreasing) => {
                f.write_str("a thread flow's `executionOrder` values do not increase")
            }
            ErrorKind::Canon(CanonError::EmptyFlow) => f.write_str("a thread flow has no steps"),
            ErrorKind::NoLabels { property } => write!(
                f,
                "a {ENDPOINTS_RULE} result has no `{property}`, so the file does not say which \
                 label pairs it witnesses"
            ),
            ErrorKind::Canon(CanonError::NoLabels) => {
                f.write_str("a path result has no `taintLabels` or no `sinkLabels`")
            }
        }
    }
}

// The message already includes the parse error's own cause, so there is no `source`.
impl std::error::Error for Error {}
