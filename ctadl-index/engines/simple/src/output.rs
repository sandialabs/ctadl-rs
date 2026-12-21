//! The saved tables the query reads, built from the analysis's relations.
//!
//! `summary` and `assign` keep only the rows that hold always. `resolved_call` and `intent_pair`
//! keep every decision with its condition dropped, so other readers of them see every callee.
//! The conditions are in four tables of their own (design D1): `cond_edge`, the edges `assign`
//! drops, one row per alternative condition; `cond_call`, the call and send decisions that hold
//! only under a condition, one row per alternative; `settle`, how each call meets each guard of
//! its callee that a saved condition needs ([`crate::settle`]); and `cond_guard`, the guards of
//! every condition those three name. A condition id is dense and numbered per run, in the order
//! the rows are written; two runs may number one condition differently. A condition's guards are
//! numbered from 0 in `cond_guard`'s `guard` column. Every saved guard is over a parameter of its
//! function. Every condition id has `cond_guard` rows: `true` has no id, and is written only as a
//! null `settle.cond_id`.

use std::collections::{HashMap, HashSet};

use ctadl_index::facts::schema;
use ctadl_index::facts::{CondId, FunctionId, GuardKind, InsnId, IntentKind, IntentPairKind};
use ctadl_index::index_engine::{AssignLikeRow, FunctionSummary, distinct_rows, mime_matches};

use crate::access_path::AccessPath;
use crate::analysis::HybridAnalysis;
use crate::cond::{Cond, Guard};
use crate::ir::{ACTION_FIELD, COMPONENT_FIELD, Proc, Stmt, TYPE_FIELD};
use crate::settle::Settle;

/// `summary`: the published flows `pub_edge` that hold always, between a formal (or return) and
/// a formal or global root, among them every flow from a formal into a global, which `pub_edge`
/// publishes under `{true}`. `pub_edge` publishes no flow between two globals, which is the
/// frame's, and no site, so neither reaches the table.
pub fn summary(h: &HybridAnalysis) -> Vec<FunctionSummary> {
    h.pub_edge()
        .iter()
        .filter(|(.., cs)| cs.holds_always())
        .filter_map(|(p, a, b, _)| {
            let (n1, n2) = (a.base.as_root()?, b.base.as_root()?);
            Some((*p, n1, a.accessors, n2, b.accessors))
        })
        .collect()
}

/// `assign`: the edges that hold always, call-arg edges, summary instances and the global
/// frame's edges included, in the relation's order. An edge at a deep-read site, which the
/// store rule makes for a store through the site's result, stays inside the run: a site is
/// never saved.
pub fn assign(h: &HybridAnalysis) -> Vec<AssignLikeRow> {
    h.edge()
        .iter()
        .filter(|(.., cs)| cs.holds_always())
        .filter(|(_, a, b, _)| saved_edge(a, b))
        .map(|(p, a, b, _)| (*p, a.base, a.accessors, b.base, b.accessors))
        .collect()
}

/// Whether the edge `a ⊇ b` can be saved: neither end is a deep-read site.
fn saved_edge(a: &AccessPath, b: &AccessPath) -> bool {
    !a.base.is_site() && !b.base.is_site()
}

/// The edges `cond_edge` saves, `(p, sup, sub, C)` once per alternative condition `C`: those
/// `assign` drops, the edges that hold only under a condition, its site filter applied.
pub fn conditional_edges(
    h: &HybridAnalysis,
) -> impl Iterator<Item = (Proc, &AccessPath, &AccessPath, &Cond)> {
    h.edge()
        .iter()
        .filter(|(_, a, b, cs)| !cs.holds_always() && saved_edge(a, b))
        .flat_map(|(p, a, b, cs)| cs.iter().map(move |c| (*p, a, b, c)))
}

