//! The saved tables the query reads, built from the analysis's relations.
//!
//! The query never sees a condition, so `summary` and `assign` keep only the rows that hold
//! always. `resolved_call` and `intent_pair` keep every decision, whatever its condition: a
//! dropped conditional resolution would cut the query's entry into a callee.

use std::collections::{HashMap, HashSet};

use ctadl_index::facts::{FunctionId, InsnId, IntentKind, IntentPairKind};
use ctadl_index::index_engine::{AssignLikeRow, FunctionSummary, distinct_rows, mime_matches};

use crate::analysis::HybridAnalysis;
use crate::ir::{ACTION_FIELD, COMPONENT_FIELD, TYPE_FIELD};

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
        .filter(|(_, a, b, _)| !a.base.is_site() && !b.base.is_site())
        .map(|(p, a, b, _)| (*p, a.base, a.accessors, b.base, b.accessors))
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
