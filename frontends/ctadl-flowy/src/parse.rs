//! The flowy grammar and the syntax tree it produces.
//!
//! The grammar is a PEG, so alternatives are ordered and the first that matches wins. Keywords are
//! not reserved: `return` is an ordinary identifier wherever a keyword cannot appear, which is how
//! a summary names the return port (`return <- a`).

use std::ops::Range;

use ctadl_ir::cir::ParameterType;

use crate::FlowSpec;

/// A line and column, both 1-based. The column counts characters, not bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

/// Maps byte offsets in a source text to [`Pos`]itions.
pub struct LineIndex<'s> {
    src: &'s str,
    /// The byte offset each line starts at.
    starts: Vec<usize>,
}

impl<'s> LineIndex<'s> {
    pub fn new(src: &'s str) -> Self {
        let starts = std::iter::once(0)
            .chain(src.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self { src, starts }
    }

    pub fn pos(&self, offset: usize) -> Pos {
        let line = self.starts.partition_point(|&start| start <= offset);
        let start = self.starts[line - 1];
        Pos {
            line,
            col: self.src[start..offset].chars().count() + 1,
        }
    }
}

#[derive(Debug)]
pub enum Def<'s> {
    /// `var x;`, a global variable, and the span of its declaration.
    Var(Ident<'s>, Range<usize>),
    Function(FunctionDef<'s>),
}

#[derive(Debug)]
pub struct FunctionDef<'s> {
    pub name: Ident<'s>,
    pub params: Vec<Param<'s>>,
    /// `: n` after the parameters.
    pub return_arity: Option<u8>,
    /// `where summaries [...]`
    pub summaries: Option<Vec<SummaryEntry<'s>>>,
    pub blocks: Vec<Block<'s>>,
}

#[derive(Debug)]
pub struct Param<'s> {
    pub name: Ident<'s>,
    pub ty: ParameterType,
}

/// `dest <- source` or `dest </- source`, or their deep forms `dest <-* source` and
/// `dest </-* source`.
#[derive(Debug)]
pub struct SummaryEntry<'s> {
    pub dest: AccessPath<'s>,
    pub flow: FlowSpec,
    /// A deep read (`<-*`, `</-*`), checked against the deep summaries.
    pub deep: bool,
    pub source: AccessPath<'s>,
}

#[derive(Debug)]
pub struct Block<'s> {
    pub label: Ident<'s>,
    pub stmts: Vec<Stmt<'s>>,
    pub terminator: Terminator<'s>,
}

#[derive(Debug)]
pub struct Stmt<'s> {
    pub kind: StmtKind<'s>,
    /// Byte range of the statement, from its first token through the `;`.
    pub span: Range<usize>,
    pub pos: Pos,
}

#[derive(Debug)]
pub enum StmtKind<'s> {
    /// `dest = a, b, ...;`
    Assign {
        dest: AccessPath<'s>,
        sources: Vec<Operand<'s>>,
    },
    /// `dest = callee(args);`
    AssignCall {
        dest: AccessPath<'s>,
        callee: AccessPath<'s>,
        args: Vec<Operand<'s>>,
    },
    /// `callee(args);`
    Call {
        callee: AccessPath<'s>,
        args: Vec<Operand<'s>>,
    },
}

#[derive(Debug)]
pub struct Terminator<'s> {
    pub kind: TerminatorKind<'s>,
    /// Byte range of the terminator, from its keyword through the `;`.
    pub span: Range<usize>,
    pub pos: Pos,
}

