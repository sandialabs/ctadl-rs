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

Each search runs in sweep order, the blocks being functions. A path is the parent chain of the
first state the search discovers at a target vertex: a valid path from its start set, not
necessarily a shortest one. Searches share nothing: each search's states are dropped before the
next one starts, and only the paths found are kept.
*/

use std::cmp::Ordering;
use std::hash::BuildHasherDefault;

use rustc_hash::FxHasher;

use ctadl_ir::graph::Visit;
use ctadl_ir::graph::sweep::SweepScratch;

use super::QueryEndpoint;
use super::compact::{CompactGraph, CompactNode, VarId};
use super::search::{ObjectScope, TaintNode, TaintVertex};
use crate::facts::{FlowEdge, Path, TaintDirection, TaintLevel};
use crate::graphviz::index_vertex_cmp;
use crate::models::portcullis::QuerySpec;

type HashSet<T> = hashbrown::HashSet<T, BuildHasherDefault<FxHasher>>;

/// One path of an answer: from a start node to a target vertex, through `steps`, each the edge
/// taken and the vertex it reaches. `steps` is never empty, and the sink is not the start's
/// vertex: a source on a sink's vertex is not a path to that sink, by any route.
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
    pub each_source: bool,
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
    let starts: Vec<CompactNode> = query
        .sources
        .iter()
        .map(|s| graph.endpoint_start(&s.node))
        .collect();
    let sinks: Vec<CompactVertex> = query
        .sinks
        .iter()
        .map(|t| graph.endpoint_vertex(t))
        .collect();
    let targets: HashSet<CompactVertex> = sinks.iter().copied().collect();
    let without = |vertex: &CompactVertex| -> HashSet<CompactVertex> {
        targets.iter().filter(|t| *t != vertex).copied().collect()
    };
    if query.each_source {
        for start in &starts {
            let own = compact_vertex(start);
            if targets.contains(&own) {
                searches.search_some(&[*start], &without(&own), query.each_sink);
            } else {
                searches.search(&[*start], &targets, query.each_sink);
            }
        }
    } else {
        // The sinks on a source's vertex are searched one by one, each from the other sources,
        // since one search keeps one way into a state and that way may start on the sink.
        let start_vertices: HashSet<CompactVertex> = starts.iter().map(compact_vertex).collect();
        let (shared, apart): (Vec<CompactVertex>, Vec<CompactVertex>) =
            sinks.iter().partition(|t| start_vertices.contains(*t));
        let apart: HashSet<CompactVertex> = apart.into_iter().collect();
        searches.search_some(&starts, &apart, query.each_sink);
        for sink in shared {
            if !query.each_sink && !searches.paths.is_empty() {
                break;
            }
            let others: Vec<CompactNode> = starts
                .iter()
                .filter(|n| compact_vertex(n) != sink)
                .copied()
                .collect();
            searches.search_some(&others, &HashSet::from_iter([sink]), false);
        }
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
    /// [`search`](Self::search), or nothing when there is no start or no target.
    fn search_some(
        &mut self,
        starts: &[CompactNode],
        targets: &HashSet<CompactVertex>,
        each_sink: bool,
    ) {
        if !starts.is_empty() && !targets.is_empty() {
            self.search(starts, targets, each_sink);
        }
    }

    /// One search from `starts`, appending its paths: one per target vertex when `each_sink`,
    /// otherwise the first one found. No start is on a target vertex.
    fn search(
        &mut self,
        starts: &[CompactNode],
        targets: &HashSet<CompactVertex>,
        each_sink: bool,
    ) {
        debug_assert!(
            starts.iter().all(|n| !targets.contains(&compact_vertex(n))),
            "a start is on a target vertex"
        );
        let graph = self.graph;
        // A state is a target only on the first visit of its vertex, whatever its level, scope
        // or call/return state, so the targets come back one per vertex.
        let mut seen: HashSet<CompactVertex> = HashSet::default();
        let found = graph.sweep(&mut self.scratch, starts.iter().copied(), |n, _| {
            let vertex = compact_vertex(n);
            let target = targets.contains(&vertex) && seen.insert(vertex);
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
                graph.endpoint_node(&start),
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
        FlowVariable, FlowVertex, FormalIndex, FormalType, FunctionId, InsnId, Label,
        PackedInsnSiteId, Path,
    };
    use crate::models::portcullis::parse::parse_program;
    use crate::query_engine::search::tests::{field_path, sink, source};
    use crate::query_engine::{QueryFacts, merge_endpoints};
    use ctadl_ir::graph::LazySuccessors;

    fn spec(text: &str) -> QuerySpec {
        let program = parse_program(text).expect("the query parses");
        QuerySpec::from_query(&program.queries[0])
    }

    fn local(name: &str) -> FlowVariable {
        FlowVariable::local(name.into())
    }

    fn formal(i: i16) -> FlowVariable {
        FlowVariable::formal_index(FormalIndex::new(i))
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
    /// sink: each step is an edge out of some node on the previous step's vertex.
    fn assert_walk(graph: &CompactGraph, path: &QueryPath) {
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

    /// The (source, sink) variable names of each path, checking each is a walk from a selected
    /// start node to a selected sink vertex.
    fn pairs(facts: &QueryFacts, text: &str) -> Vec<(String, String)> {
        let graph = CompactGraph::new(facts);
        let resolved = resolve(&facts.endpoints, &spec(text));
        let paths = answer(&graph, &resolved);
        paths
            .iter()
            .map(|p| {
                assert_walk(&graph, p);
                assert!(resolved.sources.iter().any(|s| s.node == p.start));
                assert!(resolved.sinks.contains(&p.sink));
                (name(&p.start.1), name(&p.sink.1))
            })
            .collect()
    }

    fn name(v: &FlowVariable) -> String {
        v.as_local().expect("a local").to_string()
    }

    fn pair(s: &str, t: &str) -> (String, String) {
        (s.to_string(), t.to_string())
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

    /// A vertex that is both a source and a sink is no path, not even through `a`, which the
    /// copy into `b` makes its alias; a flow that arrives at it from another source is one, also
    /// when the query has one search for all its sources.
    #[test]
    fn a_source_on_a_sink_vertex_is_not_a_path() {
        let f = FunctionId::new(0);
        let facts = QueryFacts {
            assign: vec![(f, local("b"), Path::empty(), local("a"), Path::empty())],
            paths: vec![(Path::empty(),)],
            endpoints: vec![
                (source(0, local("a"), false),),
                (source(0, local("b"), false),),
                (source(0, local("c"), false),),
                (sink(0, local("b")),),
                (sink(0, local("c")),),
            ],
            ..Default::default()
        };
        for text in [
            "query(source -> sink);",
            "query(each source -> sink);",
            "query(source -> each sink);",
            "query(each source -> each sink);",
        ] {
            assert_eq!(pairs(&facts, text), [pair("a", "b")], "{text}");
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

    /// Function 1 calls function 2 at sites 1 and 2, passing `formal(0)` of function 2, which
    /// is shared and so flows back out to every caller.
    fn call_facts(endpoints: Vec<QueryEndpoint>) -> QueryFacts {
        let callee = FunctionId::new(2);
        QueryFacts {
            formal_param: vec![(callee, formal(0), FormalType::Shared)],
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
        let facts = call_facts(vec![
            on(1, actual(1), TaintDirection::Forward),
            on(1, actual(2), TaintDirection::Backward),
        ]);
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
        let facts = call_facts(vec![
            on(1, actual(1), TaintDirection::Forward),
            on(2, formal(0), TaintDirection::Backward),
        ]);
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
        let facts = call_facts(vec![
            on(2, formal(0), TaintDirection::Forward),
            on(1, actual(1), TaintDirection::Backward),
        ]);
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
