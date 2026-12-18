/*! Surface syntax to [`ast`]: a PEG grammar, then the checks it cannot make.

The grammar yields a syntax tree that mirrors the text; [`Builder`] turns that into the AST. Two
jobs beyond the mechanical walk. First, the argument positions of the output relations are
untyped in the grammar — one `head_arg` production covers attributes, flows, ports and strings —
so this is where `source(F::return <- F::arg(0))` is rejected as a flow where a port was wanted.
Second, `<-` is lexed in attribute position (see the note on `attr_op`) precisely so the message
can be "arrow not allowed here" instead of a parse error pointing one token past the mistake.

The language itself, and its semantics, are described in [`super`].
*/

use std::cell::{Cell, RefCell};

use ctadl_ir::cir::{Offset, PathSegment, Symbol};

use super::ast::*;
use super::{PortcullisError, PortcullisErrors};

/// Parses one model file's text into a [`Program`].
///
/// Errors accumulate: a file with three malformed rules reports three, in file order, rather
/// than stopping at the first. A *syntax* error is the exception — the parser cannot resynch,
/// so it is reported alone.
pub fn parse_program(text: &str) -> Result<Program, PortcullisErrors> {
    let overflows = RefCell::new(Vec::new());
    let nesting = Nesting::default();
    let raw_rules = match portcullis::program(text, &overflows, &nesting) {
        Ok(rules) => rules,
        Err(e) => {
            let mut errors = PortcullisErrors::default();
            let (at, message) = match nesting.too_deep.get() {
                Some(at) => (
                    at,
                    format!("parentheses nested more than {MAX_PAREN_DEPTH} deep"),
                ),
                None => (e.location.offset, format!("expected {}", e.expected)),
            };
            errors.push(PortcullisError::Syntax {
                message,
                span: Span { start: at, end: at },
            });
            return Err(errors);
        }
    };
    // Backtracking can read one literal more than once.
    let mut overflows = overflows.into_inner();
    overflows.sort_by_key(|(span, _): &(Span, String)| span.start);
    overflows.dedup_by_key(|(span, _)| span.start);
    let mut builder = Builder {
        errors: PortcullisErrors::default(),
        overflows,
    };
    let mut program = Program::default();
    for raw in raw_rules {
        builder.statement(raw, &mut program);
    }
    if builder.errors.is_empty() {
        Ok(program)
    } else {
        Err(builder.errors)
    }
}

// ---------------------------------------------------------------------------
// Syntax tree
// ---------------------------------------------------------------------------

/// A statement as written. A head with no body is a fact: `access_paths(".next.next");`
struct RawRule<'s> {
    heads: Vec<RawHeadItem<'s>>,
    body: Vec<RawOr<'s>>,
    span: Span,
}

/// One head of a statement. A query is accepted wherever a head is, so that the builder can say
/// what is wrong with one that shares a statement or has a body.
enum RawHeadItem<'s> {
    Atom(RawHead<'s>),
    Query(RawQuery<'s>),
}

struct RawQuery<'s> {
    anchor: Option<Term>,
    source: RawSide<'s>,
    op: FlowOp,
    op_span: Span,
    sink: RawSide<'s>,
    /// What follows the two sides: `name = "..."`, or anything else a body atom accepts, for
    /// the builder to reject by name.
    args: Vec<RawRelArg<'s>>,
    span: Span,
}

/// One side of a query: `each source(kind = "UserInput")`.
struct RawSide<'s> {
    quantifier: Option<&'s str>,
    relation: &'s str,
    args: Vec<RawRelArg<'s>>,
    span: Span,
}

struct RawHead<'s> {
    anchor: Option<Term>,
    relation: &'s str,
    args: Vec<RawHeadArg<'s>>,
    span: Span,
}

enum RawHeadArg<'s> {
    Attr(&'s str, Literal, Span),
    Flow(RawFlow<'s>),
    Port(RawPortExpr<'s>),
    Lit(Literal, Span),
    Var(&'s str, Span),
}

struct RawFlow<'s> {
    left: RawPortExpr<'s>,
    op: FlowOp,
    right: RawPortExpr<'s>,
    span: Span,
}

struct RawPortExpr<'s> {
    anchor: Option<Term>,
    base: RawPortBase<'s>,
    path: Vec<RawPathSeg<'s>>,
    span: Span,
}

enum RawPortBase<'s> {
    Return,
    Arg(RawArgSel<'s>, Span),
    Local(&'s str),
    GlobalSelf,
}

enum RawArgSel<'s> {
    Int(&'s str),
    Wildcard,
    Var(&'s str),
}

enum RawPathSeg<'s> {
    Offset(&'s str, Span),
    /// A name, and whether it was quoted. An unquoted `deref` or `#value` is that segment; a
    /// quoted one is a field of that name.
    Symbol(String, bool, Span),
}

/// `a || b || ...`, each disjunct a conjunction `x && y && ...`.
type RawOr<'s> = Vec<Vec<RawUnary<'s>>>;

struct RawUnary<'s> {
    negations: usize,
    atom: RawAtomExpr<'s>,
}

enum RawAtomExpr<'s> {
    Paren(RawOr<'s>),
    Rel(RawRelAtom<'s>),
    Test {
        lhs: Term,
        op: RawOp<'s>,
        rhs: Rhs,
        span: Span,
    },
}

struct RawRelAtom<'s> {
    name: &'s str,
    args: Vec<RawRelArg<'s>>,
    span: Span,
}

enum RawRelArg<'s> {
    Attr {
        name: &'s str,
        op: RawOp<'s>,
        rhs: Rhs,
        span: Span,
    },
    Term(Term, Span),
}

/// A comparison operator's text and where it is.
struct RawOp<'s>(&'s str, Span);

/// How deep parentheses in a body may nest. The parser, the builder and the checker each recurse
/// once per level, so without a bound a deep enough body overflows the stack and aborts the
/// process. The models in the repository nest at most 3 parentheses, counting the ones around
/// arguments; at this limit a debug build parses and checks in under 600 KiB of stack, under a
/// third of a test thread's 2 MiB.
pub const MAX_PAREN_DEPTH: usize = 128;

