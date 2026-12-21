/*! Demand-driven taint search over the program tables.

This is the query engine's search regime: instead of materializing the taint
closure with a datalog fixpoint (whose intermediate relations — all-pairs
aliases, the 7-wide `taint_edge` — blow up on firmware-sized copy groups), it
runs annotated graph searches directly over the program tables. Nothing is
materialized beyond the states a search actually reaches.

The regime:

1. Aliasing is directed, not unified. Whole-variable copies (`dst = src`, both
   paths empty) are indexed both ways: by source, so a tainted *value* flows
   forward along the copy and nowhere else; and by destination, so a taint on
   a *field* of the object `dst` points to hops back to `src` -- the two hold
   the same object, and object identity is symmetric where value flow is not.
   An [`ObjectScope`] on every node keeps that hop from leaking
   transitively, and lets a call's write to an argument's whole value hop
   too (see its docs). Field loads are indexed by destination for
   demand-driven field-alias back-flow. No alias closure is materialized.
2. The run's query says which searches run ([`answer_query`], see
   [`super::answer`]): one from every selected source, or one per source.
3. Each search is
   [`sweep_annotated_paths_from_set`](ctadl_ir::graph::sweep::sweep_annotated_paths_from_set),
   a multi-start realizable-path search in sweep order, the blocks being
   functions, over the implicit graph whose edges are expanded on demand from
   `assign_like`, `formal_param`, and `call` ([`CompactGraph`]). Expansion
   reaches the aliases of a node (the copy sources holding the same object,
   when its scope allows the hop; the bases of the loads that defined it) as
   well as its direct assignment successors.
   The search threads a [`TaintState`] annotation along the edges so
   call/return matching is respected: a `Call` edge enters `Restricted`, and a
   `Return` edge is only traversable while `Free`.
   A global vertex belongs to every function at once: it is the node
   `(GLOBAL_FRAME, $g, p)`, entered from any function's store to it and left
   into any function's load of it, by a `Global` edge, which resets the
   annotation to `Free`.
4. The selected sinks are the search targets, every one of them in every
   search. A path is the parent chain of the first state a search discovers
   on a target vertex that is a target there: a valid path from its start
   set, not necessarily a shortest one; a state on a source's own vertex
   may not be one (see [`super::answer`]). The returned [`QueryResult`]
   carries the paths, which the SARIF formatter writes one result each.

[`reach_projection`] is the other entry point: one search per source, run
to its end, reporting what each reaches rather than paths. Only tests use
it.
*/

use std::collections::BTreeSet;
use std::hash::BuildHasherDefault;
use std::time::Instant;

use rustc_hash::FxHasher;

use ctadl_ir::graph::{LazyAnnotation, Visit};

/// `hashbrown` maps/sets keyed by the deterministic, fast `FxHasher` rather than
/// the DoS-resistant SipHash the std collections default to — the taint tables
/// hold trusted, program-derived keys, so the faster hash is a free win.
pub(super) type HashMap<K, V> = hashbrown::HashMap<K, V, BuildHasherDefault<FxHasher>>;
pub(super) type HashSet<T> = hashbrown::HashSet<T, BuildHasherDefault<FxHasher>>;

use crate::facts::{
    FlowEdge, FlowVariable, FlowVertex, FunctionId, IdMap, Path, TaintDirection, TaintLevel,
    TaintState,
};

use super::compact::{
    CompactGraph, CompactNode, CondGraph, SharedVertices, TaintAnnotation, TaintGraph,
    cond_state_key, taint_state_key,
};
use super::{QueryEndpoint, QueryFacts, QueryPath, QueryResult, answer};
use crate::graphviz::index_vertex_cmp;
use crate::models::portcullis::QuerySpec;

