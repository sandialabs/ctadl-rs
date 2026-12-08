/*! The abstract syntax of the model-matching DSL.

Everything here is program-independent: a parsed file can be checked, printed and diffed with no
artifact in hand, which is what lets `ctadl` validate a model file before anything is imported.
Nothing in this module knows what a `ProgramMatchIndex` is.
*/

use std::fmt;

use ctadl_ir::cir::PathSegment;

use crate::facts::Label;
use crate::models::FormalIndexTypeTag;

/// A byte range in the source file, for error reporting.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    /// The 1-based (line, column) this span starts at, given the file it came from.
    pub fn line_col(&self, source: &str) -> (usize, usize) {
        let mut line = 1usize;
        let mut col = 1usize;
        for (i, ch) in source.char_indices() {
            if i >= self.start {
                break;
            }
            if ch == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        (line, col)
    }
}

/// A whole model file: the rules and the `query` statements, each in file order.
#[derive(Clone, Debug, Default)]
pub struct Program {
    pub rules: Vec<Rule>,
    pub queries: Vec<Query>,
}

/// One `heads :- body;` statement. An empty `body` is a fact.
#[derive(Clone, Debug)]
pub struct Rule {
    /// Position among the file's rules, 0-based; a `query` statement is not a rule and takes
    /// no position. This is what diagnostics name a rule by, and it is the DSL's counterpart of
    /// a JSON generator index.
    pub index: usize,
    pub heads: Vec<Head>,
    pub body: Vec<BodyItem>,
    pub span: Span,
}

impl Rule {
    /// Which phase consumes this rule's heads. A rule may contribute to both.
    pub fn phases(&self) -> (bool, bool) {
        let mut index_time = false;
        let mut query_time = false;
        for head in &self.heads {
            match head.kind {
                HeadKind::Source { .. } | HeadKind::Sink { .. } | HeadKind::Sanitizer { .. } => {
                    query_time = true
                }
                // A dispatch model is read by codegen as it lowers each call site, so it is
                // index-time like a propagation, never query-time.
                HeadKind::Propagation { .. }
                | HeadKind::Bridge { .. }
                | HeadKind::DeclaredPath { .. }
                | HeadKind::Dispatch { .. }
                | HeadKind::Mode(_) => index_time = true,
            }
        }
        (index_time, query_time)
    }
}

/// A `query(<side> -> <side>, name = "...");` statement: which paths a run reports, from the
/// sources the left side selects to the sinks the right side selects, or to the calls that
/// absorb a value when the right side names `absorbing`.
///
/// It is a statement of its own, not a head: it derives nothing and no phase matches it.
#[derive(Clone, Debug)]
pub struct Query {
    pub name: Option<String>,
    pub source: Side,
    pub sink: Side,
    pub target: Target,
    pub span: Span,
}

/// What the right side of a [`Query`] names: `sink`, the declared sinks, or `absorbing`, the
/// calls that absorb a value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Target {
    #[default]
    Sink,
    Absorbing,
}

impl Target {
    /// The relation the right side names.
    pub fn relation(self) -> &'static str {
        match self {
            Target::Sink => "sink",
            Target::Absorbing => "absorbing",
        }
    }
}

impl Query {
    /// The query in one fixed spelling: `any` left out, constraints in written order, set
    /// members sorted, and no `name`. Two queries with the same text select the same sources
    /// and sinks under the same quantifiers.
    pub fn canonical_text(&self) -> String {
        format!(
            "query({} -> {});",
            self.source.canonical_text("source"),
            self.sink.canonical_text(self.target.relation())
        )
    }
}

/// One end of a [`Query`]: a quantifier and a selection by `kind`. Which relation it names is
/// fixed by the end: `source` on the left, and on the right `sink` or `absorbing`, as the
/// query's [`Target`] records.
#[derive(Clone, Debug)]
pub struct Side {
    /// `each`: one path per selected source (or sink). Otherwise `any`: one path in all.
    pub each: bool,
    /// Every constraint must hold of a kind for the side to select it. None selects every
    /// endpoint, with kinds or without.
    pub kinds: Vec<KindConstraint>,
    pub span: Span,
}

impl Side {
    /// Whether an endpoint with kinds `kinds` is selected by this side: always when the side
    /// has no constraint, and otherwise when one of the kinds satisfies every constraint, so
    /// never when `kinds` is empty.
    pub fn selects(&self, kinds: &[Label]) -> bool {
        self.kinds.is_empty()
            || kinds
                .iter()
                .any(|k| self.kinds.iter().all(|c| c.holds(k.0.as_ref())))
    }

