/*! The syntax of Portcullis, the model-matching DSL: its abstract syntax ([`ast`]), the parser
([`parse`]) and the errors a model file can have ([`PortcullisErrors`]).

Program-independent and free of the analyzer: the checker and the engine are in `ctadl-ascent`
(`models::portcullis`, where the language is described), which re-exports these modules at their
old paths. A fuzz target or a model-file tool builds this crate alone.
*/

use std::path::Path as FsPath;

pub mod ast;
pub mod parse;

pub use ast::Span;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// One thing wrong with a model file.
#[derive(Clone, Debug)]
pub enum PortcullisError {
    /// The text does not parse. Reported alone: there is no resynchronization point, so
    /// everything after it is unknown rather than wrong.
    Syntax { message: String, span: Span },
    /// A rule parsed but does not mean anything: an unknown relation, an unbound variable in a
    /// head, an operator whose variables are not bound yet.
    Rule { message: String, span: Span },
}

impl PortcullisError {
    pub fn span(&self) -> Span {
        match self {
            PortcullisError::Syntax { span, .. } | PortcullisError::Rule { span, .. } => *span,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            PortcullisError::Syntax { message, .. } | PortcullisError::Rule { message, .. } => {
                message
            }
        }
    }
}

/// Everything wrong with one model file, in file order.
#[derive(Clone, Debug, Default)]
pub struct PortcullisErrors {
    errors: Vec<PortcullisError>,
}

impl PortcullisErrors {
    pub fn push(&mut self, e: PortcullisError) {
        self.errors.push(e);
    }

    pub fn len(&self) -> usize {
        self.errors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &PortcullisError> {
        self.errors.iter()
    }

    pub fn extend(&mut self, other: PortcullisErrors) {
        self.errors.extend(other.errors);
    }

    /// [`Self::extend`], dropping an error already held: same message at the same span.
    pub fn extend_unique(&mut self, other: PortcullisErrors) {
        for e in other.errors {
            if !self
                .errors
                .iter()
                .any(|held| held.span() == e.span() && held.message() == e.message())
            {
                self.errors.push(e);
            }
        }
    }

    /// Renders every error against the file it came from, one per line, with a `path:line:col`
    /// prefix an editor can jump to.
    pub fn render(&self, path: &FsPath, source: &str) -> String {
        self.render_with(path, |span| {
            let (line, col) = span.line_col(source);
            format!("{}:{line}:{col}", path.display())
        })
    }

    /// [`Self::render`], with each error's location spelled by `locate`.
    pub fn render_with(&self, path: &FsPath, locate: impl Fn(Span) -> String) -> String {
        let mut out = String::new();
        if self.errors.len() > 1 {
            out.push_str(&format!(
                "found {} problem(s) in {}\n",
                self.errors.len(),
                path.display()
            ));
        }
        for e in &self.errors {
            out.push_str(&format!("> {}: {}\n", locate(e.span()), e.message()));
        }
        out
    }
}

/// A DSL string literal. `"`, `\`, newline and tab are escaped; a quoted path segment
/// carries its dots and brackets literally.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}
