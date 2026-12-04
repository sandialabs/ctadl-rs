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
}