    fn canonical_text(&self, relation: &str) -> String {
        let mut out = String::new();
        if self.each {
            out.push_str("each ");
        }
        out.push_str(relation);
        if !self.kinds.is_empty() {
            let kinds: Vec<String> = self
                .kinds
                .iter()
                .map(KindConstraint::canonical_text)
                .collect();
            out.push_str(&format!("({})", kinds.join(", ")));
        }
        out
    }
}

/// One constraint of a [`Side`] on an endpoint's `kind`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KindConstraint {
    Eq(String),
    Ne(String),
    In(Vec<String>),
}

impl KindConstraint {
    pub fn holds(&self, kind: &str) -> bool {
        match self {
            KindConstraint::Eq(k) => k == kind,
            KindConstraint::Ne(k) => k != kind,
            KindConstraint::In(ks) => ks.iter().any(|k| k == kind),
        }
    }

    fn canonical_text(&self) -> String {
        use super::migrate::quote;
        match self {
            KindConstraint::Eq(k) => format!("kind = {}", quote(k)),
            KindConstraint::Ne(k) => format!("kind != {}", quote(k)),
            KindConstraint::In(ks) => {
                let mut ks: Vec<&String> = ks.iter().collect();
                ks.sort();
                ks.dedup();
                let ks: Vec<String> = ks.into_iter().map(|k| quote(k)).collect();
                format!("kind in {{{}}}", ks.join(", "))
            }
        }
    }
}

/// One output atom.
#[derive(Clone, Debug)]
pub struct Head {
    /// The `S::` prefix, if written. A port inside the atom that carries no anchor of its own
    /// takes this one.
    pub anchor: Option<Term>,
    pub kind: HeadKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum HeadKind {
    Source {
        port: PortExpr,
        /// Any path extending the source port's path is tainted too. Default false.
        saturating: bool,
        /// The `kind`, if the head gives one. A head without one adds no kind to the endpoints
        /// it matches.
        label: Option<String>,
    },
    Sink {
        port: PortExpr,
        /// Match any extension of the port's path. Default true.
        wildcard: bool,
        /// As for a source.
        label: Option<String>,
    },
    /// A port whose output, as the caller sees it, is safe: the query cuts a flow path that
    /// crosses the call onto it. It takes no attribute.
    Sanitizer {
        port: PortExpr,
    },
    Propagation {
        flow: Flow,
    },
    Bridge {
        flow: Flow,
    },
    DeclaredPath {
        /// Written literally, in the canonical path grammar (`.next.next`).
        text: String,
        segments: Vec<PathSegment>,
    },
    /// A model for a call *signature* rather than a function: what `find: "dispatch"` is in the
    /// JSON format. Anchored at a `callsig` key, whose model replaces the site's whole target
    /// set.
    Dispatch {
        disposition: DispatchHead,
    },
    /// `skip_analysis(F)`, `mem2reg_full(F)`, … -- a directive about how `F` is lowered, which
    /// the index reads before it lowers `F`'s import. The function is the head's anchor. The
    /// JSON's `modes`.
    Mode(ModeHead),
}

/// A mode head: the mode, and the priority it is claimed at.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ModeHead {
    pub mode: FunctionMode,
    /// `priority = N`, 0 when the head does not say. Of the modes claimed on one function and
    /// [`ModeAxis`], the highest priority wins; two different modes at that priority are an
    /// error.
    pub priority: i64,
}

/// What a mode head says about how its function is lowered.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FunctionMode {
    /// `skip_analysis(F)` -- codegen does not lower `F`'s body, so the models written for `F`
    /// are its entire behavior.
    SkipAnalysis,
    /// `analyze(F)` -- lower `F`'s body. The opposite of `skip_analysis`, for overriding one.
    Analyze,
    /// `mem2reg_full(F)` -- promote all of `F`'s stack slots, whatever its size.
    Mem2RegFull,
    /// `mem2reg_window(F)` -- never promote all of `F`'s stack slots, whatever its size.
    Mem2RegWindow,
    /// `noreturn(F)` -- a call to `F` never returns, so the index drops the code after it.
    NoReturn,
    /// `returns(F)` -- a call to `F` may return. The opposite of `noreturn`, for overriding one;
    /// it also keeps the index from inferring that `F` never returns.
    Returns,
}

impl FunctionMode {
    pub const ALL: [FunctionMode; 6] = [
        FunctionMode::SkipAnalysis,
        FunctionMode::Analyze,
        FunctionMode::Mem2RegFull,
        FunctionMode::Mem2RegWindow,
        FunctionMode::NoReturn,
        FunctionMode::Returns,
    ];

