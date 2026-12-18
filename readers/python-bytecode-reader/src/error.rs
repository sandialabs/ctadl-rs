//! Errors for parsing the stable bytecode text and for running the serializer.

use thiserror::Error;

/// A failure to parse the stable bytecode text. Both kinds are located, and
/// both are fatal: the peg grammar has no recovery.
#[derive(Debug, Error)]
pub enum ParseError {
    /// The text is not in the format's grammar. `expected` names the tokens
    /// that could have come at `line`:`col` (1-based; columns count chars).
    #[error("{line}:{col}: expected {expected}")]
    Syntax {
        expected: String,
        line: usize,
        col: usize,
    },
    /// The text is in the grammar, but a value does not convert (an integer
    /// that overflows, a bad surrogate pair) or names a version this reader
    /// does not support, or `code_object` blocks nest deeper than
    /// [`MAX_NESTING`](crate::MAX_NESTING). Located like `Syntax`, at the
    /// value's first char or the first block too deep.
    #[error("{line}:{col}: {message}")]
    Extract {
        message: String,
        line: usize,
        col: usize,
    },
}

/// A failure to run the embedded Python serializer.
#[derive(Debug, Error)]
pub enum SerializeError {
    #[error("i/o error running the python serializer")]
    Io(#[from] std::io::Error),
    #[error(
        "no python interpreter found: set the PYTHON environment variable or add `python3` to PATH"
    )]
    NoInterpreter,
    #[error("cannot read .pyc magic from {path}: {message}")]
    Pyc { path: String, message: String },
    #[error(
        "no available python interpreter produces bytecode matching {path} \
         (magic {magic}). Tried: {tried}. Install a matching interpreter \
         (e.g. `python3.11`) or set PYTHON to point at it."
    )]
    NoMatchingInterpreter {
        path: String,
        magic: String,
        tried: String,
    },
    /// CPython could not compile the source (a `SyntaxError`, e.g. Python 2).
    #[error("python source does not compile:\n{stderr}")]
    Compile { stderr: String },
    #[error("python serializer failed (exit {code}):\n{stderr}")]
    Python { code: i32, stderr: String },
    #[error("python serializer produced non-utf8 output")]
    NonUtf8,
}