/// Which objects a taint on `v` is about, and so whether it may go backward along a copy or a
/// load.
///
/// A whole-variable copy `dst = src` says two things with different symmetry.
/// The value flows one way: if `src` is tainted then `dst` is, and a taint that
/// later lands on `dst` says nothing about `src`. But the two variables now
/// point to the *same object*, and that is an equivalence: a taint on the field
/// `dst.f` -- on the object -- is a taint on `src.f`, and on every other copy of
/// `src`. So value taint (the empty path or `#value`) only ever moves forward
/// along a copy, while field taint (any other path) may also hop *backward*
/// along it. A load `x = a.q` is such a copy too: `x` holds the object `a.q`
/// holds, so a field taint on `x.p` flows back to `a.(q·p)`, and a value taint
/// on `x` does not.
///
/// One value taint goes back too: a call's write to an argument's whole value. A
/// `Shared` formal shares every path with the caller, its root included, so a
/// callee that writes the formal's whole value writes the object the caller's
/// argument holds, and so every copy of it, one made before the call included,
/// and the field it was loaded from. That taint is [`Whole`](Self::Whole).
/// Nothing else at a value path goes back: not a source seed, a store to
/// `v.#value`, a taint that arrived by a copy, or a taint on a call's return.
///
/// Doing that hop naively amounts to unification: hop back
/// from `dst` to `src`, forward to a sibling `t = src`, back from `t` to its
/// other source in `t = phi(src, u)`, forward to every copy of `u` -- and `u`'s
/// object never aliased `dst`'s at all. The scope below is what stops it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ObjectScope {
    /// Arrived by a source seed, a load or store, or a call or return: about
    /// whatever object `v` holds. A field taint goes back as `All`; a value taint
    /// does not.
    All,
    /// Arrived by a copy `v = src`: about the object from `src` alone, since
    /// `v`'s other copy sources may hold others. Does not go back.
    Fixed,
    /// A call's write to an argument's whole value: arrived at a value path of
    /// an argument, not the return, by a `Return` from a `Shared` formal or by a
    /// summary or model step. Goes back as `Whole` at a value path, as `All`
    /// elsewhere.
    Whole,
}

/// A node of the taint graph by its key: an access path (variable and path) within a function,
/// with the [`TaintLevel`] and [`ObjectScope`] of a
/// [`CompactNode`](super::compact::CompactNode).
pub(crate) type TaintNode = (FunctionId, FlowVariable, Path, TaintLevel, ObjectScope);

/// The level-agnostic vertex identity `(function, variable, path)`, used
/// for sink matching and emission — where the taint magnitude is invisible (the
/// lattice "collapses" to a plain reached state).
pub(crate) type TaintVertex = (FunctionId, FlowVariable, Path);

/// The call/return state after taking `edge` in `state`: an `Intra` step keeps it, a `Call` step
/// enters `Restricted`, a `Global` step resets it to `Free`, and a `Return` step is taken only
/// while `Free` (`None` otherwise).
pub(super) fn state_after(state: TaintState, edge: &FlowEdge) -> Option<TaintState> {
    match edge {
        FlowEdge::Intra => Some(state),
        FlowEdge::Call(_) => Some(TaintState::Restricted),
        FlowEdge::Return(_) => match state {
            TaintState::Free => Some(TaintState::Free),
            TaintState::Restricted => None,
        },
        FlowEdge::Global => Some(TaintState::Free),
    }
}

/// A `taint` row: a vertex reached in a call/return state, tagged with the endpoint it is about.
pub(crate) type TaintRow = (FunctionId, TaintState, FlowVariable, Path, QueryEndpoint);

/// A seed row for every endpoint, both directions.
fn seed_rows(facts: &QueryFacts) -> Vec<TaintRow> {
    facts
        .endpoints
        .iter()
        .map(|(ep,)| {
            (
                ep.infunc,
                TaintState::Free,
                ep.vertex.0,
                ep.vertex.1,
                ep.clone(),
            )
        })
        .collect()
}

/// Answers the run's query ([`QueryFacts::query`]) as a [`QueryResult`] (see [`super::answer`]).
pub fn answer_query(facts: QueryFacts, id_map: Option<&IdMap>) -> QueryResult {
    answer_query_keeping_facts(facts, id_map).0
}

