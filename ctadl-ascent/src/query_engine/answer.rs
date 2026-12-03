/*! Answering a query: the paths a [`QuerySpec`] asks for, over the taint search graph.

A query selects sources and sinks, on each side every one the run matched or, with a kind
constraint, those with a kind that satisfies it. It says, on each side, whether it wants one
path in all (`any`) or one per source or sink (`each`). [`resolve`] turns the matched endpoints
into the query's start nodes and target vertices, and [`answer`] runs the searches the form
calls for:

| Form | Searches | Stops |
|---|---|---|
| `any -> any` | one, from every start node | at the first target |
| `any -> each` | one, from every start node | when every target vertex is reached, or nothing is left |
| `each -> any` | one per start node | at the first target |
| `each -> each` | one per start node | when every target vertex is reached, or nothing is left |

Each search runs in sweep order, the blocks being functions, from its start nodes to every
target vertex. A path is the parent chain of the first state the search discovers on a target
vertex that is a target there: a valid path from its start set, not necessarily a shortest
one. Searches share nothing: each search's states are dropped before the next one starts, and
only the paths found are kept.

Every path has a step: one across a call (a `Call` or `Return` edge, or a step from one argument
of a call to another, the call's effect by a summary or a model), or one onto a sink on another
vertex than its source's. So a source on a sink's vertex reaches that sink only by a route back
to it across a call. A search recognizes such a route by the origin of its states (see
[`SharedVertices`]): a start on a shared vertex, one with a selected source and a selected sink
on it, begins with that vertex as its origin, and the first step across a call clears it. A
state on its origin's vertex is home, no target, and the search goes on from it as from any
state.
*/

use std::cmp::Ordering;
use std::hash::BuildHasherDefault;

use rustc_hash::FxHasher;

use ctadl_ir::graph::Visit;
use ctadl_ir::graph::sweep::SweepScratch;

use super::QueryEndpoint;
use super::compact::{CompactGraph, CompactNode, SharedVertices, VarId};
use super::search::{ObjectScope, TaintNode, TaintVertex};
use crate::facts::{FlowEdge, Path, TaintDirection, TaintLevel};
use crate::graphviz::index_vertex_cmp;
use crate::models::portcullis::QuerySpec;

type HashSet<T> = hashbrown::HashSet<T, BuildHasherDefault<FxHasher>>;

/// One path of an answer: from a start node to a target vertex, through `steps`, each the edge
/// taken and the vertex it reaches. `steps` is never empty. When the sink is the start's vertex,
/// some step goes across a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryPath {
    pub start: TaintNode,
    pub sink: TaintVertex,
    pub steps: Vec<(FlowEdge, TaintVertex)>,
}

impl QueryPath {
    /// The vertices the path visits, from its start to its sink: one more than its steps.
    pub fn vertices(&self) -> impl Iterator<Item = TaintVertex> + '_ {
        std::iter::once(vertex_of(&self.start)).chain(self.steps.iter().map(|(_, v)| *v))
    }

    /// Whether `ep` is a source of this path: a source endpoint whose start node is the path's.
    pub fn starts_at(&self, ep: &QueryEndpoint) -> bool {
        ep.direction == TaintDirection::Forward && start_node(ep) == self.start
    }

    /// Whether `ep` is a sink of this path: a sink endpoint on the path's last vertex.
    pub fn ends_at(&self, ep: &QueryEndpoint) -> bool {
        ep.direction == TaintDirection::Backward
            && (ep.infunc, ep.vertex.0, ep.vertex.1) == self.sink
    }
}

/// What answering a query cost, for the log.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AnswerStats {
    /// Searches run: one, or one per source for an `each source` form.
    pub searches: usize,
    /// Searches that reached no target, and so explored everything their start set reaches.
    pub searches_without_sink: usize,
    /// The states those searches discovered.
    pub states_without_sink: usize,
    /// The states every search discovered.
    pub states: usize,
    /// The sweeps of every search.
    pub sweeps: u64,
    /// The shared vertices of the query: those with a selected source and a selected sink.
    pub shared_vertices: usize,
}

/// One source of a query: a start node, with every source endpoint on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QuerySource {
    pub node: TaintNode,
    /// Every source endpoint whose start node is `node`, whether the query selects it or not,
    /// in content order. Endpoints on the same vertex with another saturating flag are another
    /// source.
    pub endpoints: Vec<QueryEndpoint>,
}

/// A query with its sides resolved against the matched endpoints.
#[derive(Clone, Debug)]
pub(crate) struct ResolvedQuery {
    /// `each source`: one search per source, so each source gets its own path. Otherwise one
    /// search from all of them.
    pub each_source: bool,
    /// `each sink`: a search keeps a path to each sink it reaches. Otherwise it stops at the
    /// first.
    pub each_sink: bool,
    /// The distinct start nodes of the selected source endpoints, in content order.
    pub sources: Vec<QuerySource>,
    /// The distinct vertices of the selected sink endpoints, in content order.
    pub sinks: Vec<TaintVertex>,
}

