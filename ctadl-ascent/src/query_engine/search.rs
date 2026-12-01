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
   A one-bit [`ObjectScope`] on every node keeps that hop from leaking
   transitively (see its docs). Field loads are indexed by destination for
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
4. The selected sinks are the search targets. A path is the parent chain of
   the first state a search discovers at a target vertex: a valid path from
   its start set, not necessarily a shortest one. The returned [`QueryResult`]
   carries the paths, which the SARIF formatter writes one result each.

[`reach_projection`] is the other entry point: one search per source, run
to its end, reporting what each reaches rather than paths. Only tests use it.
*/

use std::collections::BTreeSet;
use std::hash::BuildHasherDefault;
use std::time::Instant;

use rustc_hash::FxHasher;

use ctadl_ir::graph::Visit;

/// `hashbrown` maps/sets keyed by the deterministic, fast `FxHasher` rather than
/// the DoS-resistant SipHash the std collections default to — the taint tables
/// hold trusted, program-derived keys, so the faster hash is a free win.
pub(super) type HashMap<K, V> = hashbrown::HashMap<K, V, BuildHasherDefault<FxHasher>>;
pub(super) type HashSet<T> = hashbrown::HashSet<T, BuildHasherDefault<FxHasher>>;

use crate::facts::{
    CallArgId, FlowEdge, FlowVariable, FunctionId, GLOBAL_FRAME, IdMap, Path, TaintDirection,
    TaintLevel, TaintState,
};

use super::compact::{CompactGraph, VarId};
use super::{QueryEndpoint, QueryFacts, QueryResult, answer};
use crate::graphviz::index_vertex_cmp;
use crate::models::portcullis::QuerySpec;

/// The function a vertex `v` of `f` is a node of: `f`, or the global frame for a global, which
/// every function shares.
#[inline]
pub(super) fn home(f: FunctionId, v: &FlowVariable) -> FunctionId {
    if v.is_global() { GLOBAL_FRAME } else { f }
}

/// Which objects a taint on a *non-empty* access path `v.p` is about.
///
/// A whole-variable copy `dst = src` says two things with different symmetry.
/// The value flows one way: if `src` is tainted then `dst` is, and a taint that
/// later lands on `dst` says nothing about `src`. But the two variables now
/// point to the *same object*, and that is an equivalence: a taint on the field
/// `dst.f` -- on the object -- is a taint on `src.f`, and on every other copy of
/// `src`. So value taint (empty path) only ever moves forward along a copy,
/// while field taint (non-empty path) may also hop *backward* along it.
///
/// Doing that hop naively amounts to unification: hop back
/// from `dst` to `src`, forward to a sibling `t = src`, back from `t` to its
/// other source in `t = phi(src, u)`, forward to every copy of `u` -- and `u`'s
/// object never aliased `dst`'s at all. The bit below is what stops it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ObjectScope {
    /// The taint arrived here by a *fresh derivation* -- a source seed, a field
    /// load or store, a call/return boundary -- rather than by being copied in.
    /// A copy `v = src` shares the referenced object, so from `All` the taint may
    /// hop *backward* to `v`'s copy sources: each holds the same object and is an
    /// alias. Those aliases are `All` in turn, so the hop chains up the copy graph
    /// and the ordinary forward copy steps fan it back out to every sibling copy
    /// of the same object -- one level of genuine aliasing, in both frontends'
    /// reference semantics.
    All,
    /// The taint arrived by being *copied in* along `v = src`, so it is about the
    /// one object that flowed down that copy. It still flows *forward* along `v`'s
    /// outgoing copies (same object) and any non-copy step off it -- a load, a
    /// store -- starts a fresh `All` derivation at the destination. But it does
    /// NOT hop backward: doing so would chase `v`'s *other* incoming copies, whose
    /// objects never carried this taint, and that transitive back-and-forth is
    /// exactly unification, with its false positives.
    Fixed,
}

/// A node of the implicit taint graph: an access path (variable and path) within a
/// function, plus the [`TaintLevel`] magnitude and the [`ObjectScope`] carried
/// in-band. Both must live in the node (not the annotation) because successor
/// generation
/// ([`LazySuccessors::labeled_successors`](ctadl_ir::graph::LazySuccessors::labeled_successors))
/// sees only the node, and a saturating vertex generates extra edges a plain one does not, just
/// as an `All`-scoped vertex generates the backward copy hop a `Fixed` one does not.
/// The [`TaintState`] call/return discipline stays the annotation — the three
/// are orthogonal.
pub(crate) type TaintNode = (FunctionId, FlowVariable, Path, TaintLevel, ObjectScope);

/// The level-agnostic vertex identity `(function, variable, path)`, used
/// for sink matching and emission — where the taint magnitude is invisible (the
/// lattice "collapses" to a plain reached state).
pub(crate) type TaintVertex = (FunctionId, FlowVariable, Path);

