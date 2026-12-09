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
//! Under [`Mode::Pairs`] the path results, those of [`PATH_RULE`] and kind `fail`, and the
//! absorbing results, those of [`ABSORBING_RULE`] and kind `review`, are taken out of the
//! parsed runs before the rest is made canonical. Each gives up its `source` and its `sink`, or
//! the callee and argument of its `absorbed`, and is dropped at once. The ends the form of the
//! files' query keeps are made canonical, sorted by `sarif_canon`'s verified order on ends and
//! numbered, equal ends alike, and the absorptions are numbered after them, equal absorptions
//! alike; a result's connection is then a pair of numbers, a side `None` where the form drops
//! it.
//! From the distinct connections `sarif_canon` forms the sorted sequence without repeats that it
//! forms for label pairs, and the two files' connections are compared as sets under that order.
//! The rest of each file is compared as [`Mode::Pairs`] says.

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
pub use driver::{ABSORBING_RULE, Mode, Options, PATH_RULE, diff_query};
pub use parse::{
    Error as ParseError, Form, Owner as PropertyOwner, Parsed, RunForm, read_runs, right_relation,
};
pub use report::{Connections, Report};
pub use sarif_canon::types::Error as CanonError;

/// Why two SARIF files could not be compared: one of them could not be read, has a result with
/// no canonical form, or, compared by connections, lacks what they are read from.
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
    /// Compared by connections, a path result has no `source` or no `sink`, or an absorbing
    /// result no `source` or no `absorbed`.
    MissingEnd,
    /// Compared by connections, a run records a query without `eachSource` or `eachSink`.
    MissingForm,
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
            ErrorKind::MissingEnd => f.write_str(
                "a path result has no `source` or no `sink` property, as in a file an older \
                 `ctadl query` wrote, or an absorbing result no `source` or no `absorbed`; \
                 `--strict` compares it",
            ),
            ErrorKind::MissingForm => f.write_str(
                "a run's `query` property has no `eachSource` or no `eachSink`, as in a file an \
                 older `ctadl query` wrote; `--strict` compares it",
            ),
        }
    }
}

// The message already includes the parse error's own cause, so there is no `source`.
impl std::error::Error for Error {}