/// The start node a source endpoint seeds: its vertex, at the level its saturating flag gives.
pub(crate) fn start_node(ep: &QueryEndpoint) -> TaintNode {
    let level = if ep.saturating {
        TaintLevel::Saturating
    } else {
        TaintLevel::Plain
    };
    (ep.infunc, ep.vertex.0, ep.vertex.1, level, ObjectScope::All)
}

fn vertex_of(node: &TaintNode) -> TaintVertex {
    (node.0, node.1, node.2)
}

/// Orders start nodes by content: vertex, then level, then scope.
fn node_cmp(a: &TaintNode, b: &TaintNode) -> Ordering {
    index_vertex_cmp(&vertex_of(a), &vertex_of(b))
        .then_with(|| a.3.cmp(&b.3))
        .then_with(|| a.4.cmp(&b.4))
}

/// Asserts, in a debug build, that no two of a run's `endpoints` are equal, as
/// [`merge_endpoints`](super::merge_endpoints) leaves them. Linear: the list need not be sorted.
pub(crate) fn debug_assert_merged(endpoints: &[(QueryEndpoint,)]) {
    if cfg!(debug_assertions) {
        let mut seen: HashSet<&QueryEndpoint> = HashSet::default();
        for (ep,) in endpoints {
            assert!(seen.insert(ep), "endpoint {ep} is not merged");
        }
    }
}

/// Resolves `spec` against the matched `endpoints`, from model files and imports alike.
pub(crate) fn resolve(endpoints: &[(QueryEndpoint,)], spec: &QuerySpec) -> ResolvedQuery {
    let mut selected: Vec<TaintNode> = Vec::new();
    let mut all_sources: Vec<(TaintNode, &QueryEndpoint)> = Vec::new();
    let mut sinks: Vec<TaintVertex> = Vec::new();
    for (ep,) in endpoints {
        match ep.direction {
            TaintDirection::Forward => {
                let node = start_node(ep);
                all_sources.push((node, ep));
                if spec.source.selects(&ep.labels) {
                    selected.push(node);
                }
            }
            TaintDirection::Backward => {
                if spec.sink.selects(&ep.labels) {
                    sinks.push((ep.infunc, ep.vertex.0, ep.vertex.1));
                }
            }
        }
    }
    selected.sort_unstable_by(node_cmp);
    selected.dedup();
    sinks.sort_unstable_by(index_vertex_cmp);
    sinks.dedup();
    all_sources.sort_unstable_by(|a, b| node_cmp(&a.0, &b.0).then_with(|| a.1.content_cmp(b.1)));

    // Both lists are sorted by node, so one merge pass gathers each selected node's endpoints.
    let mut sources = Vec::with_capacity(selected.len());
    let mut rest = all_sources.as_slice();
    for node in selected {
        let skip = rest.partition_point(|(n, _)| node_cmp(n, &node) == Ordering::Less);
        rest = &rest[skip..];
        let take = rest.partition_point(|(n, _)| *n == node);
        let mut on_node: Vec<QueryEndpoint> =
            rest[..take].iter().map(|(_, ep)| (*ep).clone()).collect();
        on_node.dedup();
        rest = &rest[take..];
        sources.push(QuerySource {
            node,
            endpoints: on_node,
        });
    }

    ResolvedQuery {
        each_source: spec.source.each,
        each_sink: spec.sink.each,
        sources,
        sinks,
    }
}

/// The answer to `query` over `graph`, sorted by content: by start node, then sink vertex.
///
/// No search is cut short by a limit: one that finds no path has explored everything its start
/// set reaches.
#[cfg(test)]
pub(crate) fn answer(graph: &CompactGraph, query: &ResolvedQuery) -> Vec<QueryPath> {
    answer_counted(graph, query, &mut AnswerStats::default())
}

/// A vertex of the compact graph: a variable id and a path.
type CompactVertex = (VarId, Path);

fn compact_vertex(node: &CompactNode) -> CompactVertex {
    (node.var(), node.path())
}

/// [`answer`], adding what it cost to `stats`.
pub(crate) fn answer_counted(
    graph: &CompactGraph,
    query: &ResolvedQuery,
    stats: &mut AnswerStats,
) -> Vec<QueryPath> {
    let mut searches = Searches {
        graph,
        scratch: graph.scratch(),
        paths: Vec::new(),
        stats,
    };
    if query.sources.is_empty() || query.sinks.is_empty() {
        return searches.paths;
    }
    // The start nodes and target vertices in the graph's terms, translated once.
    let targets: HashSet<CompactVertex> = query
        .sinks
        .iter()
        .map(|t| graph.endpoint_vertex(t))
        .collect();
    let starts: Vec<CompactNode> = query
        .sources
        .iter()
        .map(|s| graph.endpoint_start(&s.node))
        .collect();
    let shared = SharedVertices::new(&starts, &targets);
    searches.stats.shared_vertices += shared.len();
    let starts: Vec<CompactNode> = starts.into_iter().map(|n| shared.start(n)).collect();
    if query.each_source {
        for start in &starts {
            searches.search(
                std::slice::from_ref(start),
                &targets,
                &shared,
                query.each_sink,
            );
        }
    } else {
        searches.search(&starts, &targets, &shared, query.each_sink);
    }
    let mut paths = searches.paths;
    paths.sort_by(|a, b| {
        node_cmp(&a.start, &b.start).then_with(|| index_vertex_cmp(&a.sink, &b.sink))
    });
    paths
}