/// The decisions `cond_call` saves, `(m, s, callee, C)` once per alternative condition `C`: the
/// call and send decisions that hold only under a condition.
pub fn conditional_calls(h: &HybridAnalysis) -> impl Iterator<Item = (Proc, Stmt, Proc, &Cond)> {
    h.resolve()
        .iter()
        .filter(|(.., cs)| !cs.holds_always())
        .flat_map(|(m, s, callee, cs)| cs.iter().map(move |c| (*m, *s, *callee, c)))
}

/// The four conditional tables of a run, their condition ids numbered together.
#[derive(Default)]
pub struct Conditional {
    pub cond_edge: Vec<schema::cond_edge::Record>,
    pub cond_call: Vec<schema::cond_call::Record>,
    pub cond_guard: Vec<schema::cond_guard::Record>,
    pub settle: Vec<schema::settle::Record>,
}

/// The conditional tables of the finished analysis `h` and its settlement `s`
/// ([`HybridAnalysis::settle`]).
pub fn conditional(h: &HybridAnalysis, s: &Settle) -> Conditional {
    let mut ids = CondIds::default();
    let cond_edge = cond_edge(h, &mut ids);
    let cond_call = cond_call(h, &mut ids);
    let settle = settle(s, &mut ids);
    Conditional {
        cond_edge,
        cond_call,
        cond_guard: ids.cond_guard(),
        settle,
    }
}

/// Dense condition ids, numbered in the order the conditions are first named, and each
/// condition's `cond_guard` rows. A condition is a function's: its guards are over that
/// function's parameters. `true` has no id.
#[derive(Default)]
struct CondIds {
    ids: HashMap<(Proc, Cond), CondId>,
    rows: Vec<schema::cond_guard::Record>,
}

impl CondIds {
    /// The id of `c`, a condition of `f` that is not `true`.
    fn id(&mut self, f: Proc, c: &Cond) -> CondId {
        assert!(!c.is_always(), "`true` has no condition id");
        let key = (f, c.clone());
        if let Some(id) = self.ids.get(&key) {
            return *id;
        }
        let id = CondId(u32::try_from(self.ids.len()).expect("fewer than 2^32 conditions"));
        self.ids.insert(key, id);
        for (i, g) in c.guards().iter().enumerate() {
            let i = u32::try_from(i).expect("fewer than 2^32 guards");
            let (var, path) = (g.path().base, g.path().accessors);
            match g {
                Guard::Class { .. } => self.rows.extend(
                    g.classes()
                        .iter()
                        .map(|t| (f, id, i, GuardKind::Class, var, path, Some(*t), None)),
                ),
                Guard::IndexConst { .. } => self.rows.extend(
                    g.consts()
                        .iter()
                        .map(|v| (f, id, i, GuardKind::IndexConst, var, path, None, Some(*v))),
                ),
                Guard::IndexAlloc { .. } => {
                    self.rows
                        .push((f, id, i, GuardKind::IndexAlloc, var, path, None, None))
                }
            }
        }
        id
    }

    /// The id of `c`, a condition of `f`, or `None` when it is `true`.
    fn maybe_id(&mut self, f: Proc, c: &Cond) -> Option<CondId> {
        (!c.is_always()).then(|| self.id(f, c))
    }

    /// The id of the condition of `f` that is the one guard `g`, as `settle` names a guard.
    fn guard_id(&mut self, f: Proc, g: &Guard) -> CondId {
        self.id(f, &Cond::from_guards([g.clone()]))
    }

    /// `cond_guard`: every named condition's guards, one row per outcome, in id order.
    fn cond_guard(self) -> Vec<schema::cond_guard::Record> {
        self.rows
    }
}

/// `cond_edge`: [`conditional_edges`], in the relation's order.
fn cond_edge(h: &HybridAnalysis, ids: &mut CondIds) -> Vec<schema::cond_edge::Record> {
    conditional_edges(h)
        .map(|(p, a, b, c)| (p, a.base, a.accessors, b.base, b.accessors, ids.id(p, c)))
        .collect()
}