/// [`answer_query`], handing back the facts too, as the result's paths read them: with each
/// wildcard sink a path reached added as a sink on the access path it reached. For replaying
/// the paths ([`super::path_oracle::path_failure`]).
pub fn answer_query_keeping_facts(
    facts: QueryFacts,
    id_map: Option<&IdMap>,
) -> (QueryResult, QueryFacts) {
    answer::debug_assert_merged(&facts.endpoints);
    let build_start = Instant::now();
    let graph = CompactGraph::new(&facts);
    let graph_build = build_start.elapsed();
    let resolved = answer::resolve(&facts.endpoints, &facts.wildcard_sinks, &facts.query);
    let mut stats = answer::AnswerStats::default();
    let search_start = Instant::now();
    let paths = answer::answer_counted(&graph, &resolved, &mut stats);
    let search = search_start.elapsed();
    // Dropped here, not at the end of the function, so its cost is timed and its memory is
    // given back before the rows are built.
    let drop_start = Instant::now();
    drop(graph);
    let graph_drop = drop_start.elapsed();
    // Only with a sanitizer site, so a run without one logs the line of a run with no sanitizer.
    let sanitizer_sites = match facts.sanitizers.len() {
        0 => String::new(),
        n => format!(" sanitizer_sites={n}"),
    };
    log::debug!(
        "QUERY_STATS query={:?} sources={} sinks={} shared_vertices={} searches={} paths={} searches_without_sink={} states_without_sink={} states={} sweeps={}{sanitizer_sites}",
        facts.query.text,
        resolved.sources.len(),
        resolved.sinks.len(),
        stats.shared_vertices,
        stats.searches,
        paths.len(),
        stats.searches_without_sink,
        stats.states_without_sink,
        stats.states,
        stats.sweeps,
    );
    log::debug!(
        "QUERY_TIME graph_build_ms={} search_ms={} graph_drop_ms={}",
        graph_build.as_millis(),
        search.as_millis(),
        graph_drop.as_millis(),
    );

    // A path that ends at an extension of a wildcard sink's port ends at that sink moved to the
    // access path it reached: an endpoint of the result like the others, with its seed row.
    let mut facts = facts;
    facts
        .endpoints
        .extend(wildcard_hits(&facts.wildcard_sinks, &paths));
    super::merge_endpoints(&mut facts.endpoints);

    // A path's rows are tagged with the first source on its start node and the first sink on its
    // sink vertex, in content order. A flow path to an absorption keeps no steps, so has no rows.
    let source_tag: HashMap<TaintNode, &QueryEndpoint> = resolved
        .sources
        .iter()
        .filter_map(|s| s.endpoints.first().map(|ep| (s.node, ep)))
        .collect();
    let mut sink_tag: HashMap<TaintVertex, &QueryEndpoint> = HashMap::default();
    for (ep,) in &facts.endpoints {
        if ep.direction == TaintDirection::Backward {
            sink_tag
                .entry((ep.infunc, ep.vertex.0, ep.vertex.1))
                .and_modify(|t| {
                    if ep.content_cmp(t) == std::cmp::Ordering::Less {
                        *t = ep;
                    }
                })
                .or_insert(ep);
        }
    }

    let mut taint = seed_rows(&facts);
    let mut path_rows: Vec<TaintRow> = Vec::new();
    let mut tagged: HashSet<(TaintVertex, TaintState, TaintDirection)> = HashSet::default();
    let mut taint_edge: BTreeSet<(
        FlowEdge,
        FunctionId,
        FlowVariable,
        Path,
        FunctionId,
        FlowVariable,
        Path,
    )> = BTreeSet::new();
    for path in paths.iter().filter(|p| p.absorbed.is_none()) {
        let tags = [source_tag[&path.start], sink_tag[&path.sink]];
        // The call/return state of each vertex of the path, as the search carried it.
        let mut state = TaintState::Free;
        let mut prev: Option<TaintVertex> = None;
        let edges = std::iter::once(None).chain(path.steps.iter().map(|(e, _)| Some(*e)));
        for (edge, v) in edges.zip(path.vertices()) {
            if let (Some(edge), Some(from)) = (edge, prev) {
                state = state_after(state, &edge).expect("the search found the path");
                taint_edge.insert((edge, from.0, from.1, from.2, v.0, v.1, v.2));
            }
            for tag in tags {
                if tagged.insert((v, state, tag.direction)) {
                    path_rows.push((v.0, state, v.1, v.2, tag.clone()));
                }
            }
            prev = Some(v);
        }
    }
    path_rows.sort_unstable_by(taint_row_cmp);
    taint.extend(path_rows);

    if std::env::var("CTADL_QUERY_SIZES").is_ok() {
        log::info!(
            "QUERY_SIZES taint={} taint_edge={} states={} searches={} assign_like={} paths={} sources={}",
            taint.len(),
            taint_edge.len(),
            stats.states,
            stats.searches,
            facts.assign.len(),
            facts.paths.len(),
            facts.endpoints.len(),
        );
    }

    log::trace!(
        "query result: {}",
        super::DisplayTaint {
            taint: &taint,
            id_map,
        }
    );

    // The set iterates in handle order; the result is in content order (see `QueryResult`).
    let mut taint_edge: Vec<_> = taint_edge.into_iter().collect();
    taint_edge.sort_unstable_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| index_vertex_cmp(&(a.1, a.2, a.3), &(b.1, b.2, b.3)))
            .then_with(|| index_vertex_cmp(&(a.4, a.5, a.6), &(b.4, b.5, b.6)))
    });
    // The tags borrow `facts`, which goes back to the caller.
    drop((source_tag, sink_tag));
    (
        QueryResult {
            taint,
            taint_edge,
            paths,
        },
        facts,
    )
}

