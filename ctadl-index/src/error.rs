use regex::Error as RegexError;
use thiserror::Error;

/// Errors that can occur during JSON model parsing
#[derive(Debug)]
pub enum JsonModelError {
    MissingField {
        index: usize,
        field_name: String,
    },
    FieldNotString {
        index: usize,
        field_name: String,
    },
    FieldNotArray {
        index: usize,
        field_name: String,
    },
    InvalidRegex {
        index: usize,
        pattern: String,
        source: RegexError,
    },
    InvalidArgumentFormat {
        index: usize,
        text: String,
    },
    /// A port's trailing path is not in the canonical grammar -- e.g.
    /// `Argument(0).[*]`, or a field name beginning with `[` that was not written `\[`.
    InvalidPath {
        index: usize,
        text: String,
        source: ctadl_ir::cir::PathSyntaxError,
    },
    InvalidInteger {
        index: usize,
        source: std::num::ParseIntError,
    },
    UnexpectedConstraint {
        index: usize,
        constraint_type: String,
    },
    UnexpectedField {
        index: usize,
        field_name: String,
        message: String,
    },
    /// A generator the JSON format allows but `ctadl migrate-models` cannot carry into
    /// Portcullis without changing what it means. `what` names the construct.
    Untranslatable {
        index: usize,
        what: String,
        message: String,
    },
}

impl JsonModelError {
    /// The index of the generator the error is about.
    pub fn index(&self) -> usize {
        match self {
            JsonModelError::MissingField { index, .. }
            | JsonModelError::FieldNotString { index, .. }
            | JsonModelError::FieldNotArray { index, .. }
            | JsonModelError::InvalidRegex { index, .. }
            | JsonModelError::InvalidArgumentFormat { index, .. }
            | JsonModelError::InvalidPath { index, .. }
            | JsonModelError::InvalidInteger { index, .. }
            | JsonModelError::UnexpectedConstraint { index, .. }
            | JsonModelError::UnexpectedField { index, .. }
            | JsonModelError::Untranslatable { index, .. } => *index,
        }
    }
}

impl std::fmt::Display for JsonModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JsonModelError::MissingField { index, field_name } => {
                write!(
                    f,
                    "missing required field '{field_name}' in model generator at index {index}"
                )
            }
            JsonModelError::FieldNotString { index, field_name } => {
                write!(
                    f,
                    "field '{field_name}' must be a string in model generator at index {index}"
                )
            }
            JsonModelError::FieldNotArray { index, field_name } => {
                write!(
                    f,
                    "field '{field_name}' must be an array in model generator at index {index}"
                )
            }
            JsonModelError::InvalidRegex {
                index,
                pattern,
                source,
            } => {
                write!(
                    f,
                    "invalid regex pattern '{pattern}' in model generator at index {index}: {source}"
                )
            }
            JsonModelError::InvalidArgumentFormat { index, text } => {
                write!(
                    f,
                    "invalid argument format '{text}' in model generator at index {index}"
                )
            }
            JsonModelError::InvalidPath {
                index,
                text,
                source,
            } => {
                write!(
                    f,
                    "invalid access path '{text}' ({source}) in model generator at index {index}"
                )
            }
            JsonModelError::InvalidInteger { index, source } => {
                write!(
                    f,
                    "invalid integer in argument index in model generator at index {index}: {source}"
                )
            }
            JsonModelError::UnexpectedConstraint {
                index,
                constraint_type,
            } => {
                write!(
                    f,
                    "unexpected constraint type '{constraint_type}' in model generator at index {index}"
                )
            }
            JsonModelError::UnexpectedField {
                index,
                field_name,
                message,
            } => {
                write!(
                    f,
                    "unexpected field '{field_name}' in model generator at index {index}: {message}"
                )
            }
            JsonModelError::Untranslatable {
                index,
                what,
                message,
            } => {
                write!(
                    f,
                    "cannot migrate {what} in model generator at index {index}: {message}"
                )
            }
        }
    }
}

impl std::error::Error for JsonModelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            JsonModelError::InvalidRegex { source, .. } => Some(source),
            JsonModelError::InvalidInteger { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// A collection of JSON model parsing errors
#[derive(Debug, Default)]
pub struct JsonModelErrors {
    errors: Vec<JsonModelError>,
}

impl std::error::Error for JsonModelErrors {}

impl std::ops::Deref for JsonModelErrors {
    type Target = Vec<JsonModelError>;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.errors
    }
}

impl std::ops::DerefMut for JsonModelErrors {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.errors
    }
}

