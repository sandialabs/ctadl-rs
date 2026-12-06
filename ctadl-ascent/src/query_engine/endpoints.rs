//! Stage 2 of source/sink matching: map name-based matched elements → `QueryEndpoint`s.
//!
//! Stage 1 (the Portcullis engine, [`crate::models::PortcullisMatcher`]) matches CIR elements —
//! function names, signatures, arity, regexes — and emits name-based
//! [`EndpointMatch`](crate::models::EndpointMatch) rows. Stage 2, here, consumes those rows
//! together with the index facts and resolves them into concrete
//! [`QueryEndpoint`](super::QueryEndpoint)s for the query engine.
//!
//! This is not a 1:1 conversion. In addition to resolving function names →
//! [`FunctionId`](crate::facts::FunctionId), it performs an index-dependent expansion,
//! **call-site fan-out**: a function-anchored endpoint is fanned into one endpoint per
//! matching call site (via
//! [`QueryEndpoint::anchored_at_callsites`](super::QueryEndpoint::anchored_at_callsites) /
//! [`QueryEndpoint::anchored_at_callsites_filtered`](super::QueryEndpoint::anchored_at_callsites_filtered)),
//! needing `facts.call`. A wildcard sink stays one endpoint on its port; the search matches
//! the extensions of the port (see "Wildcard sinks" in `compact`).
//!
//! Consuming index facts here is therefore expected, not a smell.

use std::collections::{BTreeSet, HashMap};

use crate::codegen::RETURN_INDEX;
use crate::facts::{self, FlowVariable, FlowVertex, Label, PackedInsnSiteId};
use crate::index_engine::IndexFacts;
use crate::models::matches::SanitizerMatch;

/// The outcome of Stage 2: the resolved endpoints, the formals they register, and the
/// names that could not be resolved at all.
///
/// The last field exists because dropping an endpoint here is otherwise invisible: Stage 1
/// matched the name against the *model's* view of the program, but if the index does not
/// contain that function the endpoint silently disappears and the query quietly narrows.
/// Reporting the names lets `cli::query` emit the `CTADL0005` SARIF notification.
pub struct BuiltEndpoints {
    pub endpoints: Vec<(crate::query_engine::QueryEndpoint,)>,
    pub formals: Vec<(facts::FunctionId, facts::FlowVariable, facts::FormalType)>,
    /// The wildcard sinks among `endpoints`, for `QueryFacts::wildcard_sinks`.
    pub wildcard_sinks: Vec<(crate::query_engine::QueryEndpoint,)>,
    /// Names Stage 1 matched that the index does not contain, deduplicated.
    pub unresolved_functions: BTreeSet<String>,
}

