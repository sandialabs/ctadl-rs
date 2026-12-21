//! The settlement: how each call meets the guards its callee's saved conditions need, in a
//! second fixpoint over a finished [`HybridAnalysis`].
//!
//! A saved conditional edge or call decision holds under guards over its function's
//! parameters, which only a caller can meet. The query composes, call by call, how they are met
//! (design D6), so the index saves it per call and per guard: the `settle` table. A guard is
//! *tracked* in a function when a saved condition there needs it, or when meeting a tracked
//! guard of a callee leaves it to be met in turn. At every call into a function, each of its
//! tracked guards is renamed onto the call's argument vertices, as a summary's are, and resolved
//! against the caller's points-to set by the analysis's own rules
//! ([`crate::analysis::guard_rules`]): discharged under a condition of the caller, or renamed
//! onto one of the caller's parameters. Either way the caller's guards it leaves, and those of
//! the call's own condition, become tracked in the caller, until nothing new is.
//!
//! Keyed by guard, not by decision as [`crate::report`] is, so a guard met at a call is met once
//! for every row that needs it. It is one positive stratum, apart from the inputs it copies, and
//! its inputs are final before it starts, so every `guard_alt` row a rule reads already holds
//! its final value.

use std::collections::BTreeSet;

use ascent::ascent;
use ctadl_index::facts::FlowVariable;

use crate::access_path::{AccessPath, Base, BaseExt, PtVal};
use crate::analysis::HybridAnalysis;
use crate::cond::{Cond, Conds, Guard};
use crate::ir::{Alloc, Proc, Sig, Stmt, Type};
use crate::output;

/// `g`, a guard over one of a callee's parameters, renamed onto the call `t`'s argument vertex,
/// as [`Cond::map_roots`] renames a summary's guards. `None` for a guard over no root.
fn at_call(g: &Guard, t: Stmt) -> Option<Guard> {
    let path = g.path();
    let root = path.base.as_root()?;
    Some(g.with_path(path.rebase(FlowVariable::call_root(t, root))))
}

ascent! {
    /// The settlement's relations; see the module docs. Build one with
    /// [`HybridAnalysis::settle`].
    pub struct Settle;

    // Inputs, copied from a finished `HybridAnalysis`: `points` only at call-argument vertices,
    // the only keys a renamed guard has.
    relation call_site(Proc, Stmt, Proc, Conds);
    relation alloc_type(Alloc, Type);
    relation lookup(Type, Sig, Proc);
    relation points(Proc, AccessPath, PtVal, Conds);

    /// `tracked(f, g)`: the guard `g`, over one of `f`'s parameters, is to be met by `f`'s
    /// callers. Seeded with the guards of the saved conditions.
    relation tracked(Proc, Guard);

    /// `renamed(q, t, p, g, g2)`: at the call `t` in `q` to `p`, `p`'s tracked guard `g` is the
    /// open guard `g2` of `q`.
    relation renamed(Proc, Stmt, Proc, Guard, Guard);
    renamed(q.clone(), t.clone(), p.clone(), g.clone(), g2) <--
        tracked(p, g), call_site(q, t, p, _), if let Some(g2) = at_call(g, *t);
    open_guard(q.clone(), g2.clone()) <-- renamed(q, _, _, _, g2);

    /// `settle(q, t, p, g, by, d)`: at the call `t` in `q`, `p`'s guard `g` holds when `q`'s
    /// condition `d` does and, if `by` is set, `q`'s guard `by` does. One row per alternative.
    relation settle(Proc, Stmt, Proc, Guard, Option<Guard>, Cond);
    settle(q.clone(), t.clone(), p.clone(), g.clone(), by.clone(), d.clone()) <--
        renamed(q, t, p, g, g2), guard_alt(q, g2, by, ds), for d in ds.iter();

    // What meeting a guard leaves to `q`'s callers: the renamed guard, the discharge's
    // condition, and the condition of the call itself.
    tracked(q.clone(), b.clone()) <-- settle(q, _, _, _, ?Some(b), _);
    tracked(q.clone(), h.clone()) <-- settle(q, _, _, _, _, d), for h in d.guards();
    tracked(q.clone(), h.clone()) <--
        renamed(q, t, p, _, _), call_site(q, t, p, rs), for r in rs.iter(), for h in r.guards();

    include_source!(crate::analysis::guard_rules);
}

impl HybridAnalysis {
    /// Run the settlement over this finished analysis, seeded with the guards of the conditions
    /// [`output::conditional`] saves. Each call runs it afresh, to completion.
    pub fn settle(&self) -> Settle {
        let mut s = Settle::default();
        s.call_site = self.call_site.to_vec();
        s.alloc_type = self.alloc_type.clone();
        s.lookup = self.lookup.clone();
        s.points = self
            .points
            .iter()
            .filter(|(_, k, ..)| matches!(k.base.base(), Base::Arg(..)))
            .cloned()
            .collect();
        let conds = output::conditional_edges(self)
            .map(|(f, .., c)| (f, c))
            .chain(output::conditional_calls(self).map(|(f, .., c)| (f, c)));
        let mut seeds = BTreeSet::new();
        for (f, c) in conds {
            for g in c.guards() {
                debug_assert!(
                    g.is_closed_in(f, f),
                    "a saved guard is closed in its function"
                );
                seeds.insert((f, g.clone()));
            }
        }
        s.tracked = seeds.into_iter().collect();
        s.run();
        s
    }
}