/// `p·#value`, when it is a materialized path and `p` does not already end in `#value`.
pub(super) fn value_path(p: &Path, paths: &HashSet<Path>) -> Option<Path> {
    if p.iter().last().is_some_and(|s| s.is_value()) {
        return None;
    }
    let vp = p.concat(&Path::from_accesses([ctadl_ir::cir::PathSegment::Value]));
    paths.contains(&vp).then_some(vp)
}

/// Whether a load at `q` off a vertex saturating at `p` reads a saturated value. Offsets
/// are ignored (`[3].deref` is below `.deref`). A read at or below `p` does; a sibling
/// field does not; a read of a parent of `p` does only when what remains below it is
/// exactly `.deref`, i.e. it yields a pointer whose whole pointee is saturated. Any other
/// parent read (a struct with one saturated field) is left to the path-precise load rule.
pub(super) fn saturating_read(q: &Path, p: &Path) -> bool {
    let mut p = p.iter().filter(|s| !s.is_offset());
    let mut q = q.iter().filter(|s| !s.is_offset());
    loop {
        match (p.next(), q.next()) {
            (None, _) => return true,
            (Some(a), Some(b)) if a == b => continue,
            (Some(a), None) => return a.is_deref() && p.next().is_none(),
            _ => return false,
        }
    }
}

/// True for a call's return vertex.
pub(super) fn is_call_return(v: &FlowVariable) -> bool {
    v.as_call_arg()
        .and_then(|c| CallArgId::try_from(c).ok())
        .is_some_and(|c| c.formal == crate::codegen::RETURN_INDEX)
}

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
    answer::debug_assert_merged(&facts.endpoints);
    let build_start = Instant::now();
    let graph = CompactGraph::new(&facts);
    let graph_build = build_start.elapsed();
    let resolved = answer::resolve(&facts.endpoints, &facts.query);
    let mut stats = answer::AnswerStats::default();
    let search_start = Instant::now();
    let paths = answer::answer_counted(&graph, &resolved, &mut stats);
    let search = search_start.elapsed();
    // Dropped here, not at the end of the function, so its cost is timed and its memory is
    // given back before the rows are built.
    let drop_start = Instant::now();
    drop(graph);
    let graph_drop = drop_start.elapsed();
    log::debug!(
        "QUERY_STATS query={:?} sources={} sinks={} searches={} paths={} searches_without_sink={} states_without_sink={} states={} sweeps={}",
        facts.query.text,
        resolved.sources.len(),
        resolved.sinks.len(),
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

    // A path's rows are tagged with the first source on its start node and the first sink on its
    // sink vertex, in content order.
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
    for path in &paths {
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
    QueryResult {
        taint,
        taint_edge,
        paths,
    }
}

/// Everything the matched sources reach, per source: one search per source start node, from
/// that node alone, with every sink as a target, run to its end. No path is reported. The rows are
/// a seed row per endpoint, and a row per reached call-argument or sink vertex for each source
/// endpoint on the start node.
///
/// No run of `ctadl query` computes this; it is the observable the reference evaluator is
/// compared with.
pub fn reach_projection(facts: &QueryFacts) -> Vec<TaintRow> {
    answer::debug_assert_merged(&facts.endpoints);
    let graph = CompactGraph::new(facts);

    // With no constraint on either side, every source and every sink: the sources are the
    // distinct start nodes in content order, each with every endpoint on it.
    let resolved = answer::resolve(&facts.endpoints, &QuerySpec::default());
    // Sinks key on the level-agnostic vertex: the taint magnitude is invisible to
    // sink matching (a saturating flow arriving at a sink is just a flow arriving).
    let sink_nodes: HashSet<(VarId, Path)> = resolved
        .sinks
        .iter()
        .map(|vertex| graph.endpoint_vertex(vertex))
        .collect();

    let mut scratch = graph.scratch();
    let mut taint = seed_rows(facts);
    for source in &resolved.sources {
        let start = graph.endpoint_start(&source.node);
        let found = graph.sweep(&mut scratch, [start], |n, _| {
            Visit::target_if(sink_nodes.contains(&(n.var(), n.path())))
        });
        let search = &found.search;
        for st in &search.states {
            if st.parent.is_none() {
                // The start state is already covered by the endpoint seed rows.
                continue;
            }
            // Emit only call-arg vertices and sink vertices (a flow arrived). Interior states
            // are search bookkeeping, not results.
            let (f, v) = graph.key_of(st.node.var());
            if v.as_call_arg().is_none() && !sink_nodes.contains(&(st.node.var(), st.node.path())) {
                continue;
            }
            // Emission drops the level and the scope (the "collapse"): every
            // reached state is a plain tainted row.
            for ep in &source.endpoints {
                taint.push((f, st.annot, v, st.node.path(), ep.clone()));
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