/// Turn the name-based matched endpoints (Stage 1) into resolved, fanned-out
/// `QueryEndpoint`s (Stage 2). See the module docs.
///
/// Scans the whole `assign_like` relation before touching a single endpoint, so a caller with
/// no matched endpoints should not call it.
pub fn build_query_endpoints(
    endpoints: &[crate::models::EndpointMatch],
    facts: &IndexFacts,
    idmap: &facts::IdMap,
    assign_like: &[(
        facts::FunctionId,
        FlowVariable,
        facts::Path,
        FlowVariable,
        facts::Path,
    )],
    call: &[(PackedInsnSiteId, facts::FunctionId)],
) -> BuiltEndpoints {
    use crate::models::FormalIndexTypeTag;
    let func_num_params = facts.compute_arg_arity();

    // All local (SSA-versioned) vertices that actually occur per function, used to resolve a
    // `Variable(name)` base index to an existing versioned vertex (see the `Local` arm below).
    let mut local_vars: HashMap<facts::FunctionId, BTreeSet<FlowVariable>> = HashMap::new();
    for (func, v1, _, v2, _) in assign_like {
        if v1.is_local() {
            local_vars.entry(*func).or_default().insert(*v1);
        }
        if v2.is_local() {
            local_vars.entry(*func).or_default().insert(*v2);
        }
    }

    let mut out_eps = Vec::new();
    let mut out_formals = Vec::new();
    let mut wildcard_sinks = Vec::new();
    let mut unresolved_functions = BTreeSet::new();
    for &crate::models::EndpointMatch {
        function: func_name,
        selector_ty,
        index: idx_opt,
        path,
        label: label_str,
        direction,
        wildcard,
        saturating,
        in_function,
        callsite_scoped,
        local_index,
    } in endpoints
    {
        // Resolve function name → FunctionId; skip if not present. For a callsite endpoint
        // this is the *callee*.
        let infunc = match idmap.get_function_id(crate::facts::Function(func_name)) {
            Some(id) => id,
            None => {
                unresolved_functions.insert(func_name.to_string());
                continue;
            }
        };

        // For a callsite-scoped endpoint, resolve the caller filter (the containing
        // function). `None` in_function means "any caller"; an unresolvable name means no
        // callsite can match, so skip the endpoint entirely.
        let caller_filter = if callsite_scoped {
            match in_function {
                Some(name) => match idmap.get_function_id(crate::facts::Function(name)) {
                    Some(id) => Some(id),
                    None => {
                        unresolved_functions.insert(name.to_string());
                        continue;
                    }
                },
                None => None,
            }
        } else {
            None
        };

        // Map selector tag to variables.
        let vars = match selector_ty {
            FormalIndexTypeTag::Index => {
                let i16_val = idx_opt.expect("index missing");
                vec![FlowVariable::formal_index(i16_val.into())]
            }
            FormalIndexTypeTag::Return => {
                vec![FlowVariable::formal_index(RETURN_INDEX.into())]
            }
            // `func_name` is the global frame's, and the endpoint stays there.
            FormalIndexTypeTag::Global(g) => vec![FlowVariable::global(g)],
            FormalIndexTypeTag::AnyArgument => func_num_params
                .get(&infunc)
                .map(|n| {
                    (0..*n)
                        .map(|i| FlowVariable::formal_index(i.into()))
                        .collect()
                })
                .unwrap_or_default(),
            // `Variable(name)` — the base `LocalIdx` was resolved to `local_index` in Stage 1.
            // Graph local vertices are SSA-versioned (`%L{idx}_{version}`); a bare `%L{idx}` is
            // not a vertex. Seed exactly ONE vertex: the lowest existing SSA version (version 0,
            // the incoming value, when present; otherwise the first real def). The min is over
            // the parsed integer suffix, not lexical order (`_10 < _2` lexically). Seeding the
            // first version treats the local as a source/sink at its incoming definition; a
            // source's taint then propagates to later versions along SSA def-use edges.
            FormalIndexTypeTag::Local => {
                let li = local_index.expect("local_index missing for Local selector");
                // Trailing '_' disambiguates `%L12_*` from `%L123_*`.
                let prefix = format!("%L{li}_");
                let seed = local_vars
                    .get(&infunc)
                    .into_iter()
                    .flatten()
                    .filter_map(|v| {
                        let s = v.as_local()?;
                        let ver: u32 = s.as_str().strip_prefix(&prefix)?.parse().ok()?;
                        Some((ver, *v))
                    })
                    .min_by_key(|(ver, _)| *ver)
                    .map(|(_, v)| v);
                match seed {
                    Some(v) => vec![v],
                    None => {
                        // Stage 1 resolved this name against the *pre-optimization* program, but
                        // the graph is built after `eliminate_dead_temps` / `coalesce_copies` /
                        // `propagate_copies` have run. A local that was fused into another or
                        // dropped as dead has no `%L{li}_{version}` vertex left, as does one that
                        // never flows anywhere. Either way the endpoint silently disappears, so
                        // say so loudly rather than at debug level.
                        log::warn!(
                            "Variable selector: local %L{li} has no versioned vertex in \
                             '{func_name}', so this source/sink seeds nothing (the local may have \
                             been coalesced or eliminated before indexing, or it never \
                             participates in a flow)"
                        );
                        vec![]
                    }
                }
            }
        };

        let wildcard_sink = wildcard && direction == facts::TaintDirection::Backward;

        let labels: Vec<Label> = label_str.map(Label).into_iter().collect();

        for var in vars {
            // Register the model function's formal so taint can cross the call boundary
            // for flow-through, independent of how the endpoint is anchored below.
            if var.is_formal() {
                out_formals.push((infunc, var, facts::FormalType::Shared));
            }
            // Anchor at the call sites of `infunc` (the modeled function) so flows that
            // share a formal but differ by call site stay distinct.
            let base = crate::query_engine::QueryEndpoint {
                infunc,
                vertex: FlowVertex::new(var, path),
                labels: labels.clone(),
                direction,
                call_site: None,
                saturating,
            };
            let fanned = match var.as_formal() {
                Some(formal) if callsite_scoped => {
                    // Anchor only at the matching call sites (callee is `infunc`, caller is
                    // constrained by `caller_filter`); no function-anchored fallback.
                    base.anchored_at_callsites_filtered(formal, call, caller_filter)
                }
                Some(formal) => base.anchored_at_callsites(formal, call),
                None => vec![base],
            };
            for ep in fanned {
                if wildcard_sink {
                    wildcard_sinks.push((ep.clone(),));
                }
                out_eps.push((ep,));
            }
        }
    }
    BuiltEndpoints {
        endpoints: out_eps,
        formals: out_formals,
        wildcard_sinks,
        unresolved_functions,
    }
}