/// `cond_call`: [`conditional_calls`], in the relation's order.
fn cond_call(h: &HybridAnalysis, ids: &mut CondIds) -> Vec<schema::cond_call::Record> {
    conditional_calls(h)
        .map(|(m, s, callee, c)| (m, s, callee, ids.id(m, c)))
        .collect()
}

/// `settle`: each row of the settlement, `(caller, insn, callee's guard, by, condition)`, the
/// guards named as one-guard conditions of their functions, and a condition that is `true` as
/// null.
fn settle(s: &Settle, ids: &mut CondIds) -> Vec<schema::settle::Record> {
    s.settle
        .iter()
        .map(|(q, t, p, g, by, d)| {
            let g = ids.guard_id(*p, g);
            let by = by.as_ref().map(|b| ids.guard_id(*q, b));
            (*q, *t, g, by, ids.maybe_id(*q, d))
        })
        .collect()
}

/// `resolved_call`: every decision of a critical statement, `(caller, insn, callee)`, its
/// condition dropped. An intent send's decisions are among them. A statement decided under
/// several conditions, or at several holder rows, is one row.
pub fn resolved_call(h: &HybridAnalysis) -> Vec<(FunctionId, InsnId, FunctionId)> {
    let rows: Vec<_> = h
        .resolve()
        .iter()
        .map(|(m, s, callee, _)| (*m, *s, *callee))
        .collect();
    distinct_rows(rows.iter())
}

/// `intent_pair`: the decisions of the intent sends, `(caller, bridge insn, receiver, kind)`,
/// conditions dropped. A receiver the component's name names is explicit; one a filter matches
/// by action (and type, if the filter has one) is implicit. The kind is read from the strings
/// `intent_str` holds at the send, which are what `resolve` decided from.
pub fn intent_pair(h: &HybridAnalysis) -> Vec<(FunctionId, InsnId, FunctionId, IntentPairKind)> {
    let sends: HashMap<InsnId, IntentKind> =
        h.intent_send.iter().map(|(s, kind)| (*s, *kind)).collect();
    // The strings at each send, by field.
    let mut strs: HashMap<(FunctionId, InsnId), HashMap<&str, HashSet<&str>>> = HashMap::new();
    for (m, s, f, c, _) in &h.intent_str {
        strs.entry((*m, *s))
            .or_default()
            .entry(f.as_ref())
            .or_default()
            .insert(c.as_str());
    }
    // The component names and the filters that name each receiver, by intent kind.
    let mut components: HashMap<(IntentKind, FunctionId), Vec<&str>> = HashMap::new();
    for (c, kind, r) in &h.intent_component {
        components.entry((*kind, *r)).or_default().push(c.as_str());
    }
    let mut filters: HashMap<(IntentKind, FunctionId), Vec<(&str, &str)>> = HashMap::new();
    for (a, mime, kind, r) in &h.intent_filter {
        filters
            .entry((*kind, *r))
            .or_default()
            .push((a.as_str(), mime.as_str()));
    }
    let none = HashSet::new();
    let mut out = HashSet::new();
    for (m, s, r, _) in h.resolve() {
        let (Some(kind), Some(at)) = (sends.get(s), strs.get(&(*m, *s))) else {
            continue;
        };
        let field = |f: &str| at.get(f).unwrap_or(&none);
        let explicit = components
            .get(&(*kind, *r))
            .is_some_and(|cs| cs.iter().any(|c| field(COMPONENT_FIELD).contains(c)));
        let implicit = filters.get(&(*kind, *r)).is_some_and(|fs| {
            fs.iter().any(|(a, mime)| {
                field(ACTION_FIELD).contains(a)
                    && (mime.is_empty() || field(TYPE_FIELD).iter().any(|t| mime_matches(mime, t)))
            })
        });
        if explicit {
            out.insert((*m, *s, *r, IntentPairKind::Explicit));
        }
        if implicit {
            out.insert((*m, *s, *r, IntentPairKind::Implicit));
        }
    }
    out.into_iter().collect()
}