impl std::fmt::Display for JsonModelErrors {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.errors.len() > 1 {
            writeln!(f, "found {} JSON model parsing errors", self.errors.len())?;
        }
        for err in &self.errors {
            writeln!(f, "> {err}")?;
        }
        Ok(())
    }
}

/// The error type for the CTADL engine.
///
/// The matching type on the import side is [`ctadl_import::Error`], which covers everything a
/// front end or the store can raise. Those errors reach this type through [`Error::Import`].
/// Having two enums rather than one is what lets a program read an import without building
/// datafusion, ascent and tree-sitter. The module docs for `ctadl_import` give the rule that
/// keeps the two [`ErrorContext`] traits out of each other's way.
#[derive(Debug, Error)]
pub enum Error {
    /// Any error raised while reading an artifact or the store. It is marked `transparent`, so
    /// a caller prints the underlying import error directly, with no extra wrapper text in the
    /// message.
    #[error(transparent)]
    Import(#[from] ctadl_import::Error),
    #[error("parquet error")]
    Parquet(#[from] parquet::errors::ParquetError),
    /// A panic inside the parquet crate while it decoded a page, caught and carrying its
    /// message: the crate asserts on some damaged pages instead of returning an error.
    #[error("parquet reader panicked: {0}")]
    ParquetPanic(String),
    #[error("arrow error")]
    Arrow(#[from] arrow::error::ArrowError),
    #[error("android manifest error: {0}")]
    AndroidManifest(#[from] dex_reader::axml::AxmlError),
    #[error("flowy error")]
    Flowy(#[from] ctadl_flowy::FlowyError),
    #[error("datafusion error")]
    DataFusion(#[from] datafusion_common::DataFusionError),
    #[error("error converting facts: {0}")]
    FactsConvert(String),
    /// A column of a fact file that does not decode as the type the reader asks of it: it is
    /// missing, holds another type, is null where a value is required, or holds a value that no
    /// fact encodes to.
    #[error("fact column {column:?}: {what}")]
    CorruptColumn { column: String, what: String },
    #[error("JSON model parsing error")]
    JsonModel(#[from] JsonModelErrors),
    /// A Portcullis file that does not parse, or whose rules do not mean anything. Already
    /// rendered with `path:line:col` prefixes, because only the loader still has the file text
    /// to resolve a byte span against.
    #[error("Portcullis error\n{0}")]
    PortcullisModel(String),
    #[error("{context}")]
    Context {
        context: String,
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

/// Converts an underlying error type into an [`Error`] by way of [`Error::Import`].
///
/// These are the types that `ctadl_import::Error` declares `#[from]` on. Without this macro,
/// every `?` and every `.err_context(...)` in the engine that starts from one of these types
/// would have to name `ctadl_import::Error` in the code. That would add noise and say nothing,
/// because there is only one way such an error can become an [`Error`].
macro_rules! from_import {
    ($($t:ty),* $(,)?) => {
        $(impl From<$t> for Error {
            #[inline]
            fn from(e: $t) -> Self {
                Error::Import(ctadl_import::Error::from(e))
            }
        })*
    };
}

from_import!(
    std::io::Error,
    serde_json::Error,
    json5::Error,
    bitcode::Error,
    ctadl_ir::cir::VerifyErrors,
    source_info::parquet_io::ParquetError,
    dex_reader::error::DexError,
    jvm_reader::error::ClassFileError,
);

/// Inspired by `anyhow`'s `Context`, this trait provides a method to attach context to a CTADL
/// error. Unlike anyhow, it just uses our error types to do so.
///
/// ```
/// use ctadl_index::error::{Error, ErrorContext};
/// fn example() -> Result<u32, Error> {
///   // Imagine this produced an error
///   let result: Result<u32, Error> = Err(todo!());
///   // Add context in the message
///   result.err_context(|| format!("producing difficult u32"))
/// }
/// ```
pub trait ErrorContext<T> {
    fn err_context<C, F>(self, f: F) -> Result<T, Error>
    where
        C: std::fmt::Display + Send + Sync + 'static,
        F: FnOnce() -> C;
}

impl<T, E> ErrorContext<T> for Result<T, E>
where
    E: Into<Error>,
{
    #[inline]
    fn err_context<C, F>(self, f: F) -> Result<T, Error>
    where
        C: std::fmt::Display + Send + Sync + 'static,
        F: FnOnce() -> C,
    {
        self.map_err(|e| Error::Context {
            context: f().to_string(),
            source: Box::new(e.into()),
        })
    }
}