/// Completes a run's endpoint list: endpoints that are equal, which differ at most in their
/// kinds, become one carrying the union of their kinds. The result is in
/// [`content_cmp`](crate::query_engine::QueryEndpoint::content_cmp) order and no two of its
/// endpoints are equal.
pub fn merge_endpoints(endpoints: &mut Vec<(crate::query_engine::QueryEndpoint,)>) {
    endpoints.sort_unstable_by(|(a,), (b,)| a.content_cmp(b));
    endpoints.dedup_by(|(later,), (kept,)| {
        if later != kept {
            return false;
        }
        for l in later.labels.drain(..) {
            if let Err(i) = kept.labels.binary_search_by(|k| k.content_cmp(&l)) {
                kept.labels.insert(i, l);
            }
        }
        true
    });
}

/// Why a sanitizer match left out a call site, or why a sanitizer rule may cut nothing. The first
/// two are what [`build_sanitizer_sites`] records; [`sanitizer_rule_reason`] picks among all four.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SkipReason {
    /// The function has no call site in the index.
    NoCallSite,
    /// The site has a resolved target that carries no sanitizer on the port.
    TargetNotSanitized,
    /// A site's callee is a call whose model writes its rows past the call's arguments, between
    /// the caller's own variables, so none of those rows crosses onto the port. The call can
    /// still have another crossing onto it, such as a summary row, which the sanitizer cuts.
    WritesPastArguments,
    /// Every site's callee has no body and no `summary` row, so no step crosses the call.
    NoBodyOrSummary,
}

impl SkipReason {
    /// The reason as an identifier, for a notification's `message.id` and `reason`.
    pub fn id(self) -> &'static str {
        match self {
            SkipReason::NoCallSite => "noCallSite",
            SkipReason::TargetNotSanitized => "targetNotSanitized",
            SkipReason::WritesPastArguments => "writesPastArguments",
            SkipReason::NoBodyOrSummary => "noBodyOrSummary",
        }
    }
}

/// What the query knows of a callee at a sanitizer site.
#[derive(Clone, Copy, Debug)]
pub struct SiteCallee {
    /// A call whose model writes past its arguments.
    pub writes_past_arguments: bool,
    /// No body and no `summary` row.
    pub bodiless: bool,
}

/// Why one sanitizer rule may cut nothing, if it may. `callees` are the callees at the rule's
/// sites, and `skipped` what its matches left out.
///
/// A rule with no site gets [`SkipReason::NoCallSite`] when none of its matches has a call site,
/// and [`SkipReason::TargetNotSanitized`] otherwise. A rule with a site gets the first that holds
/// of [`SkipReason::WritesPastArguments`] (for any callee) and [`SkipReason::NoBodyOrSummary`]
/// (for every callee), or none. A rule that matched no indexed function has neither, and gets
/// none: `CTADL0005` names its function.
pub fn sanitizer_rule_reason(callees: &[SiteCallee], skipped: &[SkipReason]) -> Option<SkipReason> {
    if callees.is_empty() {
        return if skipped.contains(&SkipReason::TargetNotSanitized) {
            Some(SkipReason::TargetNotSanitized)
        } else {
            skipped.first().map(|_| SkipReason::NoCallSite)
        };
    }
    if callees.iter().any(|c| c.writes_past_arguments) {
        Some(SkipReason::WritesPastArguments)
    } else if callees.iter().all(|c| c.bodiless) {
        Some(SkipReason::NoBodyOrSummary)
    } else {
        None
    }
}