    /// The head's relation name.
    pub fn relation_name(self) -> &'static str {
        match self {
            FunctionMode::SkipAnalysis => "skip_analysis",
            FunctionMode::Analyze => "analyze",
            FunctionMode::Mem2RegFull => "mem2reg_full",
            FunctionMode::Mem2RegWindow => "mem2reg_window",
            FunctionMode::NoReturn => "noreturn",
            FunctionMode::Returns => "returns",
        }
    }

    /// The JSON `modes` value it translates. `analyze`, `noreturn` and `returns` have none.
    pub fn json_name(self) -> Option<&'static str> {
        match self {
            FunctionMode::SkipAnalysis => Some("skip-analysis"),
            FunctionMode::Analyze => None,
            FunctionMode::Mem2RegFull => Some("mem2reg-full"),
            FunctionMode::Mem2RegWindow => Some("mem2reg-window"),
            FunctionMode::NoReturn | FunctionMode::Returns => None,
        }
    }

    /// The setting this mode is one value of. Modes on different axes never conflict.
    pub fn axis(self) -> ModeAxis {
        match self {
            FunctionMode::SkipAnalysis | FunctionMode::Analyze => ModeAxis::Body,
            FunctionMode::Mem2RegFull | FunctionMode::Mem2RegWindow => ModeAxis::Mem2Reg,
            FunctionMode::NoReturn | FunctionMode::Returns => ModeAxis::Return,
        }
    }

    pub fn from_relation_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.relation_name() == name)
    }

    pub fn from_json_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.json_name() == Some(name))
    }
}

/// One per-function setting the mode heads choose a value of.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum ModeAxis {
    /// Whether the body is lowered: `skip_analysis` or `analyze`.
    Body,
    /// Full stack-slot promotion: `mem2reg_full` or `mem2reg_window`.
    Mem2Reg,
    /// Whether a call returns: `noreturn` or `returns`.
    Return,
}

/// What a `dispatch` head says. Exactly one per head, which is what keeps "forgot the model" and
/// "meant to discard" different documents.
#[derive(Clone, Debug)]
pub enum DispatchHead {
    /// `K::dispatch(return <- arg(0))` -- one flow of the summary this signature gets. Several
    /// flows may share a head, and several heads may share a key; they accumulate.
    Flow(Flow),
    /// `K::dispatch(resolve = "inline")` -- defer to hybrid inlining.
    Inline,
    /// `K::dispatch(resolve = "inline", return <- arg(0))` -- inline, and also apply this flow
    /// of a summary. Several such heads on one key accumulate, as `Flow` heads do.
    InlineFlow(Flow),
    /// `K::dispatch(resolve = "skip")` -- this call moves nothing. The JSON spells it as an
    /// empty `propagation` list, which has no counterpart in a language whose heads are atoms.
    Skip,
    /// `K::dispatch(closure_shaped = true)` -- a report-time marker, not a resolution rule.
    ClosureShaped,
}

impl DispatchHead {
    pub fn flow(&self) -> Option<&Flow> {
        match self {
            DispatchHead::Flow(flow) | DispatchHead::InlineFlow(flow) => Some(flow),
            DispatchHead::Inline | DispatchHead::Skip | DispatchHead::ClosureShaped => None,
        }
    }
}

impl HeadKind {
    /// The flows a head's ports belong to: one for a flow head, none for a port or a fact.
    pub fn flow(&self) -> Option<&Flow> {
        match self {
            HeadKind::Propagation { flow } | HeadKind::Bridge { flow } => Some(flow),
            HeadKind::Dispatch { disposition } => disposition.flow(),
            HeadKind::Source { .. }
            | HeadKind::Sink { .. }
            | HeadKind::Sanitizer { .. }
            | HeadKind::DeclaredPath { .. }
            | HeadKind::Mode(_) => None,
        }
    }

    pub fn relation_name(&self) -> &'static str {
        match self {
            HeadKind::Source { .. } => "source",
            HeadKind::Sink { .. } => "sink",
            HeadKind::Sanitizer { .. } => "sanitizer",
            HeadKind::Propagation { .. } => "propagation",
            HeadKind::Bridge { .. } => "bridge",
            HeadKind::DeclaredPath { .. } => "access_paths",
            HeadKind::Dispatch { .. } => "dispatch",
            HeadKind::Mode(head) => head.mode.relation_name(),
        }
    }
}