/// The parser's count of open body parentheses, and where it first refused to go deeper.
#[derive(Default)]
struct Nesting {
    depth: Cell<usize>,
    too_deep: Cell<Option<usize>>,
}

impl Nesting {
    fn enter(&self, at: usize) -> bool {
        if self.depth.get() < MAX_PAREN_DEPTH {
            self.depth.set(self.depth.get() + 1);
            true
        } else {
            self.too_deep.set(Some(at));
            false
        }
    }

    fn leave(&self) {
        self.depth.set(self.depth.get() - 1);
    }
}

fn span(start: usize, end: usize) -> Span {
    Span { start, end }
}

peg::parser! {
    // `overflows` collects each integer literal that does not fit an `i64`, with its span and
    // why, for the builder to report against the rule it is in. `nesting` bounds how deep body
    // parentheses go.
    grammar portcullis(overflows: &RefCell<Vec<(Span, String)>>, nesting: &Nesting) for str {
        pub rule program() -> Vec<RawRule<'input>> = _ rules:(rule_stmt() ** _) _ { rules }

        rule rule_stmt() -> RawRule<'input>
            = s:position!() heads:(head_item() ++ (_ "," _)) _
              body:(":-" _ b:(or_expr() ++ (_ "," _)) _ { b })? ";" e:position!()
            { RawRule { heads, body: body.unwrap_or_default(), span: span(s, e) } }

        // -------------------------------------------------------------------
        // Heads
        // -------------------------------------------------------------------

        rule head_item() -> RawHeadItem<'input>
            = q:query_head() { RawHeadItem::Query(q) }
            / h:head_atom() { RawHeadItem::Atom(h) }

        // `query` is the word followed by `(`, so a name that starts with it is not a query.
        // Quiet, so a mistyped head is reported as wanting an output relation.
        rule query_head() -> RawQuery<'input>
            = s:position!() anchor:(a:anchor() _ { a })? quiet!{"query" _ "("} _
              source:side() _ os:position!() op:flow_op() oe:position!() _ sink:side()
              args:(_ "," _ a:rel_arg() { a })* _ ")" e:position!()
            {
                RawQuery {
                    anchor, source, op, op_span: span(os, oe), sink, args, span: span(s, e),
                }
            }

        // The quantifier needs the lookahead: without it `each -> sink` would read `each` as a
        // quantifier with no relation and fail at the arrow, rather than reach the builder as a
        // side that names the wrong relation. The relation is any name, checked by the builder.
        rule side() -> RawSide<'input>
            = s:position!() quantifier:(q:$("each" / "any") !name_char() _ &lname() { q })?
              relation:lname() args:(_ "(" _ a:(rel_arg() ** (_ "," _)) _ ")" { a })?
              e:position!()
            {
                RawSide { quantifier, relation, args: args.unwrap_or_default(), span: span(s, e) }
            }

        rule head_atom() -> RawHead<'input>
            = s:position!() anchor:(a:anchor() _ { a })? relation:out_rel() _
              "(" _ args:(head_arg() ** (_ "," _)) _ ")" e:position!()
            { RawHead { anchor, relation, args, span: span(s, e) } }

        // `!name_char()` keeps `sourcefoo` from lexing as `source` followed by junk.
        rule out_rel() -> &'input str
            = quiet!{
                $(("source" / "sink" / "sanitizer" / "propagation" / "bridge" / "access_paths"
                   / "dispatch" / "skip_analysis" / "analyze" / "mem2reg_full" / "mem2reg_window"
                   / "noreturn" / "returns")
                  !name_char())
            }
            / expected!("output relation")

        // `F::` — the function (or call site) an otherwise bare port hangs off.
        rule anchor() -> Term = t:term() _ "::" { t }

        // Ordered choice, and the order is the whole trick:
        //   `saturating = true`  is an attribute (lowercase name, then `=`)
        //   `F::return <- F::arg(0)` is a flow (a port, an arrow, a port)
        //   `F::arg(2)`          is a lone port
        //   `".foo.bar"`         is a literal, which is what `access_paths` takes
        //   `F`                  is a bare variable, which is what `skip_analysis` takes
        // A flow must come before a lone port: `port_expr` succeeds on the left half of a flow
        // and would leave the arrow dangling.
        rule head_arg() -> RawHeadArg<'input>
            = s:position!() name:lname() _ "=" _ lit:literal() e:position!()
              { RawHeadArg::Attr(name, lit, span(s, e)) }
            / f:flow() { RawHeadArg::Flow(f) }
            / p:port_expr() { RawHeadArg::Port(p) }
            / s:position!() lit:literal() e:position!() { RawHeadArg::Lit(lit, span(s, e)) }
            / s:position!() v:var() e:position!() { RawHeadArg::Var(v, span(s, e)) }

        rule flow() -> RawFlow<'input>
            = s:position!() left:port_expr() _ op:flow_op() _ right:port_expr() e:position!()
            { RawFlow { left, op, right, span: span(s, e) } }

        // Longest first, so that no arrow is taken for a prefix of a longer one. The deep forms
        // with a star on a destination lex too, as a marker the checker rejects by name.
        rule flow_op() -> FlowOp
            = "<-*->" { FlowOp::StarredDestination("<-*->") }
            / "*<->" { FlowOp::StarredDestination("*<->") }
            / "<->*" { FlowOp::StarredDestination("<->*") }
            / "<->" { FlowOp::Both }
            / "<-*" { FlowOp::DeepToLeft }
            / "*<-" { FlowOp::StarredDestination("*<-") }
            / "<-" { FlowOp::ToLeft }
            / "*->" { FlowOp::DeepToRight }
            / "->*" { FlowOp::StarredDestination("->*") }
            / "->" { FlowOp::ToRight }

        // -------------------------------------------------------------------
        // Ports
        // -------------------------------------------------------------------

        rule port_expr() -> RawPortExpr<'input>
            = s:position!() anchor:(a:anchor() _ { a })? base:port_base()
              path:(_ p:path_seg() { p })* e:position!()
            { RawPortExpr { anchor, base, path, span: span(s, e) } }

        rule port_base() -> RawPortBase<'input>
            = "return" !name_char() { RawPortBase::Return }
            / s:position!() ("arg" / "param") !name_char() _ "(" _ sel:arg_sel() _ ")"
              e:position!()
              { RawPortBase::Arg(sel, span(s, e)) }
            / "local" !name_char() _ "(" _ v:var() _ ")" { RawPortBase::Local(v) }
            / "self" !name_char() { RawPortBase::GlobalSelf }

        rule arg_sel() -> RawArgSel<'input>
            = i:int() { RawArgSel::Int(i) }
            / wildcard() { RawArgSel::Wildcard }
            / v:var() { RawArgSel::Var(v) }

        // `.foo`, `[2]`, `.[2]`, `."weird.field[0]"`. The offset alternative is tried first so
        // that `.[2]` is an offset rather than a symbol whose name begins with `[`.
        rule path_seg() -> RawPathSeg<'input>
            = s:position!() ("." _)? "[" _ i:int() _ "]" e:position!()
              { RawPathSeg::Offset(i, span(s, e)) }
            / s:position!() "." _ name:(n:string() { (n, true) } / n:$(seg_char()+) { (n.to_string(), false) })
              e:position!()
              { RawPathSeg::Symbol(name.0, name.1, span(s, e)) }

        rule seg_char()
            = ['a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '$' | '-' | '%' | '*' | '#' | '<' | '>']

        // -------------------------------------------------------------------
        // Bodies
        // -------------------------------------------------------------------

        rule or_expr() -> RawOr<'input> = and_expr() ++ (_ "||" _)

        rule and_expr() -> Vec<RawUnary<'input>> = unary_expr() ++ (_ "&&" _)

        rule unary_expr() -> RawUnary<'input>
            = negs:("!" !"=" _)* atom:atom_expr()
            { RawUnary { negations: negs.len(), atom } }

        // `leave()` runs on both arms, so a failed `or_expr` still closes the level it opened.
        rule atom_expr() -> RawAtomExpr<'input>
            = "(" _ enter() o:(o:or_expr() leave() { o } / leave() f:fail() { f }) _ ")"
              { RawAtomExpr::Paren(o) }
            / r:rel_atom() { RawAtomExpr::Rel(r) }
            / s:position!() lhs:term() _ op:attr_op() _ rhs:rhs() e:position!()
              { RawAtomExpr::Test { lhs, op, rhs, span: span(s, e) } }

        rule enter() = #{|_, pos| {
            if nesting.enter(pos) { peg::RuleResult::Matched(pos, ()) } else { peg::RuleResult::Failed }
        }}

        rule leave() = #{|_, pos| { nesting.leave(); peg::RuleResult::Matched(pos, ()) }}

        rule fail<T>() -> T = #{|_, _| peg::RuleResult::Failed}

        // `subclass*` and `subclass+` are relation names, not postfix operators: there is no
        // recursion in this language, so the closure is a property of the built-in, not of the
        // rule.
        rule rel_atom() -> RawRelAtom<'input>
            = s:position!() name:$(lname() ("*" / "+")?) _
              "(" _ args:(rel_arg() ** (_ "," _)) _ ")" e:position!()
            { RawRelAtom { name, args, span: span(s, e) } }

        rule rel_arg() -> RawRelArg<'input>
            = s:position!() name:lname() _ op:attr_op() _ rhs:rhs() e:position!()
              { RawRelArg::Attr { name, op, rhs, span: span(s, e) } }
            / s:position!() t:term() e:position!() { RawRelArg::Term(t, span(s, e)) }

        // `"<-"` sits between `"<="` and `"<"` on purpose. Maximal munch takes the arrow, so a
        // mistyped `arity <- 1` parses here and the builder reports "arrow not allowed in this
        // position" rather than the parser reporting a syntax error pointing at `1`. A real
        // `arity < -1` is unaffected: the space stops `<-` from matching.
        rule attr_op() -> RawOp<'input>
            = s:position!()
              op:$("<=" / ">=" / "!=" / "<-" / "<" / ">" / "=" / "in" !name_char())
              e:position!()
            { RawOp(op, span(s, e)) }

        rule rhs() -> Rhs
            = "{" _ lits:(literal() ** (_ "," _)) _ "}" { Rhs::Set(lits) }
            / t:term() { Rhs::Term(t) }

        // -------------------------------------------------------------------
        // Terminals
        // -------------------------------------------------------------------

        rule term() -> Term
            = l:literal() { Term::Lit(l) }
            / v:var() { Term::Var(v.to_string()) }
            / wildcard() { Term::Wildcard }

        rule literal() -> Literal
            = s:string() { Literal::Str(s) }
            / s:position!() i:int() e:position!() {
                Literal::Int(i.parse::<i64>().unwrap_or_else(|err| {
                    overflows.borrow_mut().push((span(s, e), err.to_string()));
                    0
                }))
            }
            / b:$("true" / "false") !name_char() { Literal::Bool(b == "true") }

        rule wildcard() = "_" !name_char()

        // Variables are uppercase so they never collide with the many built-in relation names.
        rule var() -> &'input str
            = quiet!{ $(['A'..='Z'] name_char()*) } / expected!("variable")

        // Relation and attribute names. The interior `-` is what lets `qualified-id` be one
        // name; a trailing `-` is excluded so `arity -1` cannot lex as one token.
        rule lname() -> &'input str
            = quiet!{ $(['a'..='z' | '_'] name_char()* ("-" name_char()+)*) }
            / expected!("name")

        rule int() -> &'input str
            = quiet!{ $(['+' | '-']? ['0'..='9']+) } / expected!("integer")

        rule string() -> String
            = "\"" s:$((!['"' | '\\'] [_] / "\\" [_])*) "\"" { unescape(s) }

        rule name_char() = ['a'..='z' | 'A'..='Z' | '0'..='9' | '_']

        // Whitespace, `//` and `/* */` comments.
        rule _ = quiet!{
            ([' ' | '\t' | '\r' | '\n'] / "//" (!"\n" [_])* / "/*" (!"*/" [_])* "*/")*
        }
    }
}