/// The outcome of resolving sanitizer matches against the index.
pub struct BuiltSanitizers {
    /// The sanitizer sites, one per `(site, formal, access path)`, in content order.
    pub sites: Vec<crate::query_engine::SanitizerSite>,
    /// What each match left out: a call site of a function-anchored match with a target that
    /// is not sanitized, with the site; or a match with no call site at all, with none.
    pub skipped: Vec<(SanitizerMatch, Option<PackedInsnSiteId>, SkipReason)>,
    /// Each match that applies at a site, with every resolved target of its sites, sorted and
    /// deduplicated.
    pub site_callees: Vec<(SanitizerMatch, Vec<facts::FunctionId>)>,
    /// The functions a function-anchored match resolved to, on any port, whether or not it has
    /// a site: a bodiless one absorbs nothing.
    pub sanitized_functions: BTreeSet<facts::FunctionId>,
    /// Names matched that the index does not contain, deduplicated.
    pub unresolved_functions: BTreeSet<String>,
}

/// Resolves sanitizer matches to the call sites where they apply, as
/// [`build_query_endpoints`] resolves endpoints: a function-anchored match applies at each call
/// site of the function whose every resolved target carries a function-anchored sanitizer on
/// the port, and a call-site-anchored one at each matching site. `arity` is
/// [`IndexFacts::compute_arg_arity`]'s, for `arg(_)`.
///
/// Two linear passes over `call` and one over `actual_param`, and only when some match resolves:
/// O(|call| + |actual_param|) time and O(sites) space.
pub fn build_sanitizer_sites(
    sanitizers: &[SanitizerMatch],
    idmap: &facts::IdMap,
    arity: &HashMap<facts::FunctionId, i16>,
    call: &[(PackedInsnSiteId, facts::FunctionId)],
    actual_param: &[(PackedInsnSiteId, facts::FormalIndex, FlowVertex)],
) -> BuiltSanitizers {
    use crate::models::FormalIndexTypeTag;
    use facts::{FormalIndex, FunctionId, InsnSiteId};

    /// A match with its names resolved. `caller_filter` is `None` for a function anchor, and
    /// `Some(None)` for a call-site anchor on any caller.
    struct Resolved<'a> {
        m: &'a SanitizerMatch,
        callee: FunctionId,
        caller_filter: Option<Option<FunctionId>>,
        formals: Vec<FormalIndex>,
    }

    let mut unresolved_functions = BTreeSet::new();
    let mut resolve = |name: facts::Str| {
        let id = idmap.get_function_id(facts::Function(name));
        if id.is_none() {
            unresolved_functions.insert(name.to_string());
        }
        id
    };
    let mut resolved = Vec::new();
    for m in sanitizers {
        let Some(callee) = resolve(m.function) else {
            continue;
        };
        let caller_filter = match (m.callsite_scoped, m.in_function) {
            (false, _) => None,
            (true, None) => Some(None),
            (true, Some(name)) => match resolve(name) {
                Some(id) => Some(Some(id)),
                None => continue,
            },
        };
        let formals = match m.selector_ty {
            FormalIndexTypeTag::Index => vec![FormalIndex::new(m.index.expect("index missing"))],
            FormalIndexTypeTag::Return => vec![FormalIndex::new(RETURN_INDEX)],
            FormalIndexTypeTag::AnyArgument => (0..arity.get(&callee).copied().unwrap_or(0))
                .map(FormalIndex::new)
                .collect(),
            // The model check rejects a sanitizer on a global or a local.
            FormalIndexTypeTag::Global(_) | FormalIndexTypeTag::Local => Vec::new(),
        };
        resolved.push(Resolved {
            m,
            callee,
            caller_filter,
            formals,
        });
    }
    if resolved.is_empty() {
        return BuiltSanitizers {
            sites: Vec::new(),
            skipped: Vec::new(),
            site_callees: Vec::new(),
            sanitized_functions: BTreeSet::new(),
            unresolved_functions,
        };
    }

    let sanitized_functions: BTreeSet<FunctionId> = resolved
        .iter()
        .filter(|r| r.caller_filter.is_none())
        .map(|r| r.callee)
        .collect();

    // The first pass collects the sites of each matched function, the second every target of
    // those sites.
    let mut sites_of: HashMap<FunctionId, Vec<PackedInsnSiteId>> =
        resolved.iter().map(|r| (r.callee, Vec::new())).collect();
    let mut targets: HashMap<PackedInsnSiteId, Vec<FunctionId>> = HashMap::new();
    for (site, callee) in call {
        if let Some(sites) = sites_of.get_mut(callee) {
            sites.push(*site);
            targets.entry(*site).or_default();
        }
    }
    for (site, callee) in call {
        if let Some(ts) = targets.get_mut(site) {
            ts.push(*callee);
        }
    }

    // The ports a function anchor sanitizes, for the test that every target of a site carries
    // one.
    let sanitized: std::collections::HashSet<(FunctionId, FormalIndex, facts::Path)> = resolved
        .iter()
        .filter(|r| r.caller_filter.is_none())
        .flat_map(|r| r.formals.iter().map(|f| (r.callee, *f, r.m.path)))
        .collect();

    let mut ports: Vec<(FunctionId, PackedInsnSiteId, FormalIndex, facts::Path)> = Vec::new();
    let mut skipped = Vec::new();
    let mut site_callees = Vec::new();
    for r in &resolved {
        let mut any_site = false;
        let mut callees = Vec::new();
        for site in &sites_of[&r.callee] {
            let Ok(insn_site) = InsnSiteId::try_from(site) else {
                continue;
            };
            let caller = insn_site.func_id;
            match r.caller_filter {
                Some(Some(want)) if caller != want => continue,
                Some(_) => {}
                None => {
                    let every_target = |formal: &FormalIndex| {
                        targets[site]
                            .iter()
                            .all(|t| sanitized.contains(&(*t, *formal, r.m.path)))
                    };
                    if !r.formals.iter().all(every_target) {
                        any_site = true;
                        skipped.push((*r.m, Some(*site), SkipReason::TargetNotSanitized));
                        continue;
                    }
                }
            }
            any_site = true;
            if !r.formals.is_empty() {
                callees.extend_from_slice(&targets[site]);
            }
            ports.extend(r.formals.iter().map(|f| (caller, *site, *f, r.m.path)));
        }
        if !any_site {
            skipped.push((*r.m, None, SkipReason::NoCallSite));
        }
        if !callees.is_empty() {
            callees.sort_unstable();
            callees.dedup();
            site_callees.push((*r.m, callees));
        }
    }
    ports.sort_unstable_by(|a, b| {
        (a.0, a.1, a.2)
            .cmp(&(b.0, b.1, b.2))
            .then_with(|| a.3.content_cmp(&b.3))
    });
    ports.dedup();

    // The wired actual of each `(site, formal)`. Each producer writes at most one row per pair.
    let mut actual: HashMap<(PackedInsnSiteId, FormalIndex), Option<FlowVariable>> = ports
        .iter()
        .map(|(_, site, formal, _)| ((*site, *formal), None))
        .collect();
    for (site, formal, vertex) in actual_param {
        if let Some(slot) = actual.get_mut(&(*site, *formal)) {
            debug_assert!(
                slot.is_none(),
                "two actual_param rows on {site:?} {formal:?}"
            );
            *slot = Some(vertex.0);
        }
    }

    let sites = ports
        .into_iter()
        .map(
            |(caller, site, formal, path)| crate::query_engine::SanitizerSite {
                caller,
                site,
                formal,
                path,
                actual: actual[&(site, formal)],
            },
        )
        .collect();
    BuiltSanitizers {
        sites,
        skipped,
        site_callees,
        sanitized_functions,
        unresolved_functions,
    }
}

