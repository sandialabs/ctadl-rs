//! A compositional data flow analysis with hybrid inlining: every procedure
//! gets a summary, and a critical statement, one whose effect depends on
//! the points-to set of an operand, is decided conditionally in the
//! procedure that contains it instead of being propagated to its callers.
//!
//! [`run_hybrid`] builds a [`HybridAnalysis`], calls `run()`, and hands it
//! back.
//!
//! The rules are not written yet: this is the analysis's interface, and
//! every body is a `todo!` stub. The relations a caller reads are reached through
//! the accessors under "Relations", each named after its relation.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ctadl_index::facts::FlowVariable;
use ctadl_ir::cir::PathSegment;

use crate::access_path::{AccessPath, Cx, PtVal, Show, fmt_segment};
use crate::cond::{Cond, Conds, Guard, HybridSummary};
use crate::ir::{Const, IntoRoot, Proc, Program, Stmt};
use crate::path_set::{PathCheck, PathSet};

pub use crate::ir::{
    BASE_SLOT, CALLEE_SLOT, FNPTR_SIG, INDEX_SLOT, INTENT_SLOT, RECV_SLOT, VALUE_SLOT,
};

/// What a critical statement was decided to do.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Decision {
    /// A virtual or indirect call dispatches to this implementation.
    Call(Proc),
    /// An `lv[v]` access uses this accessor.
    Index(PathSegment),
}

impl Show for Decision {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Decision::Call(p) => write!(f, "{}", cx.names.function(*p)),
            Decision::Index(a) => fmt_segment(a, f),
        }
    }
}

/// T's notation, which needs no names.
impl fmt::Debug for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Decision::Call(p) => write!(f, "{p:?}"),
            Decision::Index(a) => write!(f, "{a:?}"),
        }
    }
}

/// A fact on its way into a procedure, before its guards are closed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Fact {
    Edge(AccessPath, AccessPath),
    Points(AccessPath, PtVal),
}

impl Show for Fact {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fact::Edge(a, b) => write!(f, "{} ⊇ {}", a.show(cx), b.show(cx)),
            Fact::Points(a, v) => write!(f, "{} ∋ {}", a.show(cx), v.show(cx)),
        }
    }
}

impl fmt::Debug for Fact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fact::Edge(a, b) => write!(f, "{a:?} ⊇ {b:?}"),
            Fact::Points(a, v) => write!(f, "{a:?} ∋ {v:?}"),
        }
    }
}

/// The analysis: every procedure's guarded summary, and every
/// conditional decision at its holder, in one fixpoint.
///
/// Build one with [`HybridAnalysis::for_program`] and `run()` it, or just
/// call [`run_hybrid`].
pub struct HybridAnalysis {
    _rules: (),
}

impl HybridAnalysis {
    /// The analysis over `prog`, ready to `run()`, with the default path set
    /// ([`PathSet::default_for`]).
    pub fn for_program(prog: &Program) -> HybridAnalysis {
        let _ = prog;
        todo!()
    }

    /// The analysis over `prog`, ready to `run()`, building only paths whose
    /// suffixes are in `paths`. The suffixes of `prog`'s own paths
    /// ([`PathSet::syntactic`]) are always added, so the set only bounds what
    /// the analysis composes. Panics if `prog` is invalid
    /// ([`Program::validate`]).
    pub fn for_program_with_paths(prog: &Program, paths: PathSet) -> HybridAnalysis {
        let _ = (prog, paths);
        todo!()
    }

    /// Runs the rules to their fixpoint.
    pub fn run(&mut self) {
        todo!()
    }

    /// Every relation's name and size, one `name size: n` line each.
    pub fn relation_sizes_summary(&self) -> String {
        todo!()
    }

    /// The guarded summary of every procedure that has one, each constraint
    /// with its condition. Procedures with an empty summary are omitted.
    pub fn summaries(&self) -> BTreeMap<Proc, HybridSummary> {
        todo!()
    }

    /// `pt(ω)` in `p`, with the condition each value needs. A `PtVal::Path`
    /// is kept only when rooted at one of `p`'s parameters or its return —
    /// locals and placeholders are internal, and the values that flow
    /// through them are already in the set by transitivity.
    pub fn points_to_guarded(&self, p: &Proc, path: &AccessPath) -> BTreeSet<(PtVal, Cond)> {
        let _ = (p, path);
        todo!()
    }

    /// `pt(ω)` in `p`: every value it may hold, under some condition.
    pub fn points_to_path(&self, p: &Proc, path: &AccessPath) -> BTreeSet<PtVal> {
        let _ = (p, path);
        todo!()
    }

    /// [`HybridAnalysis::points_to_path`] for a bare local of `p`.
    pub fn points_to(&self, p: &Proc, v: impl IntoRoot) -> BTreeSet<PtVal> {
        let _ = (p, v.into_root());
        todo!()
    }

    /// The admissible path set this analysis was built with.
    pub fn paths(&self) -> &PathSet {
        todo!()
    }

    /// How many times a rule checked a path against the path set, admitted
    /// or not: the denominator of [`HybridAnalysis::paths_rejected`].
    pub fn paths_checked(&self) -> usize {
        todo!()
    }

    /// How many times a rule built a path the path set did not admit. A rule
    /// that re-fires may check the same candidate again, so this counts
    /// checks, not distinct paths.
    pub fn paths_rejected(&self) -> usize {
        todo!()
    }