/// The searches of one answer: the graph, the scratch they share, and what they found.
struct Searches<'a> {
    graph: &'a CompactGraph,
    scratch: SweepScratch,
    paths: Vec<QueryPath>,
    stats: &'a mut AnswerStats,
}

impl Searches<'_> {
    /// One search from `starts`, appending its paths: one per target vertex when `each_sink`,
    /// otherwise the first one found. A state on a target vertex is a target unless it is home
    /// ([`SharedVertices::is_home`]).
    fn search(
        &mut self,
        starts: &[CompactNode],
        targets: &HashSet<CompactVertex>,
        shared: &SharedVertices,
        each_sink: bool,
    ) {
        let graph = self.graph;
        // A state is a target only on the first visit of its vertex that is not home, whatever
        // its level, scope or call/return state, so the targets come back one per vertex. A
        // home state does not count as a visit.
        let any_origin = starts.iter().any(|n| n.origin().is_some());
        let mut seen: HashSet<CompactVertex> = HashSet::default();
        let found = graph.sweep(&mut self.scratch, starts.iter().copied(), |n, _| {
            debug_assert!(
                any_origin || n.origin().is_none(),
                "a search whose starts have no origin reaches a state with one"
            );
            let vertex = compact_vertex(n);
            let target = targets.contains(&vertex) && !shared.is_home(n) && seen.insert(vertex);
            let stop = target && (!each_sink || seen.len() == targets.len());
            Visit { target, stop }
        });
        let search = &found.search;
        log::debug!(
            "search: {} start(s), {} states, {} sweeps, {} targets",
            starts.len(),
            search.states.len(),
            found.sweeps,
            search.targets.len(),
        );
        let stats = &mut *self.stats;
        stats.searches += 1;
        stats.states += search.states.len();
        stats.sweeps += u64::from(found.sweeps);
        if search.targets.is_empty() {
            stats.searches_without_sink += 1;
            stats.states_without_sink += search.states.len();
        }
        for &t in &search.targets {
            let chain = search.path_to(t);
            let first = search.states[chain[0] as usize].node;
            let start = graph.taint_node(&first);
            debug_assert!(starts.contains(&first), "a path starts at a start");
            debug_assert_eq!(
                graph.endpoint_node(&start).map(|n| shared.start(n)),
                Some(first),
                "a start node translates back"
            );
            let steps = chain[1..]
                .iter()
                .map(|&i| {
                    let st = &search.states[i as usize];
                    (
                        st.edge.expect("a state after the first has an edge"),
                        vertex_of(&graph.taint_node(&st.node)),
                    )
                })
                .collect();
            self.paths.push(QueryPath {
                start,
                sink: vertex_of(&graph.taint_node(&search.states[t as usize].node)),
                steps,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::facts::{
        CallArgId, FlowVariable, FlowVertex, FormalIndex, FormalType, FunctionId, GlobalId, InsnId,
        Label, PackedInsnSiteId, Path, RETURN_INDEX,
    };
    use crate::models::portcullis::parse::parse_program;
    use crate::query_engine::search::tests::{
        call_arg, field_path, formal, sink, sink_at, source, source_at,
    };
    use crate::query_engine::{QueryFacts, merge_endpoints};
    use ctadl_ir::graph::LazySuccessors;

    fn spec(text: &str) -> QuerySpec {
        let program = parse_program(text).expect("the query parses");
        QuerySpec::from_query(&program.queries[0])
    }

    fn local(name: &str) -> FlowVariable {
        FlowVariable::local(name.into())
    }

    fn with_kind(mut ep: QueryEndpoint, kind: &str) -> QueryEndpoint {
        ep.labels = vec![Label(kind.into())];
        ep
    }

    /// The answer to `text`, checking each path is a walk of the graph.
    fn run(facts: &QueryFacts, text: &str) -> Vec<QueryPath> {
        let graph = CompactGraph::new(facts);
        let paths = answer(&graph, &resolve(&facts.endpoints, &spec(text)));
        for p in &paths {
            assert_walk(&graph, p);
        }
        paths
    }

    /// Checks that `path` is a walk of the graph from its start node, through its steps, to its
    /// sink: each step is an edge out of some node on the previous step's vertex. It has a
    /// step, and when its sink is its start's vertex, one across a call: a `Call` or `Return`
    /// step, or a step between two call-argument variables of one call instruction.
    fn assert_walk(graph: &CompactGraph, path: &QueryPath) {
        assert!(!path.steps.is_empty(), "{path:?} has no step");
        if path.sink == vertex_of(&path.start) {
            let across = path.vertices().zip(&path.steps).any(|(from, (edge, to))| {
                matches!(edge, FlowEdge::Call(_) | FlowEdge::Return(_))
                    || call_of(&from).is_some_and(|c| call_of(to) == Some(c))
            });
            assert!(across, "{path:?} comes back to its start across no call");
        }
        let mut at: Vec<CompactNode> = vec![graph.endpoint_start(&path.start)];
        for (edge, vertex) in &path.steps {
            at = at
                .iter()
                .flat_map(|n| graph.labeled_successors(n))
                .filter(|(n, e)| e == edge && vertex_of(&graph.taint_node(n)) == *vertex)
                .map(|(n, _)| n)
                .collect();
            assert!(!at.is_empty(), "{path:?}: no edge {edge:?} to {vertex:?}");
        }
        let last = path.steps.last().map_or(vertex_of(&path.start), |s| s.1);
        assert_eq!(last, path.sink, "{path:?} does not end at its sink");
    }

    /// Three sources and three sinks in one function, all whole-variable copies:
    ///
    /// ```text
    /// s1 -> t1      s1 -> m -> t2      s2 -> t2      s3      t3
    /// ```
    ///
    /// Sources have kinds A, B, C and sinks X, Y, Z, in that order. The endpoints are merged,
    /// as a run's are.
    fn table_facts() -> QueryFacts {
        let f = FunctionId::new(0);
        let copy = |dst: &str, src: &str| (f, local(dst), Path::empty(), local(src), Path::empty());
        let mut facts = QueryFacts {
            assign: vec![
                copy("t1", "s1"),
                copy("m", "s1"),
                copy("t2", "m"),
                copy("t2", "s2"),
            ],
            paths: vec![(Path::empty(),)],
            endpoints: vec![
                (with_kind(source(0, local("s1"), false), "A"),),
                (with_kind(source(0, local("s2"), false), "B"),),
                (with_kind(source(0, local("s3"), false), "C"),),
                (with_kind(sink(0, local("t1")), "X"),),
                (with_kind(sink(0, local("t2")), "Y"),),
                (with_kind(sink(0, local("t3")), "Z"),),
            ],
            ..Default::default()
        };
        merge_endpoints(&mut facts.endpoints);
        facts
    }

    /// The (source, sink) variable names of each path of [`run`], checking each starts at a
    /// selected start node and ends at a selected sink vertex.
    fn pairs(facts: &QueryFacts, text: &str) -> Vec<(String, String)> {
        let resolved = resolve(&facts.endpoints, &spec(text));
        run(facts, text)
            .iter()
            .map(|p| {
                assert!(resolved.sources.iter().any(|s| s.node == p.start));
                assert!(resolved.sinks.contains(&p.sink));
                (name(&p.start.1), name(&p.sink.1))
            })
            .collect()
    }

    /// The function and call instruction of a call-argument vertex.
    fn call_of(v: &TaintVertex) -> Option<(FunctionId, InsnId)> {
        let arg = CallArgId::try_from(v.1.as_call_arg()?).ok()?;
        Some((v.0, arg.insn_id))
    }

    /// A local's name, or `insn.formal` for a call-argument variable.
    fn name(v: &FlowVariable) -> String {
        match v.as_local() {
            Some(local) => local.to_string(),
            None => {
                let arg = CallArgId::try_from(v.as_call_arg().expect("a local or a call argument"))
                    .expect("a call argument unpacks");
                format!("{}.{}", arg.insn_id.id, arg.formal)
            }
        }
    }

    fn pair(s: &str, t: &str) -> (String, String) {
        (s.to_string(), t.to_string())
    }

    /// An `assign` row `dst.dp = src.sp` in `f`.
    type AssignRow = (FunctionId, FlowVariable, Path, FlowVariable, Path);

    /// Facts of `assign` and `paths`, with `endpoints` merged as a run's are.
    fn facts_with(
        assign: Vec<AssignRow>,
        paths: Vec<(Path,)>,
        endpoints: Vec<QueryEndpoint>,
    ) -> QueryFacts {
        let mut facts = QueryFacts {
            assign,
            paths,
            endpoints: endpoints.into_iter().map(|ep| (ep,)).collect(),
            ..Default::default()
        };
        merge_endpoints(&mut facts.endpoints);
        facts
    }

    #[test]
    fn each_form_answers_its_table() {
        let facts = table_facts();
        let reach: BTreeSet<_> = [pair("s1", "t1"), pair("s1", "t2"), pair("s2", "t2")].into();

        // One path in all, and it is in the table.
        let any_any = pairs(&facts, "query(source -> sink);");
        assert_eq!(any_any.len(), 1, "{any_any:?}");
        assert!(reach.contains(&any_any[0]));

        // One path from each source that reaches a sink: s1 and s2, not s3.
        let each_any = pairs(&facts, "query(each source -> sink);");
        let starts: Vec<&str> = each_any.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(starts, ["s1", "s2"], "{each_any:?}");
        assert!(each_any.iter().all(|p| reach.contains(p)), "{each_any:?}");

        // One path to each sink a source reaches: t1 and t2, not t3.
        let any_each = pairs(&facts, "query(source -> each sink);");
        let sinks: BTreeSet<&str> = any_each.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(sinks, ["t1", "t2"].into(), "{any_each:?}");
        assert_eq!(any_each.len(), 2, "{any_each:?}");
        assert!(any_each.iter().all(|p| reach.contains(p)), "{any_each:?}");

        // One path for each pair with a path: the table itself.
        let each_each = pairs(&facts, "query(each source -> each sink);");
        assert_eq!(each_each.len(), reach.len(), "{each_each:?}");
        assert_eq!(each_each.into_iter().collect::<BTreeSet<_>>(), reach);
    }

    #[test]
    fn a_side_selects_by_kind() {
        let mut facts = table_facts();
        assert_eq!(
            pairs(&facts, r#"query(each source(kind = "A") -> each sink);"#),
            [pair("s1", "t1"), pair("s1", "t2")]
        );
        assert_eq!(
            pairs(&facts, r#"query(each source(kind != "A") -> each sink);"#),
            [pair("s2", "t2")]
        );
        assert_eq!(
            pairs(
                &facts,
                r#"query(each source -> each sink(kind in {"X", "Z"}));"#
            ),
            [pair("s1", "t1")]
        );
        assert_eq!(
            pairs(
                &facts,
                r#"query(each source(kind in {"B", "C"}) -> each sink(kind = "X"));"#
            ),
            []
        );

        // Another source on s1, of another kind, is merged into the first: the selected start
        // node has one source, with both kinds. A saturating source on the same vertex is
        // another source, and is not merged.
        facts
            .endpoints
            .push((with_kind(source(0, local("s1"), false), "D"),));
        facts
            .endpoints
            .push((with_kind(source(0, local("s1"), true), "E"),));
        merge_endpoints(&mut facts.endpoints);
        let resolved = resolve(
            &facts.endpoints,
            &spec(r#"query(source(kind = "A") -> sink);"#),
        );
        assert_eq!(resolved.sources.len(), 1);
        assert_eq!(resolved.sources[0].endpoints.len(), 1);
        let kinds: Vec<&str> = resolved.sources[0].endpoints[0]
            .labels
            .iter()
            .map(|l| &*l.0)
            .collect();
        assert_eq!(kinds, ["A", "D"]);
        assert_eq!(resolved.sources[0].node.3, TaintLevel::Plain);

        // One of its kinds satisfying every constraint is enough.
        let plain_s1 = resolved.sources[0].node;
        for text in [
            r#"query(source(kind = "D") -> sink);"#,
            r#"query(source(kind != "A") -> sink);"#,
        ] {
            let resolved = resolve(&facts.endpoints, &spec(text));
            assert!(
                resolved.sources.iter().any(|s| s.node == plain_s1),
                "{text}"
            );
        }

        // A source with no kind is selected by a bare side and by no side with a constraint,
        // `!=` included.
        let mut unlabelled = source(0, local("s4"), false);
        unlabelled.labels.clear();
        facts.endpoints.push((unlabelled,));
        merge_endpoints(&mut facts.endpoints);
        let selects_s4 = |text: &str| {
            resolve(&facts.endpoints, &spec(text))
                .sources
                .iter()
                .any(|s| s.node.1 == local("s4"))
        };
        assert!(selects_s4("query(source -> sink);"));
        for text in [
            r#"query(source(kind = "A") -> sink);"#,
            r#"query(source(kind != "A") -> sink);"#,
            r#"query(source(kind in {"A"}) -> sink);"#,
        ] {
            assert!(!selects_s4(text), "{text}");
        }
    }

    /// The facts of `saturating_source_reaches_offset_read`, with a plain and a saturating
    /// source on the same base: only the saturating one reaches the sink through the field read.
    #[test]
    fn a_plain_and_a_saturating_source_are_two_sources() {
        let f = 0u32;
        let base = local("base");
        let dst = local("dst");
        let q = field_path("field");
        let facts = QueryFacts {
            assign: vec![(FunctionId::new(f), dst, Path::empty(), base, q)],
            paths: vec![(q,), (Path::empty(),)],
            endpoints: vec![
                (source(f, base, false),),
                (source(f, base, true),),
                (sink(f, dst),),
            ],
            ..Default::default()
        };
        let resolved = resolve(&facts.endpoints, &spec("query(each source -> each sink);"));
        assert_eq!(resolved.sources.len(), 2);
        assert!(resolved.sources.iter().all(|s| s.endpoints.len() == 1));

        for text in [
            "query(each source -> each sink);",
            "query(each source -> sink);",
            "query(source -> sink);",
        ] {
            let paths = run(&facts, text);
            assert_eq!(paths.len(), 1, "{text}: {paths:?}");
            assert_eq!(paths[0].start.3, TaintLevel::Saturating, "{text}");
            assert_eq!(paths[0].sink, (FunctionId::new(f), dst, Path::empty()));
        }
    }

    /// A source on a sink's vertex reaches that sink only by a route back to it across a call:
    /// a `Call` or `Return` edge, or a summary edge. No edge, the `#value` round trip, a copy at
    /// the empty path and a loop through a global are no path. There is one search under
    /// an `any` source side, one per source under an `each` one.
    #[test]
    fn a_source_on_a_sink_vertex_reaches_it_only_across_a_call() {
        /// The four forms, in the order a row lists its answers.
        const FORMS: [&str; 4] = [
            "query(source -> sink);",
            "query(each source -> sink);",
            "query(source -> each sink);",
            "query(each source -> each sink);",
        ];
        let (f, caller, callee) = (FunctionId::new(0), FunctionId::new(1), FunctionId::new(2));
        let e = Path::empty();
        let (a, b, c, v) = (local("a"), local("b"), local("c"), local("v"));
        let g = FlowVariable::global(GlobalId::new("g"));
        let value = Path::from_accesses([ctadl_ir::cir::PathSegment::Value]);
        let field_f = field_path("f");
        let facts = facts_with;
        let both = |func: u32, var: FlowVariable| [source(func, var, false), sink(func, var)];
        // The summary loop: `v` into an argument of the call at 10, copied by its summary into
        // another argument, and back into `v`. No `call` row.
        let summary_loop = vec![
            (f, call_arg(10, 0), e, v, e),
            (f, call_arg(10, 1), e, call_arg(10, 0), e),
            (f, v, e, call_arg(10, 1), e),
        ];
        let both_levels = |var| vec![source(0, var, false), source(0, var, true), sink(0, var)];
        let mut entered = call_facts(FormalType::Shared, both(1, v).into());
        entered.assign = vec![
            (caller, actual(1), e, v, e),
            (callee, g, e, formal(0), e),
            (caller, v, e, g, e),
        ];
        merge_endpoints(&mut entered.endpoints);

        // The `#value` round trip is in the graph: the source on `b` steps to `b.#value`, which
        // steps back to the sink on `b`.
        let value_trip = facts(vec![], vec![(e,), (value,)], both(0, b).into());
        let graph = CompactGraph::new(&value_trip);
        let start = graph.endpoint_start(&start_node(&source(0, b, false)));
        assert!(graph.labeled_successors(&start).iter().any(|(n, _)| {
            n.path() == value
                && graph
                    .labeled_successors(n)
                    .iter()
                    .any(|(m, _)| compact_vertex(m) == compact_vertex(&start))
        }));

        type Pairs = &'static [(&'static str, &'static str)];
        let vv: Pairs = &[("v", "v")];
        let rows: Vec<(&str, QueryFacts, usize, [Pairs; 4])> = vec![
            (
                // The copy `b = a` goes one way at the empty path, so nothing leads from `b` back
                // to it; `a` reaches `b` from elsewhere.
                "a copy into a shared vertex",
                facts(
                    vec![(f, b, e, a, e)],
                    vec![(e,)],
                    vec![
                        source(0, a, false),
                        source(0, b, false),
                        source(0, c, false),
                        sink(0, b),
                        sink(0, c),
                    ],
                ),
                2,
                [&[("a", "b")]; 4],
            ),
            (
                "the #value round trip",
                facts(vec![], vec![(e,), (value,)], both(0, b).into()),
                1,
                [&[]; 4],
            ),
            ("a loop through an entered callee", entered, 1, [vv; 4]),
            (
                "a loop through a summary edge",
                facts(summary_loop.clone(), vec![(e,)], both(0, v).into()),
                1,
                [vv; 4],
            ),
            (
                // A value taint does not hop back along the summary's copy.
                "a value on a summary's copy",
                facts(
                    vec![(f, call_arg(10, 1), e, call_arg(10, 0), e)],
                    vec![(e,)],
                    both(0, call_arg(10, 1)).into(),
                ),
                1,
                [&[]; 4],
            ),
            (
                // A field taint hops back to the argument the summary copies, and the copy
                // carries it forward again.
                "the field round trip across a summary",
                facts(
                    vec![(f, call_arg(10, 1), e, call_arg(10, 0), e)],
                    vec![(e,), (field_f,)],
                    vec![
                        source_at(0, call_arg(10, 1), field_f),
                        sink_at(0, call_arg(10, 1), field_f),
                    ],
                ),
                1,
                [&[("10.1", "10.1")]; 4],
            ),
            (
                "a plain and a saturating source on a summary loop",
                facts(summary_loop, vec![(e,)], both_levels(v)),
                1,
                [vv, &[("v", "v"), ("v", "v")], vv, &[("v", "v"), ("v", "v")]],
            ),
            (
                "a plain and a saturating source on the #value round trip",
                facts(vec![], vec![(e,), (value,)], both_levels(b)),
                1,
                [&[]; 4],
            ),
            (
                // `b` reaches `c` by the copy; neither reaches itself, and `c` does not reach
                // `b`, since the copy goes one way.
                "two shared vertices and a copy",
                facts(
                    vec![(f, c, e, b, e)],
                    vec![(e,)],
                    [both(0, b), both(0, c)].concat(),
                ),
                2,
                [&[("b", "c")]; 4],
            ),
            (
                // The load into `w` shows the global is crossed.
                "a loop through a global",
                facts(
                    vec![(f, g, e, v, e), (f, v, e, g, e), (f, local("w"), e, g, e)],
                    vec![(e,)],
                    [both(0, v).as_slice(), &[sink(0, local("w"))]].concat(),
                ),
                1,
                [&[("v", "w")]; 4],
            ),
        ];
        for (what, facts, shared, expected) in rows {
            for (text, expected) in FORMS.into_iter().zip(expected) {
                let expected: Vec<(String, String)> =
                    expected.iter().map(|(s, t)| pair(s, t)).collect();
                assert_eq!(pairs(&facts, text), expected, "{what}: {text}");

                let resolved = resolve(&facts.endpoints, &spec(text));
                let mut stats = AnswerStats::default();
                let paths = answer_counted(&CompactGraph::new(&facts), &resolved, &mut stats);
                let searches = if resolved.each_source {
                    resolved.sources.len()
                } else {
                    1
                };
                assert_eq!(stats.searches, searches, "{what}: {text}");
                assert_eq!(stats.shared_vertices, shared, "{what}: {text}");
                // One path per pair: two paths with the same names start at the two levels.
                for (i, p) in paths.iter().enumerate() {
                    assert!(
                        paths[..i]
                            .iter()
                            .all(|q| (q.start, q.sink) != (p.start, p.sink)),
                        "{what}: {text}: {paths:?}"
                    );
                }
            }
        }
    }

    /// A call's write to its argument's whole value, by a `Return` from a shared formal or by a
    /// summary step, at the empty path or at `#value`, reaches a copy of the actual made before
    /// the call: it hops back along the copy. It reaches the field the actual was loaded from
    /// too, back along the load. Nothing else at a value path does: not a write through a
    /// `SharedFields` formal, a store to `v.#value`, a call's return value, or a source at a
    /// value path of a loaded variable. Nor does a field taint that arrived by a copy go back
    /// along a load.
    #[test]
    fn a_whole_write_reaches_a_copy_made_before_the_call() {
        let (caller, callee) = (FunctionId::new(1), FunctionId::new(2));
        let e = Path::empty();
        let value = Path::from_accesses([ctadl_ir::cir::PathSegment::Value]);
        let (a, o, r, s, v, x, y) = (
            local("a"),
            local("o"),
            local("r"),
            local("s"),
            local("v"),
            local("x"),
            local("y"),
        );
        let (f, g) = (field_path("f"), field_path("g"));
        let (f_value, f_g) = (f.concat(&value), f.concat(&g));
        let ret = call_arg(10, RETURN_INDEX);
        // In the caller, `x = y` and `x` passed as the argument the call writes; a sink on `y`.
        let returned = |ty, written: Path| {
            let mut facts = call_facts(ty, vec![source(2, s, false), sink(1, y)]);
            facts.assign = vec![
                (caller, x, e, y, e),
                (caller, actual(1), e, x, e),
                (callee, formal(0), written, s, e),
            ];
            facts.paths.push((value,));
            merge_endpoints(&mut facts.endpoints);
            facts
        };
        let summarized = |written: Path| {
            facts_with(
                vec![
                    (caller, x, e, y, e),
                    (caller, call_arg(10, 0), e, x, e),
                    (caller, call_arg(10, 1), e, a, e),
                    (caller, call_arg(10, 0), written, call_arg(10, 1), e),
                ],
                vec![(e,), (value,)],
                vec![source(1, a, false), sink(1, y)],
            )
        };
        // The same, with the actual loaded `x = o.f` in place of the copy, and a sink on
        // `o.(f·at)`, the one path under `o` that is materialized.
        let loaded = |mut facts: QueryFacts, at: &Path| {
            let f_at = f.concat(at);
            facts.assign[0] = (caller, x, e, o, f);
            facts.paths.push((f_at,));
            facts.endpoints.retain(|(ep,)| ep.vertex.0 != y);
            facts.endpoints.push((sink_at(1, o, f_at),));
            merge_endpoints(&mut facts.endpoints);
            facts
        };

        type Pairs = &'static [(&'static str, &'static str)];
        let rows: Vec<(&str, QueryFacts, Pairs)> = vec![
            (
                "a return at the empty path",
                returned(FormalType::Shared, e),
                &[("s", "y")],
            ),
            (
                "a return at #value",
                returned(FormalType::Shared, value),
                &[("s", "y")],
            ),
            (
                "a summary step at the empty path",
                summarized(e),
                &[("a", "y")],
            ),
            ("a summary step at #value", summarized(value), &[("a", "y")]),
            (
                "a return through a SharedFields formal",
                returned(FormalType::SharedFields, e),
                &[],
            ),
            (
                "a store to #value",
                facts_with(
                    vec![(caller, v, value, s, e), (caller, v, e, y, e)],
                    vec![(e,), (value,)],
                    vec![source(1, s, false), sink(1, v), sink(1, y)],
                ),
                &[("s", "v")],
            ),
            (
                "a return value",
                facts_with(
                    vec![
                        (caller, call_arg(10, 1), e, a, e),
                        (caller, ret, e, call_arg(10, 1), e),
                        (caller, r, e, ret, e),
                        (caller, r, e, y, e),
                    ],
                    vec![(e,), (value,)],
                    vec![source(1, a, false), sink(1, r), sink(1, y)],
                ),
                &[("a", "r")],
            ),
            (
                "a return at the empty path into a loaded field",
                loaded(returned(FormalType::Shared, e), &e),
                &[("s", "o")],
            ),
            (
                "a summary step at #value into a loaded field",
                loaded(summarized(value), &value),
                &[("a", "o")],
            ),
            (
                "a source at #value of a loaded variable",
                facts_with(
                    vec![(caller, x, e, o, f)],
                    vec![(e,), (value,), (f,), (f_value,)],
                    vec![source_at(1, x, value), sink_at(1, o, f_value)],
                ),
                &[],
            ),
            (
                "a field taint through a phi of a load and a copy",
                facts_with(
                    vec![(caller, x, e, o, f), (caller, x, e, y, e)],
                    vec![(e,), (g,), (f,), (f_g,)],
                    vec![source_at(1, y, g), sink_at(1, o, f_g)],
                ),
                &[],
            ),
        ];
        for (what, facts, expected) in rows {
            let expected: Vec<(String, String)> =
                expected.iter().map(|(s, t)| pair(s, t)).collect();
            assert_eq!(
                pairs(&facts, "query(each source -> each sink);"),
                expected,
                "{what}"
            );
        }
    }

    #[test]
    fn the_answer_does_not_depend_on_endpoint_order() {
        let facts = table_facts();
        let mut reversed = facts.clone();
        reversed.endpoints.reverse();
        for text in [
            "query(source -> sink);",
            "query(each source -> sink);",
            "query(source -> each sink);",
            "query(each source -> each sink);",
        ] {
            assert_eq!(run(&facts, text), run(&reversed, text), "{text}");
        }
        // With s1 first, the one path of `any -> any` is s1's direct edge, not s2's.
        let one = run(&reversed, "query(source -> sink);");
        assert_eq!(one[0].start.1, local("s1"));
        assert_eq!(one[0].sink.1, local("t1"));
    }

    /// Function 1 calls function 2 at sites 1 and 2, passing `formal(0)` of function 2, of type
    /// `ty`: when it is `Shared`, all of it flows back out to every caller.
    fn call_facts(ty: FormalType, endpoints: Vec<QueryEndpoint>) -> QueryFacts {
        let callee = FunctionId::new(2);
        QueryFacts {
            formal_param: vec![(callee, formal(0), ty)],
            call: vec![(site(1), callee), (site(2), callee)],
            paths: vec![(Path::empty(),)],
            endpoints: endpoints.into_iter().map(|ep| (ep,)).collect(),
            ..Default::default()
        }
    }

    fn site(insn: u64) -> PackedInsnSiteId {
        PackedInsnSiteId::try_from_parts(FunctionId::new(1), InsnId::new(insn)).unwrap()
    }

    /// The actual passed for `formal(0)` at call site `insn` of function 1.
    fn actual(insn: u64) -> FlowVariable {
        FlowVariable::call_actual(InsnId::new(insn), FormalIndex::new(0))
    }

    fn on(func: u32, var: FlowVariable, dir: TaintDirection) -> QueryEndpoint {
        QueryEndpoint {
            infunc: FunctionId::new(func),
            vertex: FlowVertex::new(var, Path::empty()),
            labels: vec![Label("X".into())],
            direction: dir,
            call_site: None,
            saturating: false,
        }
    }

    /// Taint that enters a callee through a `Call` edge (moving the search's [`TaintState`] to
    /// `Restricted`) must not then leave by a `Return` edge: that is the unrealizable
    /// call/return mismatch the annotation prunes. The source is the actual of call 1, and the
    /// sink the actual of call 2 of the same callee, reachable only by entering through one
    /// call and returning through the other.
    #[test]
    fn taint_state_blocks_unrealizable_call_return() {
        let facts = call_facts(
            FormalType::Shared,
            vec![
                on(1, actual(1), TaintDirection::Forward),
                on(1, actual(2), TaintDirection::Backward),
            ],
        );
        for text in ["query(source -> sink);", "query(each source -> each sink);"] {
            let paths = run(&facts, text);
            assert!(
                paths.is_empty(),
                "{text}: call/return mismatch must not surface as a realizable path: {paths:?}"
            );
        }
    }

    /// The realizable counterpart: the source flows through a `Call` into the callee, where
    /// the sink is.
    #[test]
    fn finds_realizable_path_through_call() {
        let facts = call_facts(
            FormalType::Shared,
            vec![
                on(1, actual(1), TaintDirection::Forward),
                on(2, formal(0), TaintDirection::Backward),
            ],
        );
        let paths = run(&facts, "query(each source -> each sink);");
        let callee_formal = (FunctionId::new(2), formal(0), Path::empty());
        assert_eq!(
            paths,
            [QueryPath {
                start: (
                    FunctionId::new(1),
                    actual(1),
                    Path::empty(),
                    TaintLevel::Plain,
                    ObjectScope::All
                ),
                sink: callee_formal,
                steps: vec![(FlowEdge::Call(site(1)), callee_formal)],
            }]
        );
    }

    /// A `Return` taken while still `Free` (the search has not descended through a `Call`) is
    /// realizable: a flow out of a callee may reach any caller.
    #[test]
    fn finds_realizable_return_path() {
        let facts = call_facts(
            FormalType::Shared,
            vec![
                on(2, formal(0), TaintDirection::Forward),
                on(1, actual(1), TaintDirection::Backward),
            ],
        );
        let paths = run(&facts, "query(each source -> each sink);");
        let returned_to = (FunctionId::new(1), actual(1), Path::empty());
        assert_eq!(
            paths,
            [QueryPath {
                start: (
                    FunctionId::new(2),
                    formal(0),
                    Path::empty(),
                    TaintLevel::Plain,
                    ObjectScope::All
                ),
                sink: returned_to,
                steps: vec![(FlowEdge::Return(site(1)), returned_to)],
            }]
        );
    }
}