#[cfg(test)]
mod tests {
    use super::merge_endpoints;
    use crate::facts::{
        FlowVariable, FlowVertex, FunctionId, InsnId, Label, PackedInsnSiteId, Path, TaintDirection,
    };
    use crate::query_engine::QueryEndpoint;

    fn endpoint(var: &str, kinds: &[&str]) -> QueryEndpoint {
        QueryEndpoint {
            infunc: FunctionId::new(0),
            vertex: FlowVertex::new(FlowVariable::local(var.into()), Path::empty()),
            labels: kinds.iter().map(|k| Label((*k).into())).collect(),
            direction: TaintDirection::Forward,
            call_site: None,
            saturating: false,
        }
    }

    fn kinds(ep: &QueryEndpoint) -> Vec<&str> {
        ep.labels.iter().map(|l| &*l.0).collect()
    }

    #[test]
    fn merge_unions_kinds_and_keeps_identity() {
        let site =
            |i| PackedInsnSiteId::try_from_parts(FunctionId::new(0), InsnId::new(i)).unwrap();
        let input = vec![
            endpoint("v", &["B"]),
            endpoint("v", &["A"]),
            endpoint("v", &["B"]),
            QueryEndpoint {
                saturating: true,
                ..endpoint("v", &["C"])
            },
            QueryEndpoint {
                call_site: Some(site(1)),
                ..endpoint("v", &["A"])
            },
            QueryEndpoint {
                call_site: Some(site(2)),
                ..endpoint("v", &["A"])
            },
            QueryEndpoint {
                direction: TaintDirection::Backward,
                ..endpoint("v", &["A"])
            },
            endpoint("w", &["A"]),
        ];
        let merge = |eps: Vec<QueryEndpoint>| {
            let mut eps: Vec<(QueryEndpoint,)> = eps.into_iter().map(|e| (e,)).collect();
            merge_endpoints(&mut eps);
            eps.into_iter().map(|(e,)| e).collect::<Vec<_>>()
        };
        let merged = merge(input.clone());

        // The two on `v` with kinds A and B, and the repeat of B, are one.
        let plain = merged
            .iter()
            .filter(|e| **e == endpoint("v", &[]))
            .collect::<Vec<_>>();
        assert_eq!(plain.len(), 1, "{merged:?}");
        assert_eq!(kinds(plain[0]), ["A", "B"]);
        // A saturating source, a sink, two call sites and another vertex stay apart.
        assert_eq!(merged.len(), 6, "{merged:?}");
        for (i, a) in merged.iter().enumerate() {
            assert!(merged[i + 1..].iter().all(|b| a != b), "{merged:?}");
        }
        assert!(
            merged
                .windows(2)
                .all(|w| w[0].content_cmp(&w[1]) == std::cmp::Ordering::Less)
        );

        // The result does not depend on the input's order.
        let mut reversed = input.clone();
        reversed.reverse();
        let mut rotated = input;
        rotated.rotate_left(3);
        for other in [reversed, rotated] {
            let other = merge(other);
            assert_eq!(other, merged);
            let k = |eps: &[QueryEndpoint]| {
                eps.iter()
                    .map(kinds)
                    .map(|k| k.join(","))
                    .collect::<Vec<_>>()
            };
            assert_eq!(k(&other), k(&merged));
        }
    }

