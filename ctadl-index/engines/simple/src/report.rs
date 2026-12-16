//! The report: where each critical statement's decisions settle, in a
//! second fixpoint over a finished [`HybridAnalysis`].
//!
//! The analysis decides a critical statement at its holder, often under a
//! guard over the holder's parameters. Where such a decision *settles*,
//! the procedure up the call chain whose context discharges its last
//! guard, is the context-sensitive call graph of the critical statements.
//! No summary depends on it, so the analysis does not compute it. The
//! report derives it from the analysis's finished `call_site`, `points`,
//! `resolve` and `index_acc` (copied in by [`HybridAnalysis::report`]),
//! resolving guards with the same rules the analysis uses
//! ([`crate::analysis::guard_rules`]).
//!
//! It is one positive stratum, apart from the inputs it copies.

use std::collections::BTreeSet;

use ascent::ascent;
use ctadl_index::facts::FlowVariable;
use ctadl_ir::cir::PathSegment;

use crate::access_path::{AccessPath, BaseExt, PtVal};
use crate::analysis::{Decision, HybridAnalysis};
use crate::cond::{Cond, Conds, Guard};
use crate::ir::{Alloc, Proc, Sig, Stmt, Type};

ascent! {
    /// The report: where each critical statement's decisions settle, in a
    /// second fixpoint over the analysis's finished relations. Nothing in the
    /// analysis needs it; it is the context-sensitive call graph of the
    /// critical statements. Build one with [`HybridAnalysis::report`].
    pub struct Report;

    // Inputs, copied from a finished `HybridAnalysis`.
    relation call_site(Proc, Stmt, Proc, Conds);
    relation alloc_type(Alloc, Type);
    relation lookup(Type, Sig, Proc);
    relation points(Proc, AccessPath, PtVal, Conds);
    relation resolve(Proc, Stmt, Proc, Conds);
    relation index_acc(Proc, Stmt, PathSegment, Conds);

    /// `reach(p, s, d, C)`: with `p` as the root of the context, the critical
    /// statement `s` — in `p` or below it — is decided `d` under `C`. A
    /// decision is copied into callers only while its condition is
    /// non-trivial, so it settles (holds unconditionally) in exactly the
    /// procedures that discharge its last guard, and stops there.
    #[ds(crate::lat)]
    relation reach(Proc, Stmt, Decision, Conds);
    reach(m.clone(), s.clone(), Decision::Call(callee.clone()), rs.clone()) <--
        resolve(m, s, callee, rs);
    reach(m.clone(), s.clone(), Decision::Index(acc.clone()), cs.clone()) <--
        index_acc(m, s, acc, cs);

    /// `pending(q, s, d, c)`: a decision carried into `q` whose condition may
    /// still have guards open in `q`.
    relation pending(Proc, Stmt, Decision, Cond);
    // Up through every call to `p`, known or decided, under the call's
    // condition: the guards land on the call's argument vertices, as a
    // summary's do.
    pending(q.clone(), s2.clone(), d.clone(), r.and(&c2)) <--
        call_site(q, t, p, rs), reach(p, s2, d, cs),
        for c in cs.iter(), if !c.is_always(),
        if let Some(c2) = c.map_roots(|x| Some(FlowVariable::call_root(*t, x))),
        for r in rs.iter();

    open_guard(q.clone(), g) <-- pending(q, _, _, c), if let Some(g) = c.first_open(*q, *q);
    pending(q.clone(), s.clone(), d.clone(), c.discharge(&g, by, dd)) <--
        pending(q, s, d, c), if let Some(g) = c.first_open(*q, *q),
        guard_alt(q, g, by, ds), for dd in ds.iter();
    reach(q.clone(), s.clone(), d.clone(), Conds::single(c.clone())) <--
        pending(q, s, d, c), if c.is_closed_in(*q, *q);

    include_source!(crate::analysis::guard_rules);
}

impl HybridAnalysis {
    /// Run the report over this finished analysis. Each call runs it afresh.
    #[allow(clippy::field_reassign_with_default)]
    pub fn report(&self) -> Report {
        let mut r = Report::default();
        r.call_site = self.call_site.to_vec();
        r.alloc_type = self.alloc_type.clone();
        r.lookup = self.lookup.clone();
        r.points = self.points.to_vec();
        r.resolve = self.resolve.to_vec();
        r.index_acc = self.index_acc.to_vec();
        r.run();
        crate::lat::collect_rows!(r; reach __reach_ind_common, guard_alt __guard_alt_ind_common);
        r
    }
}

impl Report {
    /// `reach(p, s, d, C)`: with `p` as the root of the context, the critical
    /// statement `s` — in `p` or below it — is decided `d` under `C`.
    pub fn reach(&self) -> &[(Proc, Stmt, Decision, Conds)] {
        &self.reach
    }

    /// The decisions `s` gets with `p` as the context root, each with the
    /// condition on `p`'s parameters it needs: those `p` makes itself (if `s`
    /// is in `p`), and those made below `p` that `p` settles or still holds
    /// guarded. A decision already settled further down is not repeated.
    pub fn decisions_of(&self, p: &Proc, s: &Stmt) -> BTreeSet<(Decision, Cond)> {
        self.reach
            .iter()
            .filter(|(q, t, _, _)| q == p && t == s)
            .flat_map(|(_, _, d, cs)| cs.iter().map(move |c| (d.clone(), c.clone())))
            .collect()
    }

    /// The call edges Hybrid Inlining admits for the critical statements,
    /// each at the procedure that settles it: `(p, s, callee)` means that in
    /// any context through `p`, `s` may dispatch to `callee` — whatever `p`'s
    /// caller passes.
    pub fn dispatches(&self) -> BTreeSet<(Proc, Stmt, Proc)> {
        self.reach
            .iter()
            .filter(|(.., cs)| cs.holds_always())
            .filter_map(|(p, s, d, _)| match d {
                Decision::Call(callee) => Some((*p, *s, *callee)),
                Decision::Index(_) => None,
            })
            .collect()
    }

    /// The callees `s` reaches from `p`, unconditionally.
    pub fn callees_of(&self, p: &Proc, s: &Stmt) -> BTreeSet<Proc> {
        self.decisions_of(p, s)
            .into_iter()
            .filter(|(_, c)| c.is_always())
            .filter_map(|(d, _)| match d {
                Decision::Call(callee) => Some(callee),
                Decision::Index(_) => None,
            })
            .collect()
    }

    /// The accessors the `lv[v]` access `s` uses from `p`, unconditionally.
    pub fn accessors_of(&self, p: &Proc, s: &Stmt) -> BTreeSet<PathSegment> {
        self.decisions_of(p, s)
            .into_iter()
            .filter(|(_, c)| c.is_always())
            .filter_map(|(d, _)| match d {
                Decision::Index(acc) => Some(acc),
                Decision::Call(_) => None,
            })
            .collect()
    }
}