#[derive(Debug)]
pub enum TerminatorKind<'s> {
    Goto(Vec<Ident<'s>>),
    Return(Option<Operand<'s>>),
}

/// An operand.
#[derive(Debug)]
pub enum Operand<'s> {
    /// `ptr<F>`
    FunctionPtr(Ident<'s>),
    AccessPath(AccessPath<'s>),
    /// `value(x.f)`: the value of the access path, not its identity
    /// ([`ctadl_ir::cir::Exp::Value`]). Only an assignment source.
    Value(AccessPath<'s>, Pos),
    Int(i64),
    /// The text between the quotes, with escapes left as written.
    Str(&'s str),
}

/// An access path as written: a variable followed by any number of segments, `x.foo.[8].bar`.
/// Lowering resolves it to a [`ctadl_ir::cir::AccessPath`].
#[derive(Debug)]
pub struct AccessPath<'s> {
    pub base: Ident<'s>,
    pub segments: Vec<Segment<'s>>,
}

#[derive(Debug)]
pub enum Segment<'s> {
    /// `.foo`
    Field(&'s str),
    /// `.deref`
    Deref,
    /// `.#value`
    Value,
    /// `.[8]`
    Offset(i64),
    /// `.*`, which parses but is not a path segment, so lowering rejects it. The position
    /// is the `.`'s.
    Star(Pos),
}

#[derive(Debug)]
pub struct Ident<'s> {
    pub name: &'s str,
    pub pos: Pos,
}

peg::parser! {
    pub grammar flowy<'a>(lines: &LineIndex<'a>) for str {
        pub rule program() -> Vec<Def<'input>> = _ defs:(def() ** _) _ { defs }

        rule def() -> Def<'input>
            = start:position!() kw("var") _ name:ident() _ ";" end:position!()
              { Def::Var(name, start..end) }
            / f:function_def() { Def::Function(f) }

        rule function_def() -> FunctionDef<'input>
            = kw("def") _ name:ident() _ params:params() _
              return_arity:(":" _ n:arity() _ { n })?
              summaries:(s:where_clause() _ { s })?
              "{" _ blocks:(block() ** _) _ "}"
            { FunctionDef { name, params, return_arity, summaries, blocks } }

        rule params() -> Vec<Param<'input>> = "(" _ ps:(param() ** (_ "," _)) _ ")" { ps }

        rule param() -> Param<'input>
            = ty:param_type() _ name:ident() { Param { name, ty } }
            / name:ident() { Param { name, ty: ParameterType::SharedFields } }

        rule param_type() -> ParameterType
            = kw("copied") { ParameterType::Copied }
            / kw("shared_fields") { ParameterType::SharedFields }
            / kw("shared") { ParameterType::Shared }

        rule arity() -> u8
            = n:int() {? u8::try_from(n).or(Err("a return arity from 0 to 255")) }

        rule where_clause() -> Vec<SummaryEntry<'input>>
            = kw("where") _ kw("summaries") _
              "[" _ entries:(summary_entry() ** (_ "," _)) _ "]"
            { entries }

        rule summary_entry() -> SummaryEntry<'input>
            = dest:access_path() _ op:summary_op() _ source:access_path()
            { let (flow, deep) = op; SummaryEntry { dest, flow, deep, source } }

        // The deep forms first: `<-` is a prefix of `<-*`.
        rule summary_op() -> (FlowSpec, bool)
            = "<-*" { (FlowSpec::FlowPresent, true) }
            / "</-*" { (FlowSpec::FlowAbsent, true) }
            / "<-" { (FlowSpec::FlowPresent, false) }
            / "</-" { (FlowSpec::FlowAbsent, false) }

        rule block() -> Block<'input>
            = label:ident() _ ":" _ stmts:(stmt() ** _) _ terminator:terminator()
            { Block { label, stmts, terminator } }

        rule stmt() -> Stmt<'input>
            = start:position!() kind:stmt_kind() end:position!()
            { Stmt { kind, span: start..end, pos: lines.pos(start) } }

        rule stmt_kind() -> StmtKind<'input>
            = dest:access_path() _ "=" _ sources:(operand() ++ (_ "," _)) _ ";"
              { StmtKind::Assign { dest, sources } }
            / dest:access_path() _ "=" _ callee:access_path() _ args:actuals() _ ";"
              { StmtKind::AssignCall { dest, callee, args } }
            / callee:access_path() _ args:actuals() _ ";"
              { StmtKind::Call { callee, args } }

        rule terminator() -> Terminator<'input>
            = start:position!() kind:terminator_kind() end:position!()
            { Terminator { kind, span: start..end, pos: lines.pos(start) } }

        rule terminator_kind() -> TerminatorKind<'input>
            = kw("goto") _ targets:(ident() ++ (_ "," _)) _ ";" { TerminatorKind::Goto(targets) }
            / kw("return") _ value:operand()? _ ";" { TerminatorKind::Return(value) }

        rule actuals() -> Vec<Operand<'input>>
            = "(" _ args:(operand() ** (_ "," _)) _ ")" { args }

        rule operand() -> Operand<'input>
            = kw("ptr") _ "<" _ f:ident() _ ">" { Operand::FunctionPtr(f) }
            / pos:position!() kw("value") _ "(" _ ap:access_path() _ ")"
              { Operand::Value(ap, lines.pos(pos)) }
            / ap:access_path() { Operand::AccessPath(ap) }
            / n:int() { Operand::Int(n) }
            / s:string() { Operand::Str(s) }

        rule access_path() -> AccessPath<'input>
            = base:ident() segments:(_ s:segment() { s })*
            { AccessPath { base, segments } }

        rule segment() -> Segment<'input>
            = p:position!() "." _ "*" { Segment::Star(lines.pos(p)) }
            / "." _ "#value" { Segment::Value }
            / "." _ f:ident() { if f.name == "deref" { Segment::Deref } else { Segment::Field(f.name) } }
            / "." _ "[" _ n:int() _ "]" { Segment::Offset(n) }
            // EXPERIMENT (native-index-validation): a quoted field, for names that are not
            // identifiers: a Java field (`."Lp/C;->f:J"`) or the array element (`."[]"`).
            / "." _ s:string() { Segment::Field(s) }

        // A keyword is a whole word, so it cannot run into an identifier: `returnx;` is a parse
        // error, not `return x;`.
        rule kw(k: &'static str)
            = quiet!{ w:$(ident_char()+) {? if w == k { Ok(()) } else { Err(k) } } }
            / expected!(k)

        rule ident() -> Ident<'input>
            = quiet!{
                p:position!() name:$(['a'..='z' | 'A'..='Z' | '_'] ident_char()*)
                { Ident { name, pos: lines.pos(p) } }
            }
            / expected!("identifier")

        rule ident_char() = ['a'..='z' | 'A'..='Z' | '0'..='9' | '_']

        rule int() -> i64
            = n:$(quiet!{ ['+' | '-']? ['0'..='9']+ } / expected!("integer"))
            {? n.parse().or(Err("a 64-bit integer")) }

        rule string() -> &'input str = "\"" s:$(string_char()*) "\"" { s }

        rule string_char()
            = !['"' | '\\'] [_]
            / "\\" ['"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't']
            / "\\u" ['0'..='9' | 'a'..='f' | 'A'..='F']*<4>

        // Whitespace and `//` comments.
        rule _ = quiet!{ ([' ' | '\t' | '\r' | '\n'] / "//" (!"\n" [_])*)* }
    }
}