    /// One `call` relation: `f` calls `esc` at sites 10 and 11 and at a virtual site 12 whose
    /// targets are `esc` and `other`, and `g` calls `esc` at site 20. `lonely` has no call. The
    /// actuals wired at the return are `r10`, `r12` and `r20` (site 11 drops it), and at the
    /// arguments of site 20 `c0` and `c1`. `esc` has two arguments.
    #[test]
    fn sanitizer_sites_resolve_like_endpoints() {
        use super::{SkipReason, build_sanitizer_sites};
        use crate::facts::{FormalIndex, Function, IdMap, RETURN_INDEX};
        use crate::models::FormalIndexTypeTag;
        use crate::models::matches::SanitizerMatch;
        use crate::query_engine::SanitizerSite;
        use std::collections::{BTreeSet, HashMap};

        let mut idmap = IdMap::new();
        let mut add = |name: &str| idmap.get_or_add_function(Function(name.into()));
        let (f, esc, other, g) = (add("f"), add("esc"), add("other"), add("g"));
        add("lonely");
        let at = |func: FunctionId, insn: u64| {
            PackedInsnSiteId::try_from_parts(func, InsnId::new(insn)).unwrap()
        };
        let call = vec![
            (at(f, 10), esc),
            (at(f, 11), esc),
            (at(f, 12), esc),
            (at(f, 12), other),
            (at(g, 20), esc),
        ];
        let ret = FormalIndex::new(RETURN_INDEX);
        let (a0, a1) = (FormalIndex::new(0), FormalIndex::new(1));
        let local = |name: &str| FlowVariable::local(name.into());
        let wired =
            |site, formal, var: &str| (site, formal, FlowVertex::new(local(var), Path::empty()));
        let actual_param = vec![
            wired(at(f, 10), ret, "r10"),
            wired(at(f, 12), ret, "r12"),
            wired(at(g, 20), ret, "r20"),
            wired(at(g, 20), a0, "c0"),
            wired(at(g, 20), a1, "c1"),
        ];
        let arity: HashMap<FunctionId, i16> = [(esc, 2), (other, 2)].into();

        let on_return = |function: &str| SanitizerMatch {
            function: function.into(),
            selector_ty: FormalIndexTypeTag::Return,
            index: None,
            path: Path::empty(),
            in_function: None,
            callsite_scoped: false,
        };
        let at_callsites = |m: SanitizerMatch, caller: Option<&str>| SanitizerMatch {
            in_function: caller.map(Into::into),
            callsite_scoped: true,
            ..m
        };
        let any_argument = SanitizerMatch {
            selector_ty: FormalIndexTypeTag::AnyArgument,
            ..on_return("esc")
        };
        let site = |caller, insn, formal, actual: Option<&str>| SanitizerSite {
            caller,
            site: at(caller, insn),
            formal,
            path: Path::empty(),
            actual: actual.map(local),
        };
        let (s10, s11, s12, s20) = (
            site(f, 10, ret, Some("r10")),
            site(f, 11, ret, None),
            site(f, 12, ret, Some("r12")),
            site(g, 20, ret, Some("r20")),
        );

        type Skipped = Vec<(&'static str, Option<PackedInsnSiteId>, SkipReason)>;
        let rows: Vec<(
            &str,
            Vec<SanitizerMatch>,
            Vec<SanitizerSite>,
            Skipped,
            &[&str],
        )> = vec![
            (
                "a function anchor leaves out a site with a target that is not sanitized",
                vec![on_return("esc")],
                vec![s10, s11, s20],
                vec![("esc", Some(at(f, 12)), SkipReason::TargetNotSanitized)],
                &[],
            ),
            (
                "with every target of site 12 sanitized, it is a site",
                vec![on_return("esc"), on_return("other")],
                vec![s10, s11, s12, s20],
                vec![],
                &[],
            ),
            (
                "a call-site anchor filtered to f takes f's sites with no target test",
                vec![at_callsites(on_return("esc"), Some("f"))],
                vec![s10, s11, s12],
                vec![],
                &[],
            ),
            (
                "arg(_) gives one site per argument up to the arity",
                vec![at_callsites(any_argument, Some("g"))],
                vec![site(g, 20, a0, Some("c0")), site(g, 20, a1, Some("c1"))],
                vec![],
                &[],
            ),
            (
                "two matches on one port give one site",
                vec![
                    at_callsites(on_return("esc"), Some("f")),
                    at_callsites(on_return("esc"), None),
                ],
                vec![s10, s11, s12, s20],
                vec![],
                &[],
            ),
            (
                "a name not in the index",
                vec![on_return("missing")],
                vec![],
                vec![],
                &["missing"],
            ),
            (
                "a function with no call",
                vec![on_return("lonely")],
                vec![],
                vec![("lonely", None, SkipReason::NoCallSite)],
                &[],
            ),
        ];
        for (what, matches, sites, skipped, unresolved) in rows {
            let built = build_sanitizer_sites(&matches, &idmap, &arity, &call, &actual_param);
            assert_eq!(built.sites, sites, "{what}");
            let got: Vec<_> = built
                .skipped
                .iter()
                .map(|(m, site, reason)| (m.function.as_str(), *site, *reason))
                .collect();
            assert_eq!(got, skipped, "{what}");
            let unresolved: BTreeSet<String> = unresolved.iter().map(|s| s.to_string()).collect();
            assert_eq!(built.unresolved_functions, unresolved, "{what}");
        }
    }

    /// The functions a sanitizer makes absorb nothing: each a function anchor resolved to, with
    /// a site or not, and none of a call-site anchor's.
    #[test]
    fn function_anchors_name_their_functions() {
        use super::build_sanitizer_sites;
        use crate::facts::{Function, IdMap};
        use crate::models::FormalIndexTypeTag;
        use crate::models::matches::SanitizerMatch;
        use std::collections::{BTreeSet, HashMap};

        let mut idmap = IdMap::new();
        let mut add = |name: &str| idmap.get_or_add_function(Function(name.into()));
        let (f, esc, other, lonely) = (add("f"), add("esc"), add("other"), add("lonely"));
        let at = |insn: u64| PackedInsnSiteId::try_from_parts(f, InsnId::new(insn)).unwrap();
        let call = vec![(at(10), esc), (at(12), esc), (at(12), other)];
        let on_arg = |function: &str, callsite_scoped| SanitizerMatch {
            function: function.into(),
            selector_ty: FormalIndexTypeTag::Index,
            index: Some(0),
            path: Path::empty(),
            in_function: None,
            callsite_scoped,
        };
        let rows: Vec<(&str, Vec<SanitizerMatch>, Vec<FunctionId>)> = vec![
            ("a function anchor", vec![on_arg("esc", false)], vec![esc]),
            (
                "two function anchors",
                vec![on_arg("esc", false), on_arg("other", false)],
                vec![esc, other],
            ),
            (
                "a function with no call",
                vec![on_arg("lonely", false)],
                vec![lonely],
            ),
            ("a call-site anchor", vec![on_arg("esc", true)], vec![]),
            (
                "a name not in the index",
                vec![on_arg("missing", false)],
                vec![],
            ),
        ];
        for (what, matches, want) in rows {
            let built = build_sanitizer_sites(&matches, &idmap, &HashMap::new(), &call, &[]);
            let want: BTreeSet<FunctionId> = want.into_iter().collect();
            assert_eq!(built.sanitized_functions, want, "{what}");
        }
    }
    /// A sanitizer rule is named by the first reason that holds: with no site, whether any of
    /// its matches had a call site; with sites, a call whose model writes past its arguments
    /// before a callee with no body, and none when a step can cross one of its calls.
    #[test]
    fn a_skipped_sanitizer_gets_the_first_reason_that_holds() {
        use super::{SiteCallee, SkipReason, sanitizer_rule_reason};
        let callee = |writes_past_arguments, bodiless| SiteCallee {
            writes_past_arguments,
            bodiless,
        };
        let (crossable, bodiless) = (callee(false, false), callee(false, true));
        let rewritten = |bodiless| callee(true, bodiless);
        use SkipReason::*;
        let rows: Vec<(&str, Vec<SiteCallee>, Vec<SkipReason>, Option<SkipReason>)> = vec![
            ("no match resolved", vec![], vec![], None),
            ("no call site", vec![], vec![NoCallSite], Some(NoCallSite)),
            (
                "a site with a target that is not sanitized",
                vec![],
                vec![NoCallSite, TargetNotSanitized],
                Some(TargetNotSanitized),
            ),
            (
                "a rewritten call with a body",
                vec![rewritten(false), crossable],
                vec![],
                Some(WritesPastArguments),
            ),
            (
                "a rewritten call with no body",
                vec![bodiless, rewritten(true)],
                vec![],
                Some(WritesPastArguments),
            ),
            (
                "every callee bodiless",
                vec![bodiless, bodiless],
                vec![TargetNotSanitized],
                Some(NoBodyOrSummary),
            ),
            (
                "one site a step can cross",
                vec![bodiless, crossable],
                vec![NoCallSite],
                None,
            ),
        ];
        for (what, callees, skipped, want) in rows {
            assert_eq!(sanitizer_rule_reason(&callees, &skipped), want, "{what}");
        }
    }
}