/// The wildcard sinks moved to the extensions of their ports that `paths` end at: for each
/// path to a sink whose sink vertex strictly extends a wildcard sink's port, that sink on the
/// vertex. An absorbing flow path ends at no sink.
fn wildcard_hits(
    wildcard_sinks: &[(QueryEndpoint,)],
    paths: &[QueryPath],
) -> Vec<(QueryEndpoint,)> {
    let mut by_var: HashMap<(FunctionId, FlowVariable), Vec<&QueryEndpoint>> = HashMap::default();
    for (ep,) in wildcard_sinks {
        by_var.entry((ep.infunc, ep.vertex.0)).or_default().push(ep);
    }
    let mut hits = Vec::new();
    let ends: HashSet<TaintVertex> = paths
        .iter()
        .filter(|p| p.absorbed.is_none())
        .map(|p| p.sink)
        .collect();
    for (f, v, p) in ends {
        for ep in by_var.get(&(f, v)).into_iter().flatten() {
            if p != ep.vertex.1 && p.is_extension_of(&ep.vertex.1) {
                hits.push((QueryEndpoint {
                    vertex: FlowVertex::new(v, p),
                    ..(*ep).clone()
                },));
            }
        }
    }
    hits
}

/// Everything the matched sources reach, per source: one search per source start node, from
/// that node alone, with every sink as a target, run to its end. No path is reported. The rows are
/// a row per call-argument or sink vertex the search arrives at, for each source endpoint on the
/// start node; the start state is no arrival. A state on a sink vertex is a target unless it is
/// home, as in [`answer_query`]: a source on a sink's vertex is listed as reaching that sink only
/// by a route back to it across a call or a global step.
///
/// No run of `ctadl query` computes this; it is the observable the reference evaluator is
/// compared with.
pub fn reach_projection(facts: &QueryFacts) -> Vec<TaintRow> {
    answer::debug_assert_merged(&facts.endpoints);
    let graph = CompactGraph::new(facts);

    // With no constraint on either side, every source and every sink: the sources are the
    // distinct start nodes in content order, each with every endpoint on it.
    let resolved = answer::resolve(
        &facts.endpoints,
        &facts.wildcard_sinks,
        &QuerySpec::default(),
    );
    // Sinks key on the level-agnostic vertex: the taint magnitude is invisible to
    // sink matching (a saturating flow arriving at a sink is just a flow arriving).
    let sink_nodes = answer::Sinks::new(&graph, &resolved);

    let starts: Vec<CompactNode> = resolved
        .sources
        .iter()
        .map(|s| graph.endpoint_start(&s.node))
        .collect();
    let shared = SharedVertices::new(&starts, |v| sink_nodes.contains(v));

    // Every search on graph `g`, its states annotated by `A` and keyed by `key`: each state's
    // call/return state is its annotation's.
    fn reach<G, A, K>(
        g: &G,
        resolved: &answer::ResolvedQuery,
        starts: Vec<CompactNode>,
        sink_nodes: &answer::Sinks,
        shared: &SharedVertices,
        key: impl Fn(&CompactNode, &A) -> K + Copy,
    ) -> Vec<TaintRow>
    where
        G: TaintGraph,
        A: LazyAnnotation<G> + TaintAnnotation,
        K: Eq + std::hash::Hash,
    {
        let graph = g.compact();
        let mut scratch = g.scratch();
        let mut taint = Vec::new();
        for (source, start) in resolved.sources.iter().zip(starts) {
            let found = g.sweep(&mut scratch, [shared.start(start)], key, |n, _| {
                Visit::target_if(sink_nodes.contains(&(n.var(), n.path())) && !shared.is_home(n))
            });
            let search = &found.search;
            for st in &search.states {
                // Emit only call-arg vertices and sink vertices a flow arrived at. Interior
                // states are search bookkeeping, not results. A home state is on a sink vertex,
                // and no arrival at it.
                if st.parent.is_none() || shared.is_home(&st.node) {
                    continue;
                }
                let (f, v) = graph.key_of(st.node.var());
                if v.as_call_arg().is_none()
                    && !sink_nodes.contains(&(st.node.var(), st.node.path()))
                {
                    continue;
                }
                // Emission drops the level and the scope (the "collapse"): every
                // reached state is a plain tainted row.
                for ep in &source.endpoints {
                    taint.push((f, st.annot.taint_state(), v, st.node.path(), ep.clone()));
                }
            }
            log::debug!(
                "reach projection: source with {} endpoint(s): {} states, {} sweeps, {} sink states reached",
                source.endpoints.len(),
                search.states.len(),
                found.sweeps,
                search.targets.len(),
            );
        }
        taint
    }
    if graph.has_conditions() {
        let cond = CondGraph::new(&graph);
        reach(
            &cond,
            &resolved,
            starts,
            &sink_nodes,
            &shared,
            cond_state_key,
        )
    } else {
        reach(
            &graph,
            &resolved,
            starts,
            &sink_nodes,
            &shared,
            taint_state_key,
        )
    }
}

