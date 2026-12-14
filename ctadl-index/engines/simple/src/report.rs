//! The report: where each critical statement's decisions settle, in a
//! second fixpoint over a finished [`HybridAnalysis`].
//!
//! The analysis decides a critical statement at its holder, often under a
//! guard over the holder's parameters. Where such a decision *settles*,
//! the procedure up the call chain whose context discharges its last
//! guard, is the context-sensitive call graph of the critical statements.
//! No summary depends on it, so the analysis does not compute it. The
//! report derives it from the analysis's finished `call_site`, `points`,
//! `resolve` and `index_acc` (copied in by [`HybridAnalysis::report`]).
//!
//! The rules are not written yet: this is the report's interface, and every
//! body is a `todo!` stub.

use std::collections::BTreeSet;

use ctadl_ir::cir::PathSegment;

use crate::analysis::{Decision, HybridAnalysis};
use crate::cond::{Cond, Conds};
use crate::ir::{Proc, Stmt};

/// The report: where each critical statement's decisions settle, in a
/// second fixpoint over the analysis's finished relations. Nothing in the
/// analysis needs it; it is the context-sensitive call graph of the
/// critical statements. Build one with [`HybridAnalysis::report`].
pub struct Report {
    _rules: (),
}

impl HybridAnalysis {
    /// Run the report over this finished analysis. Each call runs it afresh.
    pub fn report(&self) -> Report {
        todo!()
    }
}

impl Report {
    /// `reach(p, s, d, C)`: with `p` as the root of the context, the critical
    /// statement `s` — in `p` or below it — is decided `d` under `C`.
    pub fn reach(&self) -> &[(Proc, Stmt, Decision, Conds)] {
        todo!()
    }

    /// The decisions `s` gets with `p` as the context root, each with the
    /// condition on `p`'s parameters it needs: those `p` makes itself (if `s`
    /// is in `p`), and those made below `p` that `p` settles or still holds
    /// guarded. A decision already settled further down is not repeated.
    pub fn decisions_of(&self, p: &Proc, s: &Stmt) -> BTreeSet<(Decision, Cond)> {
        let _ = (p, s);
        todo!()
    }

    /// The call edges Hybrid Inlining admits for the critical statements,
    /// each at the procedure that settles it: `(p, s, callee)` means that in
    /// any context through `p`, `s` may dispatch to `callee` — whatever `p`'s
    /// caller passes.
    pub fn dispatches(&self) -> BTreeSet<(Proc, Stmt, Proc)> {
        todo!()
    }

    /// The callees `s` reaches from `p`, unconditionally.
    pub fn callees_of(&self, p: &Proc, s: &Stmt) -> BTreeSet<Proc> {
        let _ = (p, s);
        todo!()
    }

    /// The accessors the `lv[v]` access `s` uses from `p`, unconditionally.
    pub fn accessors_of(&self, p: &Proc, s: &Stmt) -> BTreeSet<PathSegment> {
        let _ = (p, s);
        todo!()
    }
}