/// `left -> right`, `left <- right`, `left <-> right`, and the deep reads `left <-* right` and
/// `left *-> right`.
///
/// The written operands are kept as written, and the arrow with them. Normalizing to src/dst at
/// parse time would lose which side is which, and a bridge needs it: the left port is side A
/// (the call side, in the caller's own vocabulary) and the right is side B (the implementation),
/// whichever way the data flows.
#[derive(Clone, Debug)]
pub struct Flow {
    pub left: PortExpr,
    pub right: PortExpr,
    pub op: FlowOp,
    pub span: Span,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FlowOp {
    /// `->`
    ToRight,
    /// `<-`
    ToLeft,
    /// `<->`
    Both,
    /// `<-*`: the left port reads everything under the right one. The star sits on the source.
    DeepToLeft,
    /// `*->`: the right port reads everything under the left one.
    DeepToRight,
    /// A deep arrow with its star on a destination (`*<-`, `->*`, `*<->`, `<->*`, `<-*->`),
    /// spelled as written. It parses so that the checker can say what is wrong with it, and
    /// never survives checking.
    StarredDestination(&'static str),
}

impl FlowOp {
    /// Whether this is a deep read: the destination reads its source and every path under it.
    pub fn is_deep(self) -> bool {
        matches!(self, FlowOp::DeepToLeft | FlowOp::DeepToRight)
    }
}

impl Flow {
    /// Where the data comes from, for a one-directional flow. `<->` reports the right operand
    /// and the caller is expected to also emit the mirror row. A deep arrow reads like its
    /// ordinary one.
    pub fn src(&self) -> &PortExpr {
        match self.op {
            FlowOp::ToRight | FlowOp::DeepToRight => &self.left,
            FlowOp::ToLeft | FlowOp::Both | FlowOp::DeepToLeft | FlowOp::StarredDestination(_) => {
                &self.right
            }
        }
    }

    /// Where the data arrives. See [`Self::src`].
    pub fn dst(&self) -> &PortExpr {
        match self.op {
            FlowOp::ToRight | FlowOp::DeepToRight => &self.right,
            FlowOp::ToLeft | FlowOp::Both | FlowOp::DeepToLeft | FlowOp::StarredDestination(_) => {
                &self.left
            }
        }
    }

    /// Whether the flow is a deep read (`<-*` or `*->`).
    pub fn is_deep(&self) -> bool {
        self.op.is_deep()
    }
}

/// A port, possibly anchored: `F::arg(0).foo[2]`.
#[derive(Clone, Debug)]
pub struct PortExpr {
    pub anchor: Option<Term>,
    pub port: Port,
    pub span: Span,
}

/// The port itself, with no anchor.
#[derive(Clone, Debug)]
pub struct Port {
    pub base: PortBase,
    pub path: Vec<PathSegment>,
}

#[derive(Clone, Debug)]
pub enum PortBase {
    Return,
    /// `arg(2)`.
    Arg(i16),
    /// `arg(_)` — expanded by the engine over the function's arity.
    AnyArg,
    /// `arg(I)` where `I` is bound in the body.
    ArgVar(String),
    /// `local(L)` where `L` is bound in the body by `local(F, L)`. A source/sink port only.
    Local(String),
    /// `self`, the global a port is anchored at: `G::self.deref`, with `G` bound by
    /// `global(G)` (G7 of `docs/ir.md`).
    GlobalSelf,
}

impl PortBase {
    /// The `(tag, index)` pair the match structures carry, for the cases that need no binding.
    /// `ArgVar` and `Local` have none until the rule is grounded.
    pub fn tag(&self) -> Option<(FormalIndexTypeTag, Option<i16>)> {
        match self {
            PortBase::Return => Some((FormalIndexTypeTag::Return, None)),
            PortBase::Arg(i) => Some((FormalIndexTypeTag::Index, Some(*i))),
            PortBase::AnyArg => Some((FormalIndexTypeTag::AnyArgument, None)),
            PortBase::ArgVar(_) | PortBase::Local(_) | PortBase::GlobalSelf => None,
        }
    }

    /// The body variable the port reads: `I` in `arg(I)`, `L` in `local(L)`.
    pub fn var(&self) -> Option<&str> {
        match self {
            PortBase::ArgVar(v) | PortBase::Local(v) => Some(v),
            _ => None,
        }
    }
}

/// A body conjunct. `,` between two of these is the conjunction; `&&` / `||` inside one is a
/// boolean combination of tests.
#[derive(Clone, Debug)]
pub enum BodyItem {
    Atom(Atom),
    /// `!atom`, and the boolean forms, which are only ever filters.
    Not(Box<BodyItem>),
    And(Vec<BodyItem>),
    Or(Vec<BodyItem>),
}

/// One relation atom or one operator application.
#[derive(Clone, Debug)]
pub struct Atom {
    pub name: String,
    /// Positional columns.
    pub columns: Vec<Term>,
    /// Attribute constraints, in written order.
    pub attrs: Vec<AttrConstraint>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct AttrConstraint {
    pub name: String,
    pub op: CmpOp,
    pub rhs: Rhs,
    pub span: Span,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
}

impl fmt::Display for CmpOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            CmpOp::Eq => "=",
            CmpOp::Ne => "!=",
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Gt => ">",
            CmpOp::Ge => ">=",
            CmpOp::In => "in",
        };
        f.write_str(s)
    }
}