/// Orders `taint` rows by content.
fn taint_row_cmp(a: &TaintRow, b: &TaintRow) -> std::cmp::Ordering {
    a.0.cmp(&b.0)
        .then_with(|| a.1.cmp(&b.1))
        .then_with(|| a.2.content_cmp(&b.2))
        .then_with(|| a.3.content_cmp(&b.3))
        .then_with(|| a.4.content_cmp(&b.4))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::facts::{
        FlowVertex, FormalIndex, FormalType, InsnId, Label, PackedCallArg, PackedInsnSiteId,
    };

    /// A single-field path `.field`.
    pub(crate) fn field_path(field: &str) -> Path {
        Path::from_accesses([ctadl_ir::cir::PathSegment::Field(
            internment::ArcIntern::from(field),
        )])
    }

    /// The formal parameter `i`.
    pub(crate) fn formal(i: i16) -> FlowVariable {
        FlowVariable::formal_index(FormalIndex::new(i))
    }

    /// The call-argument variable of formal `formal` at call instruction `insn`.
    pub(crate) fn call_arg(insn: u64, formal: i16) -> FlowVariable {
        FlowVariable::call_arg_packed(
            PackedCallArg::try_from_parts(InsnId::new(insn), FormalIndex::new(formal)).unwrap(),
        )
    }

    /// A forward (source) endpoint on `(func, var)` at the empty path.
    pub(crate) fn source(func: u32, var: FlowVariable, saturating: bool) -> QueryEndpoint {
        QueryEndpoint {
            infunc: FunctionId::new(func),
            vertex: FlowVertex::new(var, Path::empty()),
            labels: vec![Label("argv_input".into())],
            direction: TaintDirection::Forward,
            call_site: None,
            saturating,
        }
    }

    /// A source on `var.path` in `func`.
    pub(crate) fn source_at(func: u32, var: FlowVariable, path: Path) -> QueryEndpoint {
        let mut ep = source(func, var, false);
        ep.vertex = FlowVertex::new(var, path);
        ep
    }

    /// A backward (sink) endpoint on `(func, var)` at the empty path.
    pub(crate) fn sink(func: u32, var: FlowVariable) -> QueryEndpoint {
        QueryEndpoint {
            infunc: FunctionId::new(func),
            vertex: FlowVertex::new(var, Path::empty()),
            labels: vec![Label("cmdi".into())],
            direction: TaintDirection::Backward,
            call_site: None,
            saturating: false,
        }
    }

    /// A sink on `var.path` in `func`.
    pub(crate) fn sink_at(func: u32, var: FlowVariable, path: Path) -> QueryEndpoint {
        let mut ep = sink(func, var);
        ep.vertex = FlowVertex::new(var, path);
        ep
    }

    /// A saturating source reconnects an offset/field read off its base to the
    /// read's destination (`argv[1]`, in miniature): the base
    /// `p` is the source, and the sink `q` is read via a *sibling* load `q =
    /// p.field` whose path is never matched by precise, path-sensitive
    /// propagation. Only saturation reconnects it, so a `Saturating` seed
    /// reaches the sink where a `Plain` seed does not.
    #[test]
    fn saturating_source_reaches_offset_read() {
        let f = 0u32;
        let base = FlowVariable::local("base".into());
        let dst = FlowVariable::local("dst".into());
        let q = field_path("field");

        // A load `dst = base.field` (destination path empty, source path `.field`).
        let assign = vec![(FunctionId::new(f), dst, Path::empty(), base, q)];
        // `.field` is materialized; the empty path is implicitly present.
        let paths = vec![(q,), (Path::empty(),)];
        let sink_ep = sink(f, dst);

        let run = |saturating: bool| {
            let facts = QueryFacts {
                assign: assign.clone(),
                paths: paths.clone(),
                endpoints: vec![(source(f, base, saturating),), (sink_ep.clone(),)],
                ..Default::default()
            };
            answer_query(facts, None)
        };

        // Saturating: the base saturates, so reading `.field` off it taints
        // `dst` — a source -> sink path exists.
        let sat = run(true);
        assert!(
            !sat.taint_edge.is_empty(),
            "saturating source should reconnect the offset read to the sink"
        );

        // Plain: path-sensitive propagation never matches the sibling path, so
        // the sink is unreachable.
        let plain = run(false);
        assert!(
            plain.taint_edge.is_empty(),
            "plain source must not reach the offset read (no over-tainting)"
        );
    }

    /// The sink-side of saturation: a saturating pointer flows to a sink that
    /// reads a subfield/offset off it (`system(argv[1])` reads `.deref` off the
    /// tainted pointer). The taint arrives at the sink vertex at the *bare*
    /// path, and only saturation extends it to the sink's `.field` path. A
    /// `Plain` seed, arriving at the same bare vertex, does not.
    #[test]
    fn saturating_source_reaches_extended_sink() {
        let f = 0u32;
        let base = FlowVariable::local("base".into());
        let deref = field_path("field");

        // No loads: the source vertex *is* the sink's variable, but the sink
        // reads `.field` off it while the taint sits at the bare (empty) path.
        let assign: Vec<(FunctionId, FlowVariable, Path, FlowVariable, Path)> = vec![];
        let paths = vec![(deref,), (Path::empty(),)];

        let run = |saturating: bool| {
            let src = source(f, base, saturating);
            // Sink on the same vertex, at the extended path `.field`.
            let mut sink_ep = sink(f, base);
            sink_ep.vertex = FlowVertex::new(base, deref);
            let facts = QueryFacts {
                assign: assign.clone(),
                paths: paths.clone(),
                endpoints: vec![(src,), (sink_ep,)],
                ..Default::default()
            };
            answer_query(facts, None)
        };

        let sat = run(true);
        assert!(
            !sat.taint_edge.is_empty(),
            "saturating source should reach a sink that reads a subfield off it"
        );

        let plain = run(false);
        assert!(
            plain.taint_edge.is_empty(),
            "plain source at the bare path must not reach the `.field` sink"
        );
    }

    /// Facts for a plain source on `base` and a sink on `dst`, joined by the single edge
    /// `dst = base.<read>`; also returns `base` and `dst`.
    fn plain_source_through(read: &str) -> (QueryFacts, FlowVariable, FlowVariable) {
        let f = 0u32;
        let base = FlowVariable::local("base".into());
        let dst = FlowVariable::local("dst".into());
        let read = Path::parse(read).unwrap();
        let facts = QueryFacts {
            assign: vec![(FunctionId::new(f), dst, Path::empty(), base, read)],
            paths: vec![(Path::empty(),), (read,)],
            endpoints: vec![(source(f, base, false),), (sink(f, dst),)],
            ..Default::default()
        };
        (facts, base, dst)
    }

    /// An assign whose source path ends in an offset, `dst = base.[8]`, computes an address from
    /// the value of `base` -- C's `&base[2]`, pcode's `PTRADD` -- so a taint on that value reaches
    /// `dst`, from a plain source too. Contrast `saturating_source_reaches_offset_read`, whose
    /// edge reads a field `.field`, where a plain source rightly stops. The end-to-end version is `tests/tnt/offset_address.tnt`.
    #[test]
    fn plain_source_value_reaches_offset_address() {
        let (facts, _, _) = plain_source_through(".[8]");
        assert!(
            !answer_query(facts, None).taint_edge.is_empty(),
            "search: a tainted value must reach an address computed from it"
        );
    }

    /// The boundary of `plain_source_value_reaches_offset_address`: `dst = base.[8].deref` reads
    /// the memory at that address, and a plain taint on the pointer value says nothing about the
    /// memory it points at. Only a saturating source reaches this.
    #[test]
    fn plain_source_value_does_not_reach_offset_pointee() {
        let (facts, _, _) = plain_source_through(".[8].deref");
        assert!(
            answer_query(facts, None).taint_edge.is_empty(),
            "search: a tainted pointer value must not taint the memory it points at"
        );
    }

    /// Facts with the one deep read `y.<d> <-* x.<key>` in function 0 (locals `x` and `y`), every
    /// path in `paths` (and the empty one) materialized, and `endpoints`.
    fn deep_facts(d: &str, key: &str, paths: &[&str], endpoints: Vec<QueryEndpoint>) -> QueryFacts {
        let (x, y) = (local("x"), local("y"));
        let f = FunctionId::new(0);
        QueryFacts {
            deep_assign: vec![(f, y, Path::parse(d).unwrap(), x, Path::parse(key).unwrap())],
            paths: std::iter::once(Path::empty())
                .chain(paths.iter().map(|p| Path::parse(p).unwrap()))
                .map(|p| (p,))
                .collect(),
            endpoints: endpoints.into_iter().map(|e| (e,)).collect(),
            ..Default::default()
        }
    }

    /// Whether a source reaches the sink vertex `(f, v, path)`.
    fn reaches(facts: &QueryFacts, f: u32, v: FlowVariable, path: &str) -> bool {
        let path = Path::parse(path).unwrap();
        reach_projection(facts)
            .iter()
            .any(|r| r.0 == FunctionId::new(f) && r.2 == v && r.3 == path)
    }

    fn local(name: &str) -> FlowVariable {
        FlowVariable::local(name.into())
    }

    /// A taint under the key, at `x.f.g`, or at the key itself, `x.f`, takes the deep read
    /// `y.#value <-* x.f`, in one step.
    #[test]
    fn deep_edge_carries_a_label_under_its_key() {
        let (x, y) = (local("x"), local("y"));
        for src in [".f.g", ".f"] {
            let facts = deep_facts(
                ".#value",
                ".f",
                &[".f", ".f.g", ".#value"],
                vec![
                    source_at(0, x, Path::parse(src).unwrap()),
                    sink_at(0, y, Path::parse(".#value").unwrap()),
                ],
            );
            assert!(reaches(&facts, 0, y, ".#value"), "from x{src}");
            let f = FunctionId::new(0);
            assert_eq!(
                answer_query(facts, None).taint_edge,
                vec![(
                    FlowEdge::Intra,
                    f,
                    x,
                    Path::parse(src).unwrap(),
                    f,
                    y,
                    Path::parse(".#value").unwrap()
                )],
                "from x{src}"
            );
        }
    }

    /// The key is matched segment by segment: `x.[8]` is not under `x.[4]`, though offset
    /// arithmetic would relate them.
    #[test]
    fn deep_edge_needs_an_exact_prefix() {
        let (x, y) = (local("x"), local("y"));
        let facts = deep_facts(
            "",
            ".[4]",
            &[".[4]", ".[8]"],
            vec![source_at(0, x, Path::parse(".[8]").unwrap()), sink(0, y)],
        );
        assert!(!reaches(&facts, 0, y, ""));
        assert!(answer_query(facts, None).taint_edge.is_empty());
    }

    /// A saturating source crossing `y <-* x` reaches a sink on `y`, but nothing under `y`:
    /// neither a sink on `y.f` nor one on a load `z = y.f`. The step lands at `Plain`.
    #[test]
    fn deep_edge_does_not_carry_saturation() {
        let (x, y, z) = (local("x"), local("y"), local("z"));
        let mut facts = deep_facts(
            "",
            "",
            &[".f"],
            vec![
                source(0, x, true),
                sink(0, y),
                sink_at(0, y, Path::parse(".f").unwrap()),
                sink(0, z),
            ],
        );
        facts.assign.push((
            FunctionId::new(0),
            z,
            Path::empty(),
            y,
            Path::parse(".f").unwrap(),
        ));
        assert!(reaches(&facts, 0, y, ""));
        assert!(!reaches(&facts, 0, y, ".f"));
        assert!(!reaches(&facts, 0, z, ""));
    }

    /// No label crosses a deep read backward: a taint at `y` does not reach `x`, and one at
    /// `y.#value` does not reach `x`'s fields.
    #[test]
    fn deep_edge_moves_nothing_backward() {
        let (x, y) = (local("x"), local("y"));
        for (src, snk) in [("", ""), (".#value", ".f")] {
            let facts = deep_facts(
                ".#value",
                "",
                &[".f", ".#value"],
                vec![
                    source_at(0, y, Path::parse(src).unwrap()),
                    sink_at(0, x, Path::parse(snk).unwrap()),
                ],
            );
            assert!(!reaches(&facts, 0, x, snk), "y{src} reached x{snk}");
            assert!(answer_query(facts, None).taint_edge.is_empty());
        }
    }

    /// A deep read of a global is keyed at the global frame, where a taint on the global lives,
    /// and the step into the reading function is a `Global` edge.
    #[test]
    fn deep_edge_from_a_global_source() {
        let f = FunctionId::new(0);
        let g = FlowVariable::global(crate::facts::GlobalId::new("g"));
        let y = local("y");
        let mut src = source_at(0, g, Path::parse(".f").unwrap());
        src.infunc = crate::facts::GLOBAL_FRAME;
        let facts = QueryFacts {
            deep_assign: vec![(f, y, Path::empty(), g, Path::empty())],
            paths: vec![(Path::empty(),), (Path::parse(".f").unwrap(),)],
            endpoints: vec![(src,), (sink(0, y),)],
            ..Default::default()
        };
        assert!(reaches(&facts, 0, y, ""));
        assert_eq!(
            answer_query(facts, None).taint_edge,
            vec![(
                FlowEdge::Global,
                crate::facts::GLOBAL_FRAME,
                g,
                Path::parse(".f").unwrap(),
                f,
                y,
                Path::empty()
            )]
        );
    }

    #[test]
    fn activity_get_intent_lifecycle_bridge_reaches_sink() {
        let sender = FunctionId::new(1);
        let receiver = FunctionId::new(2);
        let put_extra_value = call_arg(10, 2);
        let bridge_receiver = call_arg(20, 0);
        let sink_arg = call_arg(30, 0);
        let tainted = FlowVariable::local("tainted".into());
        let intent = FlowVariable::local("intent".into());
        let got_intent = FlowVariable::local("got_intent".into());
        let extra = FlowVariable::local("extra".into());
        let extras_k = Path::from_symbol_names(["<extras>", "k"]);
        let intent_path = Path::from_symbol_names(["<intent>"]);
        let intent_extras_k = Path::from_symbol_names(["<intent>", "<extras>", "k"]);

        let mut src = source(sender.id, put_extra_value, false);
        src.labels = vec![Label("UserInput".into())];
        let mut snk = sink(receiver.id, sink_arg);
        snk.labels = vec![Label("TaintedData".into())];
        let facts = QueryFacts {
            endpoints: vec![(src,), (snk,)],
            formal_param: vec![
                (receiver, formal(0), FormalType::Shared),
                (sender, put_extra_value, FormalType::Shared),
            ],
            call: vec![(
                PackedInsnSiteId::try_from_parts(sender, InsnId::new(20)).unwrap(),
                receiver,
            )],
            assign: vec![
                (
                    sender,
                    tainted,
                    Path::empty(),
                    put_extra_value,
                    Path::empty(),
                ),
                (sender, intent, extras_k, tainted, Path::empty()),
                (sender, bridge_receiver, intent_path, intent, Path::empty()),
                (receiver, got_intent, Path::empty(), formal(0), intent_path),
                (receiver, extra, Path::empty(), got_intent, extras_k),
                (receiver, sink_arg, Path::empty(), extra, Path::empty()),
            ],
            paths: vec![
                (Path::empty(),),
                (extras_k,),
                (intent_path,),
                (intent_extras_k,),
            ],
            ..Default::default()
        };

        let result = answer_query(facts, None);
        assert!(
            !result.taint_edge.is_empty(),
            "activity getIntent lifecycle bridge should reach the sink"
        );
    }
}