    /// `(checked, rejected)` path-set checks made by `rule`, to say which
    /// rule builds the candidates the set admits or rejects.
    pub fn paths_checks_by(&self, rule: PathCheck) -> (usize, usize) {
        let _ = rule;
        todo!()
    }
}

/// Relations, read-only after `run()`.
impl HybridAnalysis {
    /// `edge(p, sup, sub, C)`: the constraint `sup ⊇ sub` of `p`'s abstract
    /// state, holding under any of the conditions in `C`.
    pub fn edge(&self) -> &[(Proc, AccessPath, AccessPath, Conds)] {
        todo!()
    }

    /// [`HybridAnalysis::edge`], to seed rows before `run()`.
    pub fn edge_mut(&mut self) -> &mut Vec<(Proc, AccessPath, AccessPath, Conds)> {
        todo!()
    }

    /// `points(p, ω, v, C)`: `v ∈ pt(ω)` under any of `C`.
    pub fn points(&self) -> &[(Proc, AccessPath, PtVal, Conds)] {
        todo!()
    }

    /// `pub_edge(p, sup, sub, C)`: `sup ⊇ sub` in `p`'s summary under `C`.
    pub fn pub_edge(&self) -> &[(Proc, AccessPath, AccessPath, Conds)] {
        todo!()
    }

    /// `pub_points(p, a, v, C)`: `a ∋ v` in `p`'s summary under `C`, for an
    /// allocation or constant `v`.
    pub fn pub_points(&self) -> &[(Proc, AccessPath, PtVal, Conds)] {
        todo!()
    }

    /// `pub_root(p, b)`: the published vocabulary of `p`: its symbolic
    /// parameters and return, and every global some fact of `p` mentions.
    pub fn pub_root(&self) -> &[(Proc, FlowVariable)] {
        todo!()
    }

    /// `arg_points(q, ⟨s⟩:arg_i.rest, v, C)`: a callee's value instantiated
    /// below an argument vertex, as in `points`.
    pub fn arg_points(&self) -> &[(Proc, AccessPath, PtVal, Conds)] {
        todo!()
    }

    /// `call_site(q, s, callee, C)`: the call `s` in `q` goes to `callee`
    /// under `C`.
    pub fn call_site(&self) -> &[(Proc, Stmt, Proc, Conds)] {
        todo!()
    }

    /// `critical(s)`: `s` is a critical statement, decided at its holder.
    pub fn critical(&self) -> &[(Stmt,)] {
        todo!()
    }

    /// `eff_direct(s, callee)`: callsites whose callee is statically known,
    /// and so may be summarized and inlined outright.
    pub fn eff_direct(&self) -> &[(Stmt, Proc)] {
        todo!()
    }

    /// `demand(q, s, w)`: the path `w`, rooted at one of `q`'s parameters,
    /// flows into the decisive operand of the critical statement `s`.
    pub fn demand(&self) -> &[(Proc, Stmt, AccessPath)] {
        todo!()
    }

    /// `demand_arg(q, s, w)`: a demanded path renamed into `q`, onto the
    /// argument vertex of a call to its holder.
    pub fn demand_arg(&self) -> &[(Proc, Stmt, AccessPath)] {
        todo!()
    }

    /// `witness(s, callee)`: some object that reaches the decisive operand
    /// of the call `s` dispatches to `callee`.
    pub fn witness(&self) -> &[(Stmt, Proc)] {
        todo!()
    }

    /// `witness_const(s, c)`: the constant `c` reaches the index of `s`.
    pub fn witness_const(&self) -> &[(Stmt, Const)] {
        todo!()
    }

    /// `witness_alloc(s)`: an allocation reaches the index of `s`, so `[π]`
    /// is a possible outcome.
    pub fn witness_alloc(&self) -> &[(Stmt,)] {
        todo!()
    }

    /// `resolve(m, s, callee, C)`: the critical call `s` in `m` goes to
    /// `callee` under `C`.
    pub fn resolve(&self) -> &[(Proc, Stmt, Proc, Conds)] {
        todo!()
    }

    /// `index_acc(m, s, acc, C)`: the access `s` in `m` uses `acc` under `C`.
    pub fn index_acc(&self) -> &[(Proc, Stmt, PathSegment, Conds)] {
        todo!()
    }

    /// `raw(q, f, c)`: `f` holds in `q` under `c`, where `c` has *open*
    /// guards still to be resolved.
    pub fn raw(&self) -> &[(Proc, Fact, Cond)] {
        todo!()
    }

    /// `open_guard(q, g)`: a staged fact in `q` must resolve the guard `g`
    /// next.
    pub fn open_guard(&self) -> &[(Proc, Guard)] {
        todo!()
    }
}

/// Run the analysis on `prog`.
///
/// No k-limit: conditional decisions, their instantiation in callers and
/// their discharge are all positive rules of the same stratum.
pub fn run_hybrid(prog: &Program) -> HybridAnalysis {
    let _ = prog;
    todo!()
}

/// [`run_hybrid`], building only paths whose suffixes are in `paths` (see
/// [`HybridAnalysis::for_program_with_paths`]).
pub fn run_hybrid_with_paths(prog: &Program, paths: PathSet) -> HybridAnalysis {
    let _ = (prog, paths);
    todo!()
}

/// Present `holder`'s summary one guarded constraint a line.
pub fn render_summary(holder: &Proc, summary: &HybridSummary) -> Vec<String> {
    let _ = (holder, summary);
    todo!()
}