#[derive(Clone, Debug)]
pub enum Rhs {
    Term(Term),
    Set(Vec<Literal>),
}

#[derive(Clone, Debug)]
pub enum Term {
    Var(String),
    Lit(Literal),
    /// `_`: matches anything, binds nothing, and every occurrence is independent.
    Wildcard,
}

impl Term {
    pub fn as_var(&self) -> Option<&str> {
        match self {
            Term::Var(v) => Some(v),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Literal {
    Str(String),
    Int(i64),
    Bool(bool),
}

impl fmt::Display for Literal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Literal::Str(s) => write!(f, "{s:?}"),
            Literal::Int(i) => write!(f, "{i}"),
            Literal::Bool(b) => write!(f, "{b}"),
        }
    }
}

impl Program {
    /// Whether any rule's body reads `callsig`. See
    /// [`PortcullisModelSet::uses_callsig`](super::PortcullisModelSet::uses_callsig).
    pub fn uses_callsig(&self) -> bool {
        fn in_item(item: &BodyItem) -> bool {
            match item {
                BodyItem::Atom(atom) => atom.name == "callsig",
                BodyItem::Not(inner) => in_item(inner),
                BodyItem::And(items) | BodyItem::Or(items) => items.iter().any(in_item),
            }
        }
        self.rules.iter().any(|r| r.body.iter().any(in_item))
    }
}

/// Every relation name the language reserves, whether or not a rule can currently use it.
///
/// The language reserves *all* relation names: they are built in, so a model file cannot define
/// one, and a name that is not here is a typo rather than a user relation.
pub const BUILTIN_RELATIONS: &[&str] = &[
    "fun",
    "name_of",
    "callsig",
    "param",
    "local",
    "global",
    "callsite",
    "subclass",
    "subclass*",
    "subclass+",
    "uses_field",
    "allocator",
];

/// Operators usable in atom position. Not relations: they filter, they never generate.
pub const BUILTIN_OPERATORS: &[&str] = &["regex_match"];

/// The output relations a head may name.
pub const OUTPUT_RELATIONS: &[&str] = &[
    "source",
    "sink",
    "sanitizer",
    "propagation",
    "bridge",
    "access_paths",
    "dispatch",
    "skip_analysis",
    "analyze",
    "mem2reg_full",
    "mem2reg_window",
    "noreturn",
    "returns",
];

/// Attribute names each built-in relation honors.
pub fn relation_attributes(name: &str) -> &'static [&'static str] {
    match name {
        "fun" => &[
            "name",
            "arity",
            "language",
            "parent",
            "signature",
            "has_code",
            "import",
        ],
        // A signature key has no body, so `arity` and `has_code` are absent rather than
        // always-false. `language` and `import` are those of the import whose call site the
        // key was read from, as on `fun`.
        "callsig" => &[
            "name",
            "parent",
            "signature",
            "qualified-id",
            "language",
            "import",
        ],
        "callsite" => &["callee_string"],
        "local" => &["name"],
        // `import` is an import that declares the global; a global several declare is one
        // variable (G3) and matches each of them.
        "global" => &["name", "import"],
        "allocator" => &["kind", "by"],
        _ => &[],
    }
}

/// How many positional columns each built-in relation takes.
pub fn relation_arity(name: &str) -> Option<usize> {
    match name {
        "fun" => Some(1),
        "name_of" => Some(2),
        "callsig" => Some(1),
        "param" => Some(2),
        "local" => Some(2),
        "global" => Some(1),
        "callsite" => Some(2),
        "subclass" | "subclass*" | "subclass+" => Some(2),
        "uses_field" => Some(2),
        "allocator" => Some(1),
        "regex_match" => Some(2),
        _ => None,
    }
}