// ---------------------------------------------------------------------------
// Syntax tree to AST
// ---------------------------------------------------------------------------

struct Builder {
    errors: PortcullisErrors,
    /// The integer literals that do not fit an `i64`, in file order; see `literal`.
    overflows: Vec<(Span, String)>,
}

impl Builder {
    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.errors.push(PortcullisError::Rule {
            message: message.into(),
            span,
        });
    }

    /// Builds one statement into `program`: a rule, or a query if any of its heads is one.
    fn statement(&mut self, raw: RawRule<'_>, program: &mut Program) {
        let in_stmt = self
            .overflows
            .iter()
            .take_while(|(span, _)| span.start < raw.span.end)
            .count();
        for (span, err) in self.overflows.drain(..in_stmt).collect::<Vec<_>>() {
            self.error(span, format!("integer out of range: {err}"));
        }
        if raw.heads.iter().any(|h| matches!(h, RawHeadItem::Query(_))) {
            if let Some(query) = self.query_stmt(raw) {
                program.queries.push(query);
            }
        } else if let Some(rule) = self.rule_stmt(program.rules.len(), raw) {
            program.rules.push(rule);
        }
    }

    fn rule_stmt(&mut self, index: usize, raw: RawRule<'_>) -> Option<Rule> {
        let before = self.errors.len();
        let heads: Vec<Head> = raw
            .heads
            .into_iter()
            .filter_map(|h| match h {
                RawHeadItem::Atom(h) => self.head_atom(h),
                RawHeadItem::Query(_) => unreachable!("a statement with a query is a query"),
            })
            .collect();
        let body: Vec<BodyItem> = raw
            .body
            .into_iter()
            .filter_map(|b| self.or_expr(b))
            .collect();
        if self.errors.len() != before {
            return None;
        }
        Some(Rule {
            index,
            heads,
            body,
            span: raw.span,
        })
    }

    // -----------------------------------------------------------------------
    // Queries
    // -----------------------------------------------------------------------

    /// A statement with a `query` head, which must be that head alone, unanchored, with no body.
    fn query_stmt(&mut self, raw: RawRule<'_>) -> Option<Query> {
        let before = self.errors.len();
        let alone = raw.heads.len() == 1;
        let mut query = None;
        for item in raw.heads {
            match item {
                // Built only for its own errors: the statement is not a rule.
                RawHeadItem::Atom(head) => {
                    self.head_atom(head);
                }
                RawHeadItem::Query(q) => {
                    if !alone {
                        self.error(
                            q.span,
                            "a 'query' is a statement of its own; end the other heads with ';' \
                             and write the query apart",
                        );
                    }
                    if q.anchor.is_some() {
                        self.error(
                            q.span,
                            "a 'query' takes no anchor; it is about the whole run, not a function",
                        );
                    }
                    query = self.query(q);
                }
            }
        }
        if !raw.body.is_empty() {
            self.error(
                raw.span,
                "a 'query' has no body; write it as 'query(source -> sink);' with no ':-'",
            );
        }
        if self.errors.len() != before {
            return None;
        }
        query
    }

    fn query(&mut self, raw: RawQuery<'_>) -> Option<Query> {
        let before = self.errors.len();
        if raw.op != FlowOp::ToRight {
            self.error(
                raw.op_span,
                "a query joins its sides with '->', the source side on the left",
            );
        }
        let target = if raw.sink.relation == "absorbing" {
            Target::Absorbing
        } else {
            Target::Sink
        };
        let source = self.side(raw.source, &["source"]);
        let sink = self.side(raw.sink, &["sink", "absorbing"]);
        let mut name = None;
        for arg in raw.args {
            match arg {
                RawRelArg::Attr {
                    name: "name",
                    op,
                    rhs,
                    span,
                } => {
                    let Some(op) = self.cmp_op(&op) else { continue };
                    match (op, rhs) {
                        (CmpOp::Eq, Rhs::Term(Term::Lit(Literal::Str(s)))) => {
                            if name.replace(s).is_some() {
                                self.error(span, "a query takes one 'name'");
                            }
                        }
                        (CmpOp::Eq, rhs) => self.error(
                            span,
                            format!("'name' must be a string; found {}", describe_rhs(&rhs)),
                        ),
                        (op, _) => {
                            self.error(span, format!("'name' is given with '=', not '{op}'"))
                        }
                    }
                }
                RawRelArg::Attr { name, span, .. } => self.error(
                    span,
                    format!("'{name}' is not an attribute of 'query'; the one attribute is 'name'"),
                ),
                RawRelArg::Term(_, span) => self.error(
                    span,
                    "a query takes two sides joined by '->' and an optional 'name = \"...\"', \
                     nothing else",
                ),
            }
        }
        if self.errors.len() != before {
            return None;
        }
        Some(Query {
            name,
            source: source?,
            sink: sink?,
            target,
            span: raw.span,
        })
    }

    /// One side of a query. `relations` are the ones it may name, the first naming the side:
    /// `source` on the left, `sink` or `absorbing` on the right.
    fn side(&mut self, raw: RawSide<'_>, relations: &[&str]) -> Option<Side> {
        let before = self.errors.len();
        if !relations.contains(&raw.relation) {
            let allowed = relations
                .iter()
                .map(|r| format!("'{r}'"))
                .collect::<Vec<_>>()
                .join(" or ");
            let hint = if matches!(raw.relation, "each" | "any") {
                format!("; '{}' is a quantifier, written before it", raw.relation)
            } else {
                String::new()
            };
            self.error(
                raw.span,
                format!(
                    "the {} side of a query names {allowed}, not '{}'{hint}",
                    relations[0], raw.relation
                ),
            );
        }
        let mut kinds = Vec::new();
        for arg in raw.args {
            match arg {
                RawRelArg::Attr {
                    name: "kind",
                    op,
                    rhs,
                    span,
                } => {
                    let Some(op) = self.cmp_op(&op) else { continue };
                    match (op, rhs) {
                        (CmpOp::Eq, Rhs::Term(Term::Lit(Literal::Str(s)))) => {
                            kinds.push(KindConstraint::Eq(s))
                        }
                        (CmpOp::Ne, Rhs::Term(Term::Lit(Literal::Str(s)))) => {
                            kinds.push(KindConstraint::Ne(s))
                        }
                        (CmpOp::In, Rhs::Set(lits)) => {
                            let mut set = Vec::with_capacity(lits.len());
                            for lit in lits {
                                match lit {
                                    Literal::Str(s) => set.push(s),
                                    other => self.error(
                                        span,
                                        format!("a kind is a string; found {other} in the set"),
                                    ),
                                }
                            }
                            kinds.push(KindConstraint::In(set));
                        }
                        (CmpOp::Eq | CmpOp::Ne, rhs) => self.error(
                            span,
                            format!(
                                "'kind' is compared with a string; found {}",
                                describe_rhs(&rhs)
                            ),
                        ),
                        (CmpOp::In, rhs) => self.error(
                            span,
                            format!(
                                "'in' takes a set of strings such as {{\"A\", \"B\"}}; found {}",
                                describe_rhs(&rhs)
                            ),
                        ),
                        (op, _) => self.error(
                            span,
                            format!(
                                "a query side compares 'kind' with '=', '!=' or 'in', not '{op}'"
                            ),
                        ),
                    }
                }
                RawRelArg::Attr { name, span, .. } => self.error(
                    span,
                    format!("a query side selects by 'kind' only, not by '{name}'"),
                ),
                RawRelArg::Term(_, span) => self.error(
                    span,
                    "a query side takes 'kind' constraints such as 'kind = \"UserInput\"', not a \
                     positional term",
                ),
            }
        }
        if raw.relation == "absorbing" && !kinds.is_empty() {
            self.error(raw.span, "'absorbing' takes no 'kind' constraint");
        }
        if self.errors.len() != before {
            return None;
        }
        Some(Side {
            each: raw.quantifier == Some("each"),
            kinds,
            span: raw.span,
        })
    }

    // -----------------------------------------------------------------------
    // Heads
    // -----------------------------------------------------------------------

    fn head_atom(&mut self, raw: RawHead<'_>) -> Option<Head> {
        let args: Vec<HeadArg> = raw
            .args
            .into_iter()
            .filter_map(|a| self.head_arg(a))
            .collect();
        if let Some(mode) = FunctionMode::from_relation_name(raw.relation) {
            let (anchor, priority) = self.mode_subject(raw.relation, raw.anchor, raw.span, args)?;
            return Some(Head {
                anchor: Some(anchor),
                kind: HeadKind::Mode(ModeHead { mode, priority }),
                span: raw.span,
            });
        }
        let kind = self.head_kind(raw.relation, raw.span, args)?;
        Some(Head {
            anchor: raw.anchor,
            kind,
            span: raw.span,
        })
    }

    /// The function a mode head such as `skip_analysis` marks: `skip_analysis(F)`, a function
    /// name `skip_analysis("f")`, or the anchor form `F::skip_analysis()`. Exactly one, and
    /// with it the head's `priority`: an integer constant, 0 when not written.
    fn mode_subject(
        &mut self,
        relation: &str,
        anchor: Option<Term>,
        span: Span,
        args: Vec<HeadArg>,
    ) -> Option<(Term, i64)> {
        let mut subjects: Vec<Term> = anchor.into_iter().collect();
        let mut priority = None;
        for arg in args {
            match arg {
                HeadArg::Var(v, _) => subjects.push(Term::Var(v)),
                HeadArg::Lit(Literal::Str(s), _) => subjects.push(Term::Lit(Literal::Str(s))),
                HeadArg::Lit(other, s) => {
                    self.error(s, format!("'{relation}' takes a function, not {other}"));
                    return None;
                }
                HeadArg::Port(p) => {
                    self.error(
                        p.span,
                        format!(
                            "'{relation}' takes a function such as 'F', not a port; it applies \
                             to the whole body"
                        ),
                    );
                    return None;
                }
                HeadArg::Flow(f) => {
                    self.error(
                        f.span,
                        format!(
                            "'{relation}' takes a function such as 'F', not a flow; write the \
                             function's summary as 'propagation' heads"
                        ),
                    );
                    return None;
                }
                HeadArg::Attr(name, Literal::Int(n), s) if name == "priority" => {
                    if priority.replace(n).is_some() {
                        self.error(s, format!("'{relation}' takes one 'priority'"));
                        return None;
                    }
                }
                HeadArg::Attr(name, other, s) if name == "priority" => {
                    self.error(
                        s,
                        format!("'priority' is an integer constant such as 10, not {other}"),
                    );
                    return None;
                }
                HeadArg::Attr(name, _, s) => {
                    self.error(s, format!("'{name}' is not an attribute of '{relation}'"));
                    return None;
                }
            }
        }
        if subjects.len() != 1 {
            self.error(
                span,
                format!(
                    "'{relation}' takes exactly one function; {} were given. Write several \
                     head atoms separated by ',' instead.",
                    subjects.len()
                ),
            );
            return None;
        }
        subjects
            .pop()
            .map(|subject| (subject, priority.unwrap_or(0)))
    }

    fn head_kind(&mut self, relation: &str, span: Span, args: Vec<HeadArg>) -> Option<HeadKind> {
        let mut ports: Vec<PortExpr> = Vec::new();
        let mut flows: Vec<Flow> = Vec::new();
        let mut literals: Vec<(Literal, Span)> = Vec::new();
        let mut attrs: Vec<(String, Literal, Span)> = Vec::new();
        for arg in args {
            match arg {
                HeadArg::Port(p) => ports.push(p),
                HeadArg::Flow(f) => flows.push(f),
                HeadArg::Lit(l, s) => literals.push((l, s)),
                HeadArg::Attr(name, lit, s) => attrs.push((name, lit, s)),
                HeadArg::Var(v, s) => {
                    self.error(
                        s,
                        format!(
                            "'{v}' is a bare variable; '{relation}' takes a port such as \
                             '{v}::return' or '{v}::arg(0)'"
                        ),
                    );
                    return None;
                }
            }
        }
        // `dispatch` is settled first: its attribute forms carry no subject at all, so the
        // one-subject rule below does not apply to them.
        if relation == "dispatch" {
            return self.dispatch_head(span, ports, flows, literals, attrs);
        }
        // Every output relation takes exactly one subject; several subjects are written as
        // several comma-separated head atoms.
        let subjects = ports.len() + flows.len() + literals.len();
        if subjects != 1 {
            self.error(
                span,
                format!(
                    "'{relation}' takes exactly one port, flow or path; {subjects} were given. \
                     Write several head atoms separated by ',' instead."
                ),
            );
            return None;
        }
        match relation {
            "source" | "sink" | "sanitizer" => {
                if !flows.is_empty() {
                    self.error(
                        span,
                        format!(
                            "'{relation}' takes a port, not a flow; a flow is what \
                                 'propagation' and 'bridge' take"
                        ),
                    );
                    return None;
                }
                let Some(port) = ports.pop() else {
                    self.error(
                        span,
                        format!("'{relation}' takes a port such as 'F::return' or 'F::arg(0)'"),
                    );
                    return None;
                };
                if relation == "sanitizer" {
                    for (name, _, aspan) in attrs {
                        self.error(
                            aspan,
                            format!(
                                "'{name}' is not an attribute of 'sanitizer', which takes none"
                            ),
                        );
                    }
                    return Some(HeadKind::Sanitizer { port });
                }
                let mut saturating = false;
                let mut wildcard = true;
                let mut label = None;
                for (name, lit, aspan) in attrs {
                    match (relation, name.as_str()) {
                        (_, "kind") => match lit {
                            Literal::Str(s) => label = Some(s),
                            other => {
                                self.error(aspan, format!("'kind' must be a string; found {other}"))
                            }
                        },
                        ("source", "saturating") => match lit {
                            Literal::Bool(b) => saturating = b,
                            other => self.error(
                                aspan,
                                format!("'saturating' must be a boolean; found {other}"),
                            ),
                        },
                        ("sink", "wildcard") => match lit {
                            Literal::Bool(b) => wildcard = b,
                            other => self.error(
                                aspan,
                                format!("'wildcard' must be a boolean; found {other}"),
                            ),
                        },
                        ("source", "wildcard") => self.error(
                            aspan,
                            "'wildcard' is a sink attribute; a source uses 'saturating'",
                        ),
                        ("sink", "saturating") => self.error(
                            aspan,
                            "'saturating' is a source attribute; a sink uses 'wildcard'",
                        ),
                        (_, other) => self.error(
                            aspan,
                            format!(
                                "'{other}' is not an attribute of '{relation}'; expected one of \
                                 'kind', {}",
                                if relation == "source" {
                                    "'saturating'"
                                } else {
                                    "'wildcard'"
                                }
                            ),
                        ),
                    }
                }
                if relation == "source" {
                    Some(HeadKind::Source {
                        port,
                        saturating,
                        label,
                    })
                } else {
                    Some(HeadKind::Sink {
                        port,
                        wildcard,
                        label,
                    })
                }
            }
            "propagation" | "bridge" => {
                let Some(flow) = flows.pop() else {
                    self.error(
                        span,
                        format!(
                            "'{relation}' takes a flow such as 'F::return <- F::arg(0)', not a \
                             bare port"
                        ),
                    );
                    return None;
                };
                for (name, _, aspan) in attrs {
                    self.error(
                        aspan,
                        format!("'{name}' is not an attribute of '{relation}'"),
                    );
                }
                if relation == "propagation" {
                    Some(HeadKind::Propagation { flow })
                } else {
                    Some(HeadKind::Bridge { flow })
                }
            }
            "access_paths" => {
                for (name, _, aspan) in attrs {
                    self.error(
                        aspan,
                        format!("'{name}' is not an attribute of 'access_paths'"),
                    );
                }
                let Some((lit, lspan)) = literals.pop() else {
                    self.error(span, "'access_paths' takes a string such as \".next.next\"");
                    return None;
                };
                let Literal::Str(text) = lit else {
                    self.error(
                        lspan,
                        "'access_paths' takes a string such as \".next.next\"",
                    );
                    return None;
                };
                match ctadl_ir::cir::parse_segments(&text) {
                    Ok(segments) if segments.is_empty() => {
                        self.error(
                            lspan,
                            "the empty path is always registered; name at least one segment, \
                             e.g. \".next.next\"",
                        );
                        None
                    }
                    Ok(segments) => Some(HeadKind::DeclaredPath { text, segments }),
                    Err(e) => {
                        self.error(lspan, format!("malformed access path {text:?}: {e}"));
                        None
                    }
                }
            }
            other => {
                self.error(span, format!("unknown output relation '{other}'"));
                None
            }
        }
    }

    /// A `dispatch` head: `K::dispatch(return <- arg(0))`, or one of the attribute forms
    /// `resolve = "inline"` / `resolve = "skip"` / `closure_shaped = true`.
    ///
    /// Exactly one of the three (a flow, `resolve`, `closure_shaped`), as on [`DispatchHead`]. The
    /// one combination is `resolve = "inline"` with a flow, the JSON's `resolve` beside a
    /// `propagation`: inlined, and summarized too.
    fn dispatch_head(
        &mut self,
        span: Span,
        ports: Vec<PortExpr>,
        mut flows: Vec<Flow>,
        literals: Vec<(Literal, Span)>,
        attrs: Vec<(String, Literal, Span)>,
    ) -> Option<HeadKind> {
        if !ports.is_empty() {
            self.error(
                span,
                "'dispatch' takes a flow such as 'K::dispatch(return <- arg(0))', not a bare port",
            );
            return None;
        }
        if let Some((_, lspan)) = literals.first() {
            self.error(
                *lspan,
                "'dispatch' takes a flow or an attribute, not a string",
            );
            return None;
        }
        let mut disposition: Option<DispatchHead> = None;
        let mut set = |this: &mut Self, d: DispatchHead, at: Span| {
            if disposition.is_some() {
                this.error(
                    at,
                    "a 'dispatch' head says exactly one thing; write a separate head atom for \
                     each, or a separate rule",
                );
            } else {
                disposition = Some(d);
            }
        };
        for (name, lit, aspan) in attrs {
            match name.as_str() {
                "resolve" => match &lit {
                    Literal::Str(v) if v == "inline" => set(self, DispatchHead::Inline, aspan),
                    Literal::Str(v) if v == "skip" => set(self, DispatchHead::Skip, aspan),
                    Literal::Str(other) => self.error(
                        aspan,
                        format!(
                            "unknown 'resolve' value {other:?}; expected \"inline\" or \"skip\""
                        ),
                    ),
                    other => {
                        self.error(aspan, format!("'resolve' must be a string; found {other}"))
                    }
                },
                "closure_shaped" => match lit {
                    Literal::Bool(true) => set(self, DispatchHead::ClosureShaped, aspan),
                    // `false` is not a head: it derives nothing, exactly as in the JSON format.
                    Literal::Bool(false) => return None,
                    other => self.error(
                        aspan,
                        format!("'closure_shaped' must be a boolean; found {other}"),
                    ),
                },
                other => self.error(
                    aspan,
                    format!(
                        "'{other}' is not an attribute of 'dispatch'; expected 'resolve' or \
                         'closure_shaped'"
                    ),
                ),
            }
        }
        if let Some(flow) = flows.pop() {
            if !flows.is_empty() {
                self.error(
                    span,
                    "'dispatch' takes one flow per head atom; write several head atoms \
                     separated by ','",
                );
                return None;
            }
            // Inlining may carry a summary as well; nothing else may.
            let disposition = match disposition {
                None => DispatchHead::Flow(flow),
                Some(DispatchHead::Inline) => DispatchHead::InlineFlow(flow),
                Some(_) => {
                    self.error(
                        span,
                        "a 'dispatch' head carries a flow or an attribute, never both, except \
                         'resolve = \"inline\"': a signature that is modelled is not also skipped \
                         or closure-shaped",
                    );
                    return None;
                }
            };
            return Some(HeadKind::Dispatch { disposition });
        }
        match disposition {
            Some(disposition) => Some(HeadKind::Dispatch { disposition }),
            None => {
                self.error(
                    span,
                    "'dispatch' needs a flow such as 'K::dispatch(return <- arg(0))', or one of \
                     'resolve = \"inline\"', 'resolve = \"skip\"', 'closure_shaped = true'",
                );
                None
            }
        }
    }

    fn head_arg(&mut self, raw: RawHeadArg<'_>) -> Option<HeadArg> {
        match raw {
            RawHeadArg::Attr(name, lit, span) => Some(HeadArg::Attr(name.to_string(), lit, span)),
            RawHeadArg::Flow(f) => self.flow(f).map(HeadArg::Flow),
            RawHeadArg::Port(p) => self.port_expr(p).map(HeadArg::Port),
            RawHeadArg::Lit(lit, span) => Some(HeadArg::Lit(lit, span)),
            RawHeadArg::Var(v, span) => Some(HeadArg::Var(v.to_string(), span)),
        }
    }

    fn flow(&mut self, raw: RawFlow<'_>) -> Option<Flow> {
        let left = self.port_expr(raw.left)?;
        let right = self.port_expr(raw.right)?;
        Some(Flow {
            left,
            right,
            op: raw.op,
            span: raw.span,
        })
    }

    fn port_expr(&mut self, raw: RawPortExpr<'_>) -> Option<PortExpr> {
        let base = self.port_base(raw.base);
        let path: Vec<PathSegment> = raw
            .path
            .into_iter()
            .filter_map(|seg| self.path_seg(seg))
            .collect();
        // `#value` is the analysis's terminal value segment (`ctadl_ir::cir::PathSegment::Value`): nothing
        // follows it in any admissible path, so a port that names a segment after it matches
        // nothing.
        if let Some(i) = path.iter().position(PathSegment::is_value)
            && i + 1 != path.len()
        {
            self.error(
                raw.span,
                "`#value` is the reserved value field and must be the port's last segment",
            );
            return None;
        }
        // Paths are compared only in normal form (`docs/ir.md`), so `arg(0).[0].f` is
        // `arg(0).f` and `arg(0).[4].[4]` is `arg(0).[8]`.
        let path = ctadl_ir::cir::path::normalize(path);
        Some(PortExpr {
            anchor: raw.anchor,
            port: Port { base: base?, path },
            span: raw.span,
        })
    }

    fn port_base(&mut self, raw: RawPortBase<'_>) -> Option<PortBase> {
        match raw {
            RawPortBase::Return => Some(PortBase::Return),
            RawPortBase::Arg(RawArgSel::Int(text), span) => match text.parse::<i16>() {
                Ok(i) if i >= 0 => Some(PortBase::Arg(i)),
                Ok(_) => {
                    self.error(span, "an argument index must not be negative");
                    None
                }
                Err(e) => {
                    self.error(span, format!("argument index out of range: {e}"));
                    None
                }
            },
            RawPortBase::Arg(RawArgSel::Wildcard, _) => Some(PortBase::AnyArg),
            RawPortBase::Arg(RawArgSel::Var(v), _) => Some(PortBase::ArgVar(v.to_string())),
            RawPortBase::Local(v) => Some(PortBase::Local(v.to_string())),
            RawPortBase::GlobalSelf => Some(PortBase::GlobalSelf),
        }
    }

    fn path_seg(&mut self, raw: RawPathSeg<'_>) -> Option<PathSegment> {
        match raw {
            RawPathSeg::Offset(text, span) => match text.parse::<i64>() {
                Ok(v) => Some(PathSegment::Offset(Offset(v))),
                Err(e) => {
                    self.error(span, format!("offset out of range: {e}"));
                    None
                }
            },
            RawPathSeg::Symbol(text, quoted, span) => {
                if text.is_empty() {
                    self.error(span, "an access-path segment cannot be empty");
                    return None;
                }
                if text == "*" && !quoted {
                    self.error(
                        span,
                        "`.*` is not a path segment: a port names exact paths. Use a sink's \
                         `wildcard` or a source's `saturating`, or `.\"*\"` for a field named `*`",
                    );
                    return None;
                }
                Some(match text.as_str() {
                    ctadl_ir::cir::path_syntax::DEREF if !quoted => PathSegment::Deref,
                    ctadl_ir::cir::path_syntax::VALUE if !quoted => PathSegment::Value,
                    _ => PathSegment::Field(Symbol::from(text.as_str())),
                })
            }
        }
    }

    // -----------------------------------------------------------------------
    // Bodies
    // -----------------------------------------------------------------------

    fn or_expr(&mut self, raw: RawOr<'_>) -> Option<BodyItem> {
        let mut parts = Vec::new();
        for conj in raw {
            parts.push(self.and_expr(conj)?);
        }
        Some(if parts.len() == 1 {
            parts.pop().expect("checked len")
        } else {
            BodyItem::Or(parts)
        })
    }

    fn and_expr(&mut self, raw: Vec<RawUnary<'_>>) -> Option<BodyItem> {
        let mut parts = Vec::new();
        for unary in raw {
            parts.push(self.unary_expr(unary)?);
        }
        Some(if parts.len() == 1 {
            parts.pop().expect("checked len")
        } else {
            BodyItem::And(parts)
        })
    }

    fn unary_expr(&mut self, raw: RawUnary<'_>) -> Option<BodyItem> {
        let mut item = self.atom_expr(raw.atom)?;
        // `!!a` is `a`; fold rather than nesting, so the checker sees the parity it cares about.
        for _ in 0..(raw.negations % 2) {
            item = BodyItem::Not(Box::new(item));
        }
        Some(item)
    }

    fn atom_expr(&mut self, raw: RawAtomExpr<'_>) -> Option<BodyItem> {
        match raw {
            RawAtomExpr::Paren(inner) => self.or_expr(inner),
            RawAtomExpr::Rel(rel) => Some(BodyItem::Atom(self.rel_atom(rel))),
            RawAtomExpr::Test { lhs, op, rhs, span } => {
                self.test_expr(lhs, op, rhs, span).map(BodyItem::Atom)
            }
        }
    }

    fn rel_atom(&mut self, raw: RawRelAtom<'_>) -> Atom {
        let mut columns = Vec::new();
        let mut attrs = Vec::new();
        for arg in raw.args {
            match arg {
                RawRelArg::Attr {
                    name,
                    op,
                    rhs,
                    span,
                } => {
                    if let Some(op) = self.cmp_op(&op) {
                        attrs.push(AttrConstraint {
                            name: name.to_string(),
                            op,
                            rhs,
                            span,
                        });
                    }
                }
                RawRelArg::Term(term, span) => {
                    if !attrs.is_empty() {
                        // Positional columns come first; a column written after an attribute
                        // reads as though the attribute bound it.
                        self.error(
                            span,
                            "positional columns must come before attribute constraints",
                        );
                    }
                    columns.push(term);
                }
            }
        }
        Atom {
            name: raw.name.to_string(),
            columns,
            attrs,
            span: raw.span,
        }
    }

    /// `X = Y` and friends, in atom position. Modeled as a two-column atom named after the
    /// operator so the planner treats every filter the same way.
    fn test_expr(&mut self, lhs: Term, op: RawOp<'_>, rhs: Rhs, span: Span) -> Option<Atom> {
        let op = self.cmp_op(&op)?;
        Some(Atom {
            name: format!("${op}"),
            columns: vec![lhs],
            attrs: vec![AttrConstraint {
                name: String::new(),
                op,
                rhs,
                span,
            }],
            span,
        })
    }

    fn cmp_op(&mut self, op: &RawOp<'_>) -> Option<CmpOp> {
        match op.0 {
            "=" => Some(CmpOp::Eq),
            "!=" => Some(CmpOp::Ne),
            "<" => Some(CmpOp::Lt),
            "<=" => Some(CmpOp::Le),
            ">" => Some(CmpOp::Gt),
            ">=" => Some(CmpOp::Ge),
            "in" => Some(CmpOp::In),
            "<-" => {
                // Lexed on purpose; see the note on `attr_op`.
                self.error(
                    op.1,
                    "'<-' is a flow arrow and is not allowed here. For a comparison against a \
                     negative number write '< -1', with a space.",
                );
                None
            }
            other => unreachable!("unexpected comparison operator {other}"),
        }
    }
}

/// What an attribute was compared with, for a message that says why it is not a string.
fn describe_rhs(rhs: &Rhs) -> String {
    match rhs {
        Rhs::Term(Term::Lit(lit)) => lit.to_string(),
        Rhs::Term(Term::Var(v)) => format!("the variable '{v}'"),
        Rhs::Term(Term::Wildcard) => "'_'".to_string(),
        Rhs::Set(_) => "a set".to_string(),
    }
}

/// One argument of an output atom, before it is sorted into the relation's own shape.
enum HeadArg {
    Attr(String, Literal, Span),
    Flow(Flow),
    Port(PortExpr),
    Lit(Literal, Span),
    Var(String, Span),
}

/// String-literal escapes: `\"`, `\\`, `\n`, `\t`, `\r`, and `\<anything>` for the literal char.
///
/// Deliberately *not* the path escape set. A quoted path segment
/// (`arg(4)."weird.field[0]"`) carries its dots and brackets literally: the quotes are what take
/// them out of the path grammar, so re-interpreting `\.` here would need a second escape level
/// for no gain.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}
