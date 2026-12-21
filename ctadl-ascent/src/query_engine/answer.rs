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

A selected wildcard sink makes every strict extension of its port a target vertex too ([`Sinks`],
"Wildcard sinks" in [`super::compact`]); those are not known up front, so an `each sink` search
with one runs until nothing is left.

A query that names `absorbing` has absorptions for targets instead of sinks ([`Targets`]): a
state on a variable with absorptions, at any access path, is a target when it reaches an
absorption the search has not, and its path is reported once per absorption it reaches. An
`each absorbing` search runs until nothing is left, and counts, per absorption, the call sites
whose argument it reaches.

Each search runs in sweep order, the blocks being functions, from its start nodes to every
target vertex. A path is the parent chain of the first state the search discovers on a target
vertex that is a target there: a valid path from its start set, not necessarily a shortest
one. Searches share nothing: each search's states are dropped before the next one starts, and
only the paths found are kept.

Every path has a step: one across a call (a `Call` or `Return` edge, or a step from one argument
of a call to another, the call's effect by a summary or a model), a global step (a function's
read or write of a global, or a flow between two globals), or one onto a sink on another vertex
than its source's. So a source on a sink's vertex reaches that sink only by a route back to it
across a call or through a global step. The step from an endpoint's own key to its homed key is
none, nor is a move back along a row, the field-alias back-flow or the object hop. A search
recognizes such a route by the origin of its states (see [`SharedVertices`]): a start on a
shared vertex, one with a selected source and a selected sink on it, begins with that vertex as
its origin, and the first step across a call or global step clears it. A state on its origin's
vertex is home, no target, and the search goes on from it as from any state. For absorptions a
start is shared when its variable has absorptions, and a state is home on any vertex of its
origin's variable.
*/

use std::cmp::Ordering;
use std::hash::BuildHasherDefault;

use rustc_hash::FxHasher;

use ctadl_ir::graph::sweep::SweepScratch;
use ctadl_ir::graph::{LazyAnnotation, Visit};

use super::QueryEndpoint;
use super::compact::{
    Absorption, CompactGraph, CompactNode, CondGraph, SharedVertices, StepLabel, TaintGraph, VarId,
    cond_state_key, ends_in_value, taint_state_key,
};
use super::search::{HashMap, ObjectScope, TaintNode, TaintVertex};
use crate::facts::{FlowEdge, FormalIndex, FunctionId, Path, TaintDirection, TaintLevel};
use crate::graphviz::index_vertex_cmp;
use crate::models::portcullis::QuerySpec;
use crate::models::portcullis::ast::Target;

type HashSet<T> = hashbrown::HashSet<T, BuildHasherDefault<FxHasher>>;

/// One path of an answer: from a start node to a target vertex, through `steps`, each the edge
/// taken and the vertex it reaches. When the sink is the start's vertex, some step goes across a
/// call. A flow path to a sink has at least one step; one to an absorption keeps none, only their
/// number ([`Absorbed::length`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryPath {
    pub start: TaintNode,
    pub sink: TaintVertex,
    pub steps: Vec<(FlowEdge, TaintVertex)>,
    /// The absorption the flow path ends at, for an absorbing query: `sink` is then the absorbing
    /// vertex reached, and no sink endpoint is on it. `None` for a flow path to a sink.
    pub absorbed: Option<Absorbed>,
}

/// An absorption a flow path ends at: argument `argument` of the bodiless callee `callee`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Absorbed {
    pub callee: FunctionId,
    pub argument: FormalIndex,
    /// Under `each absorbing`, the number of calls to `callee` whose argument `argument` the
    /// flow path's search reaches; `None` under `any absorbing`.
    pub call_sites: Option<u32>,
    /// The number of steps of the flow path, the edges it takes from its start to its sink, at
    /// least one: those of the first walk the search found to this absorption, which need not be
    /// the shortest. Under `each absorbing` that walk ends at the first of the call sites reached.
    pub length: u32,
}

impl QueryPath {
    /// The vertices the flow path keeps, from its start to its sink: one more than its steps. A
    /// flow path to an absorption keeps only its start.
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
    /// The shared vertices of the query: those with a selected source and a selected sink, or
    /// for an absorbing query the variables with a selected source and absorptions.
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
    /// `each sink`, or `each absorbing`: a search keeps a flow path to each sink, or absorption, it
    /// reaches. Otherwise it stops at the first.
    pub each_sink: bool,
    /// The query names `absorbing`: its targets are absorptions, and it selects no sink.
    pub absorbing: bool,
    /// The distinct start nodes of the selected source endpoints, in content order.
    pub sources: Vec<QuerySource>,
    /// The distinct vertices of the selected sink endpoints, in content order; none when
    /// `absorbing`.
    pub sinks: Vec<TaintVertex>,
    /// The distinct ports of the selected wildcard sinks, in content order: each also in
    /// `sinks`, and so none when `absorbing`.
    pub wildcard_ports: Vec<TaintVertex>,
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

/// Resolves `spec` against the matched `endpoints`, from model files and imports alike, and
/// `wildcard_sinks`, those of them that are wildcard sinks. A query that names `absorbing`
/// selects no sink.
pub(crate) fn resolve(
    endpoints: &[(QueryEndpoint,)],
    wildcard_sinks: &[(QueryEndpoint,)],
    spec: &QuerySpec,
) -> ResolvedQuery {
    let absorbing = spec.target == Target::Absorbing;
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
                if !absorbing && spec.sink.selects(&ep.labels) {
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

    let mut wildcard_ports: Vec<TaintVertex> = wildcard_sinks
        .iter()
        .filter(|(ep,)| !absorbing && spec.sink.selects(&ep.labels))
        .map(|(ep,)| (ep.infunc, ep.vertex.0, ep.vertex.1))
        .collect();
    wildcard_ports.sort_unstable_by(index_vertex_cmp);
    wildcard_ports.dedup();

    ResolvedQuery {
        each_source: spec.source.each,
        each_sink: spec.sink.each,
        absorbing,
        sources,
        sinks,
        wildcard_ports,
    }
}

/// The targets of a query's searches: sinks, or for a query that names `absorbing`, the
/// absorptions of the graph's variables ([`CompactGraph::absorptions`]).
pub(crate) enum Targets {
    Sinks(Sinks),
    Absorptions,
}

impl Targets {
    pub(crate) fn new(graph: &CompactGraph, query: &ResolvedQuery) -> Self {
        if query.absorbing {
            Targets::Absorptions
        } else {
            Targets::Sinks(Sinks::new(graph, query))
        }
    }
}

/// The sink targets of a query's searches: its sink vertices, and every extension of a selected
/// wildcard sink's port (see "Wildcard sinks" in [`super::compact`]).
pub(crate) struct Sinks {
    vertices: HashSet<CompactVertex>,
    /// The selected wildcard sinks' port access paths, by variable.
    ports: HashMap<VarId, Vec<Path>>,
}

impl Sinks {
    pub(crate) fn new(graph: &CompactGraph, query: &ResolvedQuery) -> Self {
        let mut ports: HashMap<VarId, Vec<Path>> = HashMap::default();
        for port in &query.wildcard_ports {
            let (var, path) = graph.endpoint_vertex(port);
            ports.entry(var).or_default().push(path);
        }
        Sinks {
            vertices: query
                .sinks
                .iter()
                .map(|t| graph.endpoint_vertex(t))
                .collect(),
            ports,
        }
    }

    /// Whether `vertex` is a target: a sink vertex, or a strict extension of a selected
    /// wildcard sink's port that does not end in `#value`.
    pub(crate) fn contains(&self, vertex: &CompactVertex) -> bool {
        let (var, p) = vertex;
        self.vertices.contains(vertex)
            || self.ports.get(var).is_some_and(|qs| {
                qs.iter().any(|q| p != q && p.is_extension_of(q)) && !ends_in_value(p)
            })
    }

    /// Whether a search that has reached `reached` target vertices has reached them all: never
    /// with a wildcard sink, whose extensions are not known up front.
    fn all_reached(&self, reached: usize) -> bool {
        self.ports.is_empty() && reached == self.vertices.len()
    }
}

/// The answer to `query` over `graph`, sorted by content: by start node, then sink vertex, then
/// absorption.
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
    let no_target = if query.absorbing {
        !graph.has_any_absorption()
    } else {
        query.sinks.is_empty()
    };
    if query.sources.is_empty() || no_target {
        return searches.paths;
    }
    // The start nodes and targets in the graph's terms, translated once.
    let targets = Targets::new(graph, query);
    let starts: Vec<CompactNode> = query
        .sources
        .iter()
        .map(|s| graph.endpoint_start(&s.node))
        .collect();
    let shared = match &targets {
        Targets::Sinks(sinks) => SharedVertices::new(&starts, |v| sinks.contains(v)),
        Targets::Absorptions => SharedVertices::by_variable(&starts, |v| graph.has_absorptions(v)),
    };
    searches.stats.shared_vertices += shared.len();
    let starts: Vec<CompactNode> = starts.into_iter().map(|n| shared.start(n)).collect();
    // The searches of the query, on graph `g` with states annotated by `A`, keyed by `key`.
    fn run<G, A, K>(
        searches: &mut Searches<'_>,
        g: &G,
        query: &ResolvedQuery,
        starts: &[CompactNode],
        targets: &Targets,
        shared: &SharedVertices,
        key: impl Fn(&CompactNode, &A) -> K + Copy,
    ) where
        G: TaintGraph,
        A: LazyAnnotation<G>,
        K: Eq + std::hash::Hash,
    {
        if query.each_source {
            for start in starts {
                searches.search(
                    g,
                    std::slice::from_ref(start),
                    targets,
                    shared,
                    query.each_sink,
                    key,
                );
            }
        } else {
            searches.search(g, starts, targets, shared, query.each_sink, key);
        }
    }
    // An index with no conditional edge or call is searched as one without conditions (D7 of
    // the design): the same states, keys and memory.
    if graph.has_conditions() {
        let cond = CondGraph::new(graph);
        run(
            &mut searches,
            &cond,
            query,
            &starts,
            &targets,
            &shared,
            cond_state_key,
        );
        let (contexts, transitions) = cond.counts();
        log::debug!("QUERY_CONTEXTS contexts={contexts} transitions={transitions}");
    } else {
        run(
            &mut searches,
            graph,
            query,
            &starts,
            &targets,
            &shared,
            taint_state_key,
        );
    }
    let mut paths = searches.paths;
    let absorption = |p: &QueryPath| p.absorbed.map(|a| (a.callee, a.argument));
    paths.sort_by(|a, b| {
        node_cmp(&a.start, &b.start)
            .then_with(|| index_vertex_cmp(&a.sink, &b.sink))
            .then_with(|| absorption(a).cmp(&absorption(b)))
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

/// What one absorbing search has reached, dropped with it.
struct Reached {
    /// The variables with absorptions a state that is not home is on.
    vars: HashSet<VarId>,
    /// Each absorption reached, with, under `each absorbing`, the number of its call sites
    /// reached: of the variables in `vars` that have it, each one call site's argument.
    call_sites: HashMap<Absorption, u32>,
    /// The absorptions each target reached first, in the order of the search's targets: the
    /// `i`th target's are `added[offsets[i]..offsets[i + 1]]`.
    added: Vec<Absorption>,
    offsets: Vec<u32>,
}

impl Reached {
    fn new() -> Self {
        Reached {
            vars: HashSet::default(),
            call_sites: HashMap::default(),
            added: Vec::new(),
            offsets: vec![0],
        }
    }

    /// Visits `n`, and returns whether it is a target: a state that is not home, the first such
    /// on its variable, and on a variable with an absorption the search has not reached. Each
    /// variable's absorptions are walked once.
    fn visit(
        &mut self,
        graph: &CompactGraph,
        shared: &SharedVertices,
        n: &CompactNode,
        each: bool,
    ) -> bool {
        let var = n.var();
        if !graph.has_absorptions(var) || shared.is_home(n) || !self.vars.insert(var) {
            return false;
        }
        let before = self.added.len();
        for &a in graph.absorptions(var) {
            if let Some(count) = self.call_sites.get_mut(&a) {
                if each {
                    *count += 1;
                }
            } else {
                self.call_sites.insert(a, 1);
                self.added.push(a);
            }
        }
        let target = self.added.len() > before;
        if target {
            self.offsets.push(self.added.len() as u32);
        }
        target
    }

    /// The absorptions the `i`th target reached first.
    fn of_target(&self, i: usize) -> &[Absorption] {
        &self.added[self.offsets[i] as usize..self.offsets[i + 1] as usize]
    }
}

impl Searches<'_> {
    /// One search from `starts`, appending its flow paths: one per target vertex, or absorption,
    /// when `each_sink`, otherwise the first one found. A state on a target vertex, or on a
    /// variable with absorptions, is a target unless it is home ([`SharedVertices::is_home`]).
    /// The search runs on `g`, whose compact graph is the answer's, and its states carry an
    /// `A`, whose visited key is `key`.
    fn search<G, A, K>(
        &mut self,
        g: &G,
        starts: &[CompactNode],
        targets: &Targets,
        shared: &SharedVertices,
        each_sink: bool,
        key: impl Fn(&CompactNode, &A) -> K + Copy,
    ) where
        G: TaintGraph,
        A: LazyAnnotation<G>,
        K: Eq + std::hash::Hash,
    {
        let graph = self.graph;
        debug_assert!(std::ptr::eq(g.compact(), graph));
        let any_origin = starts.iter().any(|n| n.origin().is_some());
        let check_origin = |n: &CompactNode| {
            debug_assert!(
                any_origin || n.origin().is_none(),
                "a search whose starts have no origin reaches a state with one"
            );
        };
        let mut reached = Reached::new();
        let found = match targets {
            Targets::Sinks(sinks) => {
                // A state is a target only on the first visit of its vertex that is not home,
                // whatever its level, scope or call/return state, so the targets come back one
                // per vertex. A home state does not count as a visit.
                let mut seen: HashSet<CompactVertex> = HashSet::default();
                g.sweep(&mut self.scratch, starts.iter().copied(), key, |n, _| {
                    check_origin(n);
                    let vertex = compact_vertex(n);
                    let target =
                        sinks.contains(&vertex) && !shared.is_home(n) && seen.insert(vertex);
                    let stop = target && (!each_sink || sinks.all_reached(seen.len()));
                    Visit { target, stop }
                })
            }
            Targets::Absorptions => {
                g.sweep(&mut self.scratch, starts.iter().copied(), key, |n, _| {
                    check_origin(n);
                    let target = reached.visit(graph, shared, n, each_sink);
                    Visit {
                        target,
                        stop: target && !each_sink,
                    }
                })
            }
        };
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
        for (i, &t) in search.targets.iter().enumerate() {
            let chain = search.path_to(t);
            let first = search.states[chain[0] as usize].node;
            let start = graph.taint_node(&first);
            debug_assert!(starts.contains(&first), "a path starts at a start");
            debug_assert_eq!(
                graph.endpoint_node(&start).map(|n| shared.start(n)),
                Some(first),
                "a start node translates back"
            );
            let sink = vertex_of(&graph.taint_node(&search.states[t as usize].node));
            match targets {
                Targets::Sinks(_) => {
                    let steps = chain[1..]
                        .iter()
                        .map(|&i| {
                            let st = &search.states[i as usize];
                            (
                                st.edge.expect("a state after the first has an edge").edge(),
                                vertex_of(&graph.taint_node(&st.node)),
                            )
                        })
                        .collect();
                    self.paths.push(QueryPath {
                        start,
                        sink,
                        steps,
                        absorbed: None,
                    });
                }
                // One flow path per absorption the target reached first, the same walk for each;
                // under `any absorbing`, the first of them only.
                Targets::Absorptions => {
                    let added = reached.of_target(i);
                    let added = if each_sink { added } else { &added[..1] };
                    let length = (chain.len() - 1) as u32;
                    for &(callee, argument) in added {
                        let call_sites = each_sink.then(|| reached.call_sites[&(callee, argument)]);
                        self.paths.push(QueryPath {
                            start,
                            sink,
                            steps: Vec::new(),
                            absorbed: Some(Absorbed {
                                callee,
                                argument,
                                call_sites,
                                length,
                            }),
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::facts::{
        CallArgId, CallTargetObjectKind, CondId, FlowVariable, FlowVertex, FormalIndex, FormalType,
        FunctionId, GLOBAL_FRAME, GlobalId, GuardKind, InsnId, Label, PackedInsnSiteId, Path,
        RETURN_INDEX, schema,
    };
    use crate::models::portcullis::parse::parse_program;
    use crate::query_engine::search::tests::{
        call_arg, field_path, formal, sink, sink_at, source, source_at,
    };
    use crate::query_engine::{QueryFacts, SanitizerSite, merge_endpoints};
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

    /// The answer to `text`, checking each flow path is a walk of the graph, or for an
    /// absorption has the length of one.
    fn run(facts: &QueryFacts, text: &str) -> Vec<QueryPath> {
        let graph = CompactGraph::new(facts);
        let paths = answer(
            &graph,
            &resolve(&facts.endpoints, &facts.wildcard_sinks, &spec(text)),
        );
        for p in &paths {
            match p.absorbed {
                None => assert_walk(&graph, p),
                Some(a) => assert_walk_of_length(&graph, p, a.length),
            }
        }
        paths
    }

    /// Checks that a flow path to an absorption, which keeps no steps, has some walk of the graph
    /// of `length` steps, at least one, from its start node to its sink.
    fn assert_walk_of_length(graph: &CompactGraph, path: &QueryPath, length: u32) {
        assert!(path.steps.is_empty(), "{path:?} keeps its steps");
        assert!(length > 0, "{path:?} has no step");
        let mut at: HashSet<CompactNode> =
            [graph.endpoint_start(&path.start)].into_iter().collect();
        for _ in 0..length {
            at = at
                .iter()
                .flat_map(|n| graph.labeled_successors(n))
                .map(|(n, _)| n)
                .collect();
        }
        assert!(
            at.iter()
                .any(|n| vertex_of(&graph.taint_node(n)) == path.sink),
            "{path:?}: no walk of {length} steps to its sink"
        );
    }

    /// Checks that `path` is a walk of the graph from its start node, through its steps, to its
    /// sink: each step is an edge out of some node on the previous step's vertex. It has a
    /// step, and when its sink is its start's vertex, one across a call or a global step: a
    /// `Call` or `Return` step, a step between two call-argument variables of one call
    /// instruction, a step between a global and a variable that is not one, or a step between
    /// two vertices of the global frame other than an endpoint's step along one variable to an
    /// extension of its access path or back.
    fn assert_walk(graph: &CompactGraph, path: &QueryPath) {
        assert!(!path.steps.is_empty(), "{path:?} has no step");
        if path.sink == vertex_of(&path.start) {
            let across = path.vertices().zip(&path.steps).any(|(from, (edge, to))| {
                matches!(edge, FlowEdge::Call(_) | FlowEdge::Return(_))
                    || call_of(&from).is_some_and(|c| call_of(to) == Some(c))
                    || from.1.is_global() != to.1.is_global()
                    || (from.0 == GLOBAL_FRAME
                        && to.0 == GLOBAL_FRAME
                        && !(from.1 == to.1
                            && (to.2.is_extension_of(&from.2) || from.2.is_extension_of(&to.2))))
            });
            assert!(
                across,
                "{path:?} comes back to its start across no call and no global step"
            );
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
        let resolved = resolve(&facts.endpoints, &facts.wildcard_sinks, &spec(text));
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

    /// A local's name, a global's `$name`, or `insn.formal` for a call-argument variable.
    fn name(v: &FlowVariable) -> String {
        if let Some(g) = v.as_global() {
            return g.to_string();
        }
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
            &facts.wildcard_sinks,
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
            let resolved = resolve(&facts.endpoints, &facts.wildcard_sinks, &spec(text));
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
            resolve(&facts.endpoints, &facts.wildcard_sinks, &spec(text))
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
        let resolved = resolve(
            &facts.endpoints,
            &facts.wildcard_sinks,
            &spec("query(each source -> each sink);"),
        );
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

    /// A source on a sink's vertex reaches that sink only by a route back to it across a call or
    /// through a global step. The Flowy fixtures `shared_vertex_*.tnt` in `tests/tnt` check which
    /// routes those are; Flowy has no saturating source, so a plain and a saturating source on
    /// one vertex are checked here. A source on a global's vertex reaches a sink on it through a
    /// read and a write of the global, with or without a call between them, and through a flow
    /// between two globals. The step from an endpoint's own key to its homed key and back is no
    /// route, nor is a field taint's hop back along a read of a global. There is one search under
    /// an `any` source side, one per source under an `each` one.
    #[test]
    fn a_source_on_a_sink_vertex_reaches_it_only_across_a_call_or_a_global() {
        /// The four forms, in the order a row lists its answers.
        const FORMS: [&str; 4] = [
            "query(source -> sink);",
            "query(each source -> sink);",
            "query(source -> each sink);",
            "query(each source -> each sink);",
        ];
        let (f, caller, callee) = (FunctionId::new(0), FunctionId::new(1), FunctionId::new(2));
        let e = Path::empty();
        let q = field_path("q");
        let (b, v) = (local("b"), local("v"));
        let (x, y) = (local("x"), local("y"));
        let g = FlowVariable::global(GlobalId::new("g"));
        let h = FlowVariable::global(GlobalId::new("h"));
        let value = Path::from_accesses([ctadl_ir::cir::PathSegment::Value]);
        let facts = facts_with;
        let frame = GLOBAL_FRAME.id;
        let both_levels = |var| vec![source(0, var, false), source(0, var, true), sink(0, var)];
        let on_g = || vec![source(frame, g, false), sink(frame, g)];
        // The summary loop: `v` into an argument of the call at 10, copied by its summary into
        // another argument, and back into `v`. No `call` row.
        let summary_loop = vec![
            (f, call_arg(10, 0), e, v, e),
            (f, call_arg(10, 1), e, call_arg(10, 0), e),
            (f, v, e, call_arg(10, 1), e),
        ];

        // The `#value` round trip is in the graph: the source on `b` steps to `b.#value`, which
        // steps back to the sink on `b`. It is no path all the same.
        let value_trip = facts(vec![], vec![(e,), (value,)], both_levels(b));
        let graph = CompactGraph::new(&value_trip);
        let start = graph.endpoint_start(&start_node(&source(0, b, false)));
        assert!(graph.labeled_successors(&start).iter().any(|(n, _)| {
            n.path() == value
                && graph
                    .labeled_successors(n)
                    .iter()
                    .any(|(m, _)| compact_vertex(m) == compact_vertex(&start))
        }));

        // `x = $g` in function 1, which passes `x` to function 2 at call 10, which writes it
        // back with `$g = y`.
        let mut read_call_write = facts(
            vec![
                (caller, x, e, g, e),
                (caller, call_arg(10, 0), e, x, e),
                (callee, y, e, formal(0), e),
                (callee, g, e, y, e),
            ],
            vec![(e,)],
            on_g(),
        );
        read_call_write.call = vec![(site(10), callee)];
        read_call_write.formal_param = vec![(callee, formal(0), FormalType::Copied)];

        type Pairs = &'static [(&'static str, &'static str)];
        let vv: Pairs = &[("v", "v")];
        let gg: Pairs = &[("$g", "$g")];
        let rows: Vec<(&str, QueryFacts, [Pairs; 4])> = vec![
            (
                "a plain and a saturating source on a summary loop",
                facts(summary_loop, vec![(e,)], both_levels(v)),
                [vv, &[("v", "v"), ("v", "v")], vv, &[("v", "v"), ("v", "v")]],
            ),
            (
                "a plain and a saturating source on the #value round trip",
                value_trip,
                [&[]; 4],
            ),
            (
                "a read in one function and a write in another, joined by a call",
                read_call_write,
                [gg; 4],
            ),
            (
                "a read and a write in one function, with no call",
                facts(vec![(f, x, e, g, e), (f, g, e, x, e)], vec![(e,)], on_g()),
                [gg; 4],
            ),
            (
                "a flow from the global to another and back",
                facts(
                    vec![(GLOBAL_FRAME, h, e, g, e), (GLOBAL_FRAME, g, e, h, e)],
                    vec![(e,)],
                    on_g(),
                ),
                [gg; 4],
            ),
            (
                "an endpoint on the global in a function: its own key to its homed key and back",
                facts(vec![], vec![(e,)], vec![source(0, g, false), sink(0, g)]),
                [&[]; 4],
            ),
            (
                "a field source and sink on a local read from a field of the global",
                facts(
                    vec![(f, x, e, g, q)],
                    vec![(e,), (q,)],
                    vec![source_at(0, x, q), sink_at(0, x, q)],
                ),
                [&[]; 4],
            ),
        ];
        for (what, facts, expected) in rows {
            for (text, expected) in FORMS.into_iter().zip(expected) {
                let expected: Vec<(String, String)> =
                    expected.iter().map(|(s, t)| pair(s, t)).collect();
                assert_eq!(pairs(&facts, text), expected, "{what}: {text}");

                let resolved = resolve(&facts.endpoints, &facts.wildcard_sinks, &spec(text));
                let mut stats = AnswerStats::default();
                let paths = answer_counted(&CompactGraph::new(&facts), &resolved, &mut stats);
                let searches = if resolved.each_source {
                    resolved.sources.len()
                } else {
                    1
                };
                assert_eq!(stats.searches, searches, "{what}: {text}");
                assert_eq!(stats.shared_vertices, 1, "{what}: {text}");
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

    /// Function 1 passes `var` as argument `k` of the call at `insn`, or for a negative `k`
    /// receives it: the `assign` row of the wiring and the call's `actual_param` row.
    fn wire(facts: &mut QueryFacts, insn: u64, k: i16, var: FlowVariable) {
        let (caller, e) = (FunctionId::new(1), Path::empty());
        let arg = call_arg(insn, k);
        facts.assign.push(if k >= 0 {
            (caller, arg, e, var, e)
        } else {
            (caller, var, e, arg, e)
        });
        facts
            .actual_param
            .push((site(insn), FormalIndex::new(k), FlowVertex::new(var, e)));
    }

    /// The calls `(insn, callee)` of function 1, and the bodiless callees `bodiless`.
    fn with_calls(mut facts: QueryFacts, calls: &[(u64, u32)], bodiless: &[u32]) -> QueryFacts {
        facts.call.extend(
            calls
                .iter()
                .map(|&(insn, callee)| (site(insn), FunctionId::new(callee))),
        );
        facts.bodiless = bodiless.iter().map(|&b| (FunctionId::new(b),)).collect();
        facts
    }

    /// The source name and the absorption of each flow path of [`run`], checking each starts at a
    /// selected start node and that an absorbed flow path ends on argument `k` of a call to its
    /// callee.
    fn absorptions(facts: &QueryFacts, text: &str) -> Vec<(String, Option<Absorbed>)> {
        let resolved = resolve(&facts.endpoints, &facts.wildcard_sinks, &spec(text));
        run(facts, text)
            .iter()
            .map(|p| {
                assert!(resolved.sources.iter().any(|s| s.node == p.start));
                if let Some(a) = p.absorbed {
                    let arg = CallArgId::try_from(p.sink.1.as_call_arg().expect("a call argument"))
                        .expect("a call argument unpacks");
                    let at = PackedInsnSiteId::try_from_parts(p.sink.0, arg.insn_id).unwrap();
                    assert!(facts.call.contains(&(at, a.callee)), "{p:?}");
                    assert_eq!(FormalIndex::new(arg.formal), a.argument, "{p:?}");
                }
                (name(&p.start.1), p.absorbed)
            })
            .collect()
    }

    /// The absorption of argument `k` of `callee`, by a flow path of `length` steps.
    fn absorbed(callee: u32, k: i16, call_sites: Option<u32>, length: u32) -> Option<Absorbed> {
        Some(Absorbed {
            callee: FunctionId::new(callee),
            argument: FormalIndex::new(k),
            call_sites,
            length,
        })
    }

    /// Which taint absorbs: one row per case of the definition, each the `(start, callee, k)`
    /// and the access path reached of every path of `query(each source -> each absorbing)`.
    /// Function 5 is bodiless; function 6 is modelled, in `call` but not bodiless; function 2,
    /// of [`call_facts`], has a body.
    #[test]
    fn absorption_is_the_definition() {
        const BODILESS: u32 = 5;
        const MODELLED: u32 = 6;
        let caller = FunctionId::new(1);
        let e = Path::empty();
        let f = field_path("f");
        let value = Path::from_accesses([ctadl_ir::cir::PathSegment::Value]);
        let (s, u, x, y, r) = (local("s"), local("u"), local("x"), local("y"), local("r"));
        // An unreached bodiless call, so that a row with no flow path has none for its own case,
        // not for want of any absorption.
        let unreached = |mut facts: QueryFacts| {
            wire(&mut facts, 20, 0, u);
            facts
        };

        let mut modelled = facts_with(vec![], vec![(e,)], vec![source(1, s, false)]);
        wire(&mut modelled, 10, 0, s);
        let modelled = with_calls(
            unreached(modelled),
            &[(10, MODELLED), (20, BODILESS)],
            &[BODILESS],
        );

        // `call_facts`'s calls at 1 and 2 to function 2, whose shared formal takes the taint.
        let mut with_body = call_facts(FormalType::Shared, vec![source(1, s, false)]);
        wire(&mut with_body, 1, 0, s);
        let with_body = with_calls(unreached(with_body), &[(20, BODILESS)], &[BODILESS]);

        // A bodiless source: the taint is on the call's return.
        let mut returned = facts_with(
            vec![],
            vec![(e,)],
            vec![source(1, call_arg(10, RETURN_INDEX), false)],
        );
        wire(&mut returned, 10, RETURN_INDEX, r);
        wire(&mut returned, 10, 0, x);
        let returned = with_calls(returned, &[(10, BODILESS)], &[BODILESS]);

        // `x.f = s`, then `x` passed.
        let mut field = facts_with(
            vec![(caller, x, f, s, e)],
            vec![(e,), (f,)],
            vec![source(1, s, false)],
        );
        wire(&mut field, 10, 0, x);
        let field = with_calls(field, &[(10, BODILESS)], &[BODILESS]);

        // `s` passed twice, the first argument a sink.
        let mut sink_arg = facts_with(
            vec![],
            vec![(e,)],
            vec![source(1, s, false), sink(1, call_arg(10, 0))],
        );
        wire(&mut sink_arg, 10, 0, s);
        wire(&mut sink_arg, 10, 1, s);
        let sink_arg = with_calls(sink_arg, &[(10, BODILESS)], &[BODILESS]);

        // A source on the argument itself, an out-parameter: its step to its own `#value` is no
        // flow path.
        let out_param = |assign: Vec<AssignRow>| {
            let mut facts = facts_with(
                assign,
                vec![(e,), (value,)],
                vec![source(1, call_arg(10, 0), false)],
            );
            wire(&mut facts, 10, 0, x);
            with_calls(facts, &[(10, BODILESS)], &[BODILESS])
        };
        // `r = m(s)` with `m` modelled, its summary from argument 0 to the return, the return
        // sanitized; then `r` passed to a bodiless call.
        let mut through = facts_with(
            vec![(caller, call_arg(12, RETURN_INDEX), e, call_arg(12, 0), e)],
            vec![(e,)],
            vec![source(1, s, false)],
        );
        wire(&mut through, 12, 0, s);
        wire(&mut through, 12, RETURN_INDEX, r);
        wire(&mut through, 10, 0, r);
        let mut through = with_calls(
            unreached(through),
            &[(12, MODELLED), (10, BODILESS), (20, BODILESS)],
            &[BODILESS],
        );
        through.sanitizers = vec![sanitizer(12, RETURN_INDEX, e, Some(r))];

        // The same, and a route out of the argument and back across the call at 11, by its
        // summary.
        let round_trip = out_param(vec![
            (caller, y, e, call_arg(10, 0), e),
            (caller, call_arg(11, 0), e, y, e),
            (caller, call_arg(11, 1), e, call_arg(11, 0), e),
            (caller, x, e, call_arg(11, 1), e),
        ]);

        // `s` and `x` passed to a bodiless call that is a sanitizer site on `port`.
        let sanitized_at = |port: i16| {
            let mut facts = facts_with(vec![], vec![(e,)], vec![source(1, s, false)]);
            wire(&mut facts, 10, 0, s);
            wire(&mut facts, 10, 1, x);
            wire(&mut facts, 10, RETURN_INDEX, r);
            let mut facts = with_calls(
                unreached(facts),
                &[(10, BODILESS), (20, BODILESS)],
                &[BODILESS],
            );
            let actual = if port == RETURN_INDEX { r } else { x };
            facts.sanitizers = vec![sanitizer(10, port, e, Some(actual))];
            facts
        };

        // `s` passed to two calls of one bodiless callee, the first a sanitizer site.
        let mut other_call = facts_with(vec![], vec![(e,)], vec![source(1, s, false)]);
        wire(&mut other_call, 10, 0, s);
        wire(&mut other_call, 10, RETURN_INDEX, r);
        wire(&mut other_call, 11, 0, s);
        let mut other_call = with_calls(other_call, &[(10, BODILESS), (11, BODILESS)], &[BODILESS]);
        other_call.sanitizers = vec![sanitizer(10, RETURN_INDEX, e, Some(r))];

        type Rows = &'static [(&'static str, u32, i16, u32)];
        let rows: Vec<(&str, QueryFacts, Rows, Path)> = vec![
            ("a modelled callee", modelled, &[], e),
            ("a callee with a body", with_body, &[], e),
            ("the return position", returned, &[], e),
            (
                "an argument reached at a field path",
                field,
                &[("s", BODILESS, 0, 2)],
                f,
            ),
            (
                "an argument that holds a sink",
                sink_arg,
                &[("s", BODILESS, 1, 1)],
                e,
            ),
            (
                "a source on an argument, by its #value",
                out_param(vec![]),
                &[],
                e,
            ),
            (
                "a source on an argument, out and back across a call",
                round_trip,
                &[("10.0", BODILESS, 0, 5)],
                e,
            ),
            (
                "a flow path cut by a sanitizer before a bodiless call",
                through,
                &[],
                e,
            ),
            (
                "a bodiless call sanitized on its return",
                sanitized_at(RETURN_INDEX),
                &[],
                e,
            ),
            (
                "a bodiless call sanitized on an argument",
                sanitized_at(1),
                &[],
                e,
            ),
            (
                "another call of a callee sanitized at one call",
                other_call,
                &[("s", BODILESS, 0, 1)],
                e,
            ),
        ];
        let text = "query(each source -> each absorbing);";
        for (what, facts, expected, at) in rows {
            let expected: Vec<(String, Option<Absorbed>)> = expected
                .iter()
                .map(|&(s, callee, k, length)| {
                    (s.to_string(), absorbed(callee, k, Some(1), length))
                })
                .collect();
            assert_eq!(absorptions(&facts, text), expected, "{what}");
            // No widening: the flow path ends at the access path the taint reaches.
            for p in run(&facts, text) {
                assert_eq!(p.sink.2, at, "{what}: {p:?}");
            }
        }
    }

    /// Two sources of kinds A and B in function 1, which calls bodiless function 5 at 10 and at
    /// 11, and at 12 a call with two bodiless callees, 7 and 6:
    ///
    /// ```text
    /// s1 -> 10.0      s1 -> m -> 11.0      s2 -> m      s2 -> 12.0
    /// ```
    ///
    /// So `s1` reaches the absorption `(5, 0)` at two calls, and `s2` reaches `(5, 0)` at one
    /// and `(6, 0)` and `(7, 0)`.
    fn absorbing_table_facts() -> QueryFacts {
        let caller = FunctionId::new(1);
        let e = Path::empty();
        let (s1, s2, m) = (local("s1"), local("s2"), local("m"));
        let mut facts = facts_with(
            vec![(caller, m, e, s1, e), (caller, m, e, s2, e)],
            vec![(e,)],
            vec![
                with_kind(source(1, s1, false), "A"),
                with_kind(source(1, s2, false), "B"),
            ],
        );
        wire(&mut facts, 10, 0, s1);
        wire(&mut facts, 11, 0, m);
        wire(&mut facts, 12, 0, s2);
        with_calls(facts, &[(10, 5), (11, 5), (12, 7), (12, 6)], &[5, 7, 6])
    }

    /// The four absorbing forms on [`absorbing_table_facts`], as
    /// [`each_form_answers_its_table`] for sinks.
    #[test]
    fn each_absorbing_form_answers_its_table() {
        let facts = absorbing_table_facts();
        let reach: BTreeSet<(&str, u32)> = [("s1", 5), ("s2", 5), ("s2", 6), ("s2", 7)].into();
        let in_reach = |(s, a): &(String, Option<Absorbed>)| {
            a.is_some_and(|a| {
                a.argument == FormalIndex::new(0) && reach.contains(&(s.as_str(), a.callee.id))
            })
        };

        // One flow path in all, and it is in the table.
        let any_any = absorptions(&facts, "query(source -> absorbing);");
        assert_eq!(any_any.len(), 1, "{any_any:?}");
        assert!(in_reach(&any_any[0]), "{any_any:?}");
        assert_eq!(any_any[0].1.and_then(|a| a.call_sites), None);

        // One flow path from each source that reaches an absorption.
        let each_any = absorptions(&facts, "query(each source -> absorbing);");
        let starts: Vec<&str> = each_any.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(starts, ["s1", "s2"], "{each_any:?}");
        assert!(each_any.iter().all(in_reach), "{each_any:?}");
        assert!(
            each_any
                .iter()
                .all(|(_, a)| a.is_some_and(|a| a.call_sites.is_none()))
        );
        assert_eq!(each_any[0].1, absorbed(5, 0, None, 1));

        // One flow path to each absorption, with the calls reached from any source: (5, 0) at 10
        // and 11.
        let any_each = absorptions(&facts, "query(source -> each absorbing);");
        let mut got: Vec<Option<Absorbed>> = any_each.iter().map(|(_, a)| *a).collect();
        got.sort_by_key(|a| a.map(|a| a.callee.id));
        assert_eq!(
            got,
            [
                absorbed(5, 0, Some(2), 1),
                absorbed(6, 0, Some(1), 1),
                absorbed(7, 0, Some(1), 1)
            ],
            "{any_each:?}"
        );
        assert!(any_each.iter().all(in_reach), "{any_each:?}");

        // One flow path for each connected pair, with the calls reached from its own source. The
        // two bodiless callees of the call at 12 give two flow paths from s2 to one vertex, in
        // content order.
        let each_each = absorptions(&facts, "query(each source -> each absorbing);");
        assert_eq!(
            each_each,
            [
                ("s1".to_string(), absorbed(5, 0, Some(2), 1)),
                ("s2".to_string(), absorbed(5, 0, Some(1), 2)),
                ("s2".to_string(), absorbed(6, 0, Some(1), 1)),
                ("s2".to_string(), absorbed(7, 0, Some(1), 1)),
            ]
        );
        let paths = run(&facts, "query(each source -> each absorbing);");
        assert_eq!(paths[2].sink, paths[3].sink);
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
        // The same for an absorbing query, with the calls and the bodiless callees reversed
        // too, since they order the absorptions of a call.
        let facts = absorbing_table_facts();
        let mut reversed = facts.clone();
        reversed.endpoints.reverse();
        reversed.call.reverse();
        reversed.actual_param.reverse();
        reversed.bodiless.reverse();
        for text in [
            "query(source -> absorbing);",
            "query(each source -> absorbing);",
            "query(source -> each absorbing);",
            "query(each source -> each absorbing);",
        ] {
            assert_eq!(run(&facts, text), run(&reversed, text), "{text}");
        }

        // Nor on the order of the sanitizers: `s1` reaches `t1` only through the return of the
        // call at 10, sanitized at `.f` and at the empty access path, and `s2` around it.
        let f = FunctionId::new(1);
        let e = Path::empty();
        let copy = |dst, src| (f, dst, e, src, e);
        let (arg, ret) = (call_arg(10, 0), call_arg(10, RETURN_INDEX));
        let mut sanitized = facts_with(
            vec![
                copy(arg, local("s1")),
                copy(ret, arg),
                copy(local("t1"), ret),
                copy(local("t1"), local("s2")),
            ],
            vec![(e,)],
            vec![
                source(1, local("s1"), false),
                source(1, local("s2"), false),
                sink(1, local("t1")),
            ],
        );
        sanitized.call = vec![(site(10), FunctionId::new(2))];
        sanitized.sanitizers = vec![
            sanitizer(10, RETURN_INDEX, field_path("f"), Some(local("t1"))),
            sanitizer(10, RETURN_INDEX, e, Some(local("t1"))),
            sanitizer(10, 0, e, Some(local("s1"))),
        ];
        let mut reversed = sanitized.clone();
        reversed.endpoints.reverse();
        reversed.sanitizers.reverse();
        let text = "query(each source -> each sink);";
        assert_eq!(pairs(&sanitized, text), [pair("s2", "t1")]);
        assert_eq!(run(&sanitized, text), run(&reversed, text));
    }

    /// The sanitizer on `formal` of function 1's call at `insn`, at `path`, with its wired actual.
    fn sanitizer(
        insn: u64,
        formal: i16,
        path: Path,
        actual: Option<FlowVariable>,
    ) -> SanitizerSite {
        SanitizerSite {
            caller: FunctionId::new(1),
            site: site(insn),
            formal: FormalIndex::new(formal),
            path,
            actual,
        }
    }

    /// A sanitizer cuts a flow path where it crosses the sanitized call onto the port: by a
    /// summary step from another argument or from a global, or by a `Return`, whatever the sink.
    /// It cuts nothing else: not what enters the call, not the callee's body, not a source on
    /// the port, not a landing off the port's access path or above it, not a row from another
    /// call, and not a call whose summary holds the call to the sanitizer. Each row is answered
    /// with its sanitizers and without them.
    #[test]
    fn a_sanitizer_cuts_the_crossing() {
        let (caller, esc, w) = (FunctionId::new(1), FunctionId::new(2), FunctionId::new(3));
        let e = Path::empty();
        let (f, g, h) = (field_path("f"), field_path("g"), field_path("h"));
        let f_g = f.concat(&g);
        let (a, r, s, x, y) = (local("a"), local("r"), local("s"), local("x"), local("y"));
        let (r1, r2) = (local("r1"), local("r2"));
        let global = FlowVariable::global(GlobalId::new("held"));
        let (arg, ret) = (call_arg(10, 0), call_arg(10, RETURN_INDEX));
        let on_return = |path, actual| sanitizer(10, RETURN_INDEX, path, actual);
        let with = |mut facts: QueryFacts, sanitizers: Vec<SanitizerSite>| {
            facts.call.push((site(10), esc));
            facts.sanitizers = sanitizers;
            facts
        };
        // `r = esc(a)`: `a` is wired into the argument, which the summary copies into the
        // return, which the caller copies into `r`.
        let summarized = |sinks: Vec<QueryEndpoint>| {
            let mut assign = vec![
                (caller, arg, e, a, e),
                (caller, ret, e, arg, e),
                (caller, r, e, ret, e),
            ];
            assign.extend(sinks.iter().map(|ep| (caller, ep.vertex.0, e, ret, e)));
            let mut endpoints = vec![source(1, a, false), sink(1, r)];
            endpoints.extend(sinks);
            facts_with(assign, vec![(e,)], endpoints)
        };
        let kinds = |var, kinds: &[&str]| {
            let mut ep = sink(1, var);
            ep.labels = kinds.iter().map(|k| Label((*k).into())).collect();
            ep
        };
        let (t1, t2, t3, t4) = (local("t1"), local("t2"), local("t3"), local("t4"));
        // A `Return` from function 2's `Shared` formal 0, written from `s`, into the argument
        // at call site 1, copied from `x`, itself a copy of `y`.
        let returned = {
            let mut facts = call_facts(FormalType::Shared, vec![source(2, s, false), sink(1, y)]);
            facts.assign = vec![
                (caller, x, e, y, e),
                (caller, actual(1), e, x, e),
                (esc, formal(0), e, s, e),
            ];
            merge_endpoints(&mut facts.endpoints);
            facts.sanitizers = vec![sanitizer(1, 0, e, Some(x))];
            facts
        };
        let ret_name = name(&ret);
        let w_site = PackedInsnSiteId::try_from_parts(w, InsnId::new(30)).unwrap();

        let rows: Vec<(&str, QueryFacts, Vec<(&str, &str)>, Vec<(&str, &str)>)> = vec![
            (
                "a summary step from the argument to the sanitized return",
                with(summarized(vec![]), vec![on_return(e, Some(r))]),
                vec![],
                vec![("a", "r")],
            ),
            (
                "the same with no sanitizer",
                with(summarized(vec![]), vec![]),
                vec![("a", "r")],
                vec![("a", "r")],
            ),
            (
                "sinks of kinds Sql, Html, both and none behind the sanitized return",
                with(
                    summarized(vec![
                        kinds(t1, &["Sql"]),
                        kinds(t2, &["Html"]),
                        kinds(t3, &["Html", "Sql"]),
                        kinds(t4, &[]),
                    ]),
                    vec![on_return(e, Some(r))],
                ),
                vec![],
                vec![
                    ("a", "r"),
                    ("a", "t1"),
                    ("a", "t2"),
                    ("a", "t3"),
                    ("a", "t4"),
                ],
            ),
            (
                "a Return from a Shared formal onto a sanitized argument",
                returned,
                vec![],
                vec![("s", "y")],
            ),
            (
                "taint entering the sanitizer's argument, to a sink in its body",
                with(
                    {
                        let mut facts = facts_with(
                            vec![(caller, arg, e, a, e), (esc, x, e, formal(0), e)],
                            vec![(e,)],
                            vec![source(1, a, false), sink(2, x)],
                        );
                        facts.formal_param = vec![(esc, formal(0), FormalType::Shared)];
                        facts
                    },
                    vec![sanitizer(10, 0, e, Some(a)), on_return(e, None)],
                ),
                vec![("a", "x")],
                vec![("a", "x")],
            ),
            (
                "a source on the sanitized port itself",
                with(
                    facts_with(
                        vec![(caller, ret, e, arg, e), (caller, r, e, ret, e)],
                        vec![(e,)],
                        vec![source(1, ret, false), sink(1, r)],
                    ),
                    vec![on_return(e, Some(r))],
                ),
                vec![(&ret_name, "r")],
                vec![(&ret_name, "r")],
            ),
            (
                "a port at .f: a landing at .f.g is cut, one at .h is not",
                with(
                    facts_with(
                        vec![
                            (caller, arg, e, a, e),
                            (caller, ret, f_g, arg, e),
                            (caller, ret, h, arg, e),
                            (caller, r1, e, ret, e),
                            (caller, r2, e, ret, e),
                        ],
                        vec![(e,), (f,), (f_g,), (h,)],
                        vec![source(1, a, false), sink_at(1, r1, f_g), sink_at(1, r2, h)],
                    ),
                    vec![on_return(f, Some(r))],
                ),
                vec![("a", "r2")],
                vec![("a", "r1"), ("a", "r2")],
            ),
            (
                "a saturating landing at the empty access path under a port at .f",
                with(
                    facts_with(
                        vec![
                            (caller, arg, e, a, e),
                            (caller, ret, e, arg, e),
                            (caller, r, e, ret, e),
                            (caller, x, e, r, f),
                        ],
                        vec![(e,), (f,)],
                        vec![source(1, a, true), sink(1, x)],
                    ),
                    vec![on_return(f, Some(r))],
                ),
                vec![("a", "x")],
                vec![("a", "x")],
            ),
            (
                "a summary row from a global into the sanitized return",
                with(
                    facts_with(
                        vec![
                            (caller, global, e, a, e),
                            (caller, ret, e, global, e),
                            (caller, r, e, ret, e),
                        ],
                        vec![(e,)],
                        vec![source(1, a, false), sink(1, r)],
                    ),
                    vec![on_return(e, Some(r))],
                ),
                vec![],
                vec![("a", "r")],
            ),
            (
                "a row onto the sanitized argument from another call's argument",
                with(
                    facts_with(
                        vec![
                            (caller, call_arg(11, 0), e, a, e),
                            (caller, arg, e, call_arg(11, 0), e),
                        ],
                        vec![(e,)],
                        vec![source(1, a, false), sink(1, arg)],
                    ),
                    vec![sanitizer(10, 0, e, None)],
                ),
                vec![("a", "10.0")],
                vec![("a", "10.0")],
            ),
            (
                "a call to w, whose summary holds its call to the sanitizer",
                {
                    let mut facts = summarized(vec![]);
                    facts.assign.extend([
                        (w, call_arg(30, 0), e, formal(0), e),
                        (w, call_arg(30, RETURN_INDEX), e, call_arg(30, 0), e),
                        (w, formal(RETURN_INDEX), e, call_arg(30, RETURN_INDEX), e),
                    ]);
                    facts.call = vec![(site(10), w), (w_site, esc)];
                    facts.sanitizers = vec![SanitizerSite {
                        caller: w,
                        site: w_site,
                        formal: FormalIndex::new(RETURN_INDEX),
                        path: e,
                        actual: None,
                    }];
                    facts
                },
                vec![("a", "r")],
                vec![("a", "r")],
            ),
        ];
        let text = "query(each source -> each sink);";
        for (what, facts, cut, uncut) in rows {
            let owned = |pairs: Vec<(&str, &str)>| -> Vec<(String, String)> {
                pairs.into_iter().map(|(s, t)| pair(s, t)).collect()
            };
            let bare = QueryFacts {
                sanitizers: Vec::new(),
                ..facts.clone()
            };
            assert_eq!(
                pairs(&bare, text),
                owned(uncut),
                "{what}, with no sanitizer"
            );
            assert_eq!(pairs(&facts, text), owned(cut), "{what}");
        }
    }

    /// [`table_facts`]'s shape, in function 1, with `s1` and `s2` also wired into the argument
    /// of a call at 10 whose summary copies it into the return, sanitized, which flows to `t1`:
    ///
    /// ```text
    /// s1, s2 -> 10.0 -> 10.return -> t1      s1 -> m -> t2      s2 -> t2      s3      t3
    /// ```
    ///
    /// `t1` is reached only through the sanitized return, so no form answers it, and each
    /// answers one flow path per unit of its form over the rest.
    #[test]
    fn each_form_answers_its_table_with_a_sanitizer() {
        let f = FunctionId::new(1);
        let e = Path::empty();
        let copy = |dst, src| (f, dst, e, src, e);
        let (s1, s2, s3) = (local("s1"), local("s2"), local("s3"));
        let (t1, t2, t3, m) = (local("t1"), local("t2"), local("t3"), local("m"));
        let (arg, ret) = (call_arg(10, 0), call_arg(10, RETURN_INDEX));
        let mut facts = facts_with(
            vec![
                copy(arg, s1),
                copy(arg, s2),
                copy(ret, arg),
                copy(t1, ret),
                copy(m, s1),
                copy(t2, m),
                copy(t2, s2),
            ],
            vec![(e,)],
            vec![
                with_kind(source(1, s1, false), "A"),
                with_kind(source(1, s2, false), "B"),
                with_kind(source(1, s3, false), "C"),
                with_kind(sink(1, t1), "X"),
                with_kind(sink(1, t2), "Y"),
                with_kind(sink(1, t3), "Z"),
            ],
        );
        facts.call = vec![(site(10), FunctionId::new(2))];
        facts.sanitizers = vec![sanitizer(10, RETURN_INDEX, e, Some(t1))];
        let reach: BTreeSet<_> = [pair("s1", "t2"), pair("s2", "t2")].into();
        let none_to_t1 = |answer: &[(String, String)]| answer.iter().all(|(_, t)| t != "t1");

        // One flow path in all, and it is in the table.
        let any_any = pairs(&facts, "query(source -> sink);");
        assert_eq!(any_any.len(), 1, "{any_any:?}");
        assert!(reach.contains(&any_any[0]), "{any_any:?}");

        // One flow path from each source that reaches a sink: s1 and s2, not s3.
        let each_any = pairs(&facts, "query(each source -> sink);");
        let starts: Vec<&str> = each_any.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(starts, ["s1", "s2"], "{each_any:?}");
        assert!(each_any.iter().all(|p| reach.contains(p)), "{each_any:?}");

        // One flow path to each sink a source reaches: t2 alone, not t1 behind the sanitizer.
        let any_each = pairs(&facts, "query(source -> each sink);");
        let sinks: BTreeSet<&str> = any_each.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(sinks, ["t2"].into(), "{any_each:?}");
        assert_eq!(any_each.len(), 1, "{any_each:?}");

        // One flow path for each pair with one: the table itself.
        let each_each = pairs(&facts, "query(each source -> each sink);");
        assert_eq!(each_each.len(), reach.len(), "{each_each:?}");
        assert_eq!(each_each.iter().cloned().collect::<BTreeSet<_>>(), reach);

        for answer in [&any_any, &each_any, &any_each, &each_each] {
            assert!(none_to_t1(answer), "{answer:?}");
        }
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

    /// A wildcard sink matches a taint at any strict extension of its port, one that reaches the
    /// argument from a callee through the caller's copies included, and reports it at the access
    /// path reached: function 2 writes the source into `formal(0).f`, function 1 passes `o` to it
    /// at site 1 and then to the sink at insn 30. A write into `formal(0).f.#value` instead is
    /// reported at `.f` too, by a hit step from `.f.#value`.
    #[test]
    fn a_wildcard_sink_matches_an_extension_from_a_callee() {
        let (caller, callee) = (FunctionId::new(1), FunctionId::new(2));
        let (e, f) = (Path::empty(), field_path("f"));
        let fv = f.concat(&Path::from_accesses([ctadl_ir::cir::PathSegment::Value]));
        let (o, s) = (local("o"), local("s"));
        let snk = call_arg(30, 0);
        let sink_ep = on(1, snk, TaintDirection::Backward);
        let mut facts = call_facts(
            FormalType::Shared,
            vec![on(2, s, TaintDirection::Forward), sink_ep.clone()],
        );
        facts.paths.extend([(f,), (fv,)]);
        let text = "query(each source -> each sink);";
        for written in [f, fv] {
            facts.assign = vec![
                (callee, formal(0), written, s, e),
                (caller, actual(1), e, o, e),
                (caller, snk, e, o, e),
            ];
            facts.wildcard_sinks = vec![];
            assert!(
                run(&facts, text).is_empty(),
                "an exact sink matches no extension"
            );
            facts.wildcard_sinks = vec![(sink_ep.clone(),)];
            let paths = run(&facts, text);
            assert_eq!(paths.len(), 1, "{paths:?}");
            assert_eq!(paths[0].sink, (caller, snk, f));
            if written == fv {
                let before = paths[0].steps.iter().rev().nth(1).map(|(_, v)| *v);
                assert_eq!(before, Some((caller, snk, fv)), "the hit step");
            }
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
                absorbed: None,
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
                absorbed: None,
            }]
        );
    }

    // The conditional cases (D6's step rules, the requirements' "Consistent"). Function 2 is
    // `h`: it calls through its formal `x1` (0), and the index derives the flow `t = u`, from
    // formal 1 to the local `t`, only under condition 0, the single guard `x1 = ptr<first>`
    // (function 9 stands for `first`). A caller meets a guard at a call when `settle` has a
    // row for that call and guard, and fails it when it has none. Today's query ignores the
    // conditional tables, so each case is red until Phase 9.

    /// `h`'s function id.
    const H: u32 = 2;

    /// The condition that holds always: a null `settle.cond_id`, a `settle` row's caller
    /// condition for an outright discharge.
    const TRUE: Option<CondId> = None;

    /// The `cond_guard` row of condition `cond`, the single guard over `var` of `func` that it
    /// holds `ptr<first>`.
    fn guard_row(func: u32, cond: u32, var: FlowVariable) -> schema::cond_guard::Record {
        (
            FunctionId::new(func),
            CondId(cond),
            0,
            GuardKind::Class,
            var,
            Path::empty(),
            Some(CallTargetObjectKind::FunctionId(FunctionId::new(9)).into()),
            None,
        )
    }

    /// The `settle` row by which the call at `insn` of `caller` meets the callee's guard
    /// `guard` outright.
    fn discharge(caller: u32, insn: u64, guard: u32) -> schema::settle::Record {
        (
            FunctionId::new(caller),
            InsnId::new(insn),
            CondId(guard),
            None,
            TRUE,
        )
    }

    /// The call site `insn` of `func`.
    fn at(func: u32, insn: u64) -> PackedInsnSiteId {
        PackedInsnSiteId::try_from_parts(FunctionId::new(func), InsnId::new(insn)).unwrap()
    }

    /// The actual passed for formal `k` at call instruction `insn` (`-1`: the call's return).
    fn arg(insn: u64, k: i16) -> FlowVariable {
        FlowVariable::call_actual(InsnId::new(insn), FormalIndex::new(k))
    }

    /// `h` with its formals `x1` (0), `u` (1) and its return, all `Shared`, called at each of
    /// `calls` (`(caller, insn)`), and its conditional edge `t = u` under condition 0. No
    /// `settle` row: each case says which calls meet the guard.
    fn cond_facts(calls: &[(u32, u64)], endpoints: Vec<QueryEndpoint>) -> QueryFacts {
        let (h, e) = (FunctionId::new(H), Path::empty());
        let mut facts = QueryFacts {
            formal_param: vec![
                (h, formal(0), FormalType::Shared),
                (h, formal(1), FormalType::Shared),
                (h, formal(RETURN_INDEX), FormalType::Shared),
            ],
            call: calls.iter().map(|&(f, insn)| (at(f, insn), h)).collect(),
            paths: vec![(e,)],
            cond_edge: vec![(h, local("t"), e, formal(1), e, CondId(0))],
            cond_guard: vec![guard_row(H, 0, formal(0))],
            endpoints: endpoints.into_iter().map(|ep| (ep,)).collect(),
            ..Default::default()
        };
        merge_endpoints(&mut facts.endpoints);
        facts
    }

    /// The `(source vertex, sink vertex)` pairs the query `each source -> each sink` finds, in
    /// content order.
    fn found(facts: &QueryFacts) -> Vec<(TaintVertex, TaintVertex)> {
        let mut pairs: Vec<_> = run(facts, "query(each source -> each sink);")
            .iter()
            .map(|p| (vertex_of(&p.start), p.sink))
            .collect();
        pairs.sort_by(|a, b| {
            index_vertex_cmp(&a.0, &b.0).then_with(|| index_vertex_cmp(&a.1, &b.1))
        });
        pairs
    }

    /// `(function, variable)` at the empty path.
    fn vx(func: u32, var: FlowVariable) -> TaintVertex {
        (FunctionId::new(func), var, Path::empty())
    }

    /// R1: a caller that meets `h`'s guard at its call makes `h`'s conditional edge hold. The
    /// source is the actual for `u` at function 1's call 1, which discharges the guard; the
    /// sink is `t` in `h`. The path enters `h` by the call and takes `t = u`.
    #[test]
    fn conditional_edge_found_when_caller_meets_guard() {
        let mut facts = cond_facts(
            &[(1, 1)],
            vec![
                on(1, arg(1, 1), TaintDirection::Forward),
                on(H, local("t"), TaintDirection::Backward),
            ],
        );
        facts.settle = vec![discharge(1, 1, 0)];
        assert_eq!(
            found(&facts),
            [(vx(1, arg(1, 1)), vx(H, local("t")))],
            "the edge holds under the call that discharges its guard"
        );
    }

    /// R2: a caller that fails `h`'s guard does not make the conditional edge hold. Function 1's
    /// call 1 discharges the guard and function 3's call 2 has no `settle` row; each passes a
    /// source in `u`, and only function 1's reaches `t`.
    #[test]
    fn conditional_edge_pruned_when_caller_fails_guard() {
        let mut facts = cond_facts(
            &[(1, 1), (3, 2)],
            vec![
                on(1, arg(1, 1), TaintDirection::Forward),
                on(3, arg(2, 1), TaintDirection::Forward),
                on(H, local("t"), TaintDirection::Backward),
            ],
        );
        facts.settle = vec![discharge(1, 1, 0)];
        assert_eq!(
            found(&facts),
            [(vx(1, arg(1, 1)), vx(H, local("t")))],
            "only the caller that meets the guard reaches the sink"
        );
    }

    /// R1 at depth: `h`'s guard is settled two calls up. `fwd` (function 4) forwards its
    /// formals 0 and 1 to `h` at its call 4, whose `settle` row renames the guard onto `fwd`'s
    /// own guard `x1 = ptr<first>` (condition 1). Function 1's call 3 of `fwd` discharges that
    /// one; function 3's call 5 has no row. Each passes a source in `u`.
    #[test]
    fn guard_settled_two_calls_up() {
        let (fwd, e) = (FunctionId::new(4), Path::empty());
        let mut facts = cond_facts(
            &[(4, 4)],
            vec![
                on(1, arg(3, 1), TaintDirection::Forward),
                on(3, arg(5, 1), TaintDirection::Forward),
                on(H, local("t"), TaintDirection::Backward),
            ],
        );
        facts.formal_param.extend([
            (fwd, formal(0), FormalType::Shared),
            (fwd, formal(1), FormalType::Shared),
        ]);
        facts.call.extend([(at(1, 3), fwd), (at(3, 5), fwd)]);
        facts.assign = vec![
            (fwd, arg(4, 0), e, formal(0), e),
            (fwd, arg(4, 1), e, formal(1), e),
        ];
        facts.cond_guard.push(guard_row(4, 1, formal(0)));
        facts.settle = vec![
            (fwd, InsnId::new(4), CondId(0), Some(CondId(1)), TRUE),
            discharge(1, 3, 1),
        ];
        assert_eq!(
            found(&facts),
            [(vx(1, arg(3, 1)), vx(H, local("t")))],
            "the guard renamed at `fwd`'s call is discharged by function 1's and failed by 3's"
        );
    }

    /// R3: a path that never crosses the call into `h` leaves `h`'s guard open, and an open
    /// guard is allowed. No call meets the guard: function 1's call 1 and function 3's call 2
    /// have no `settle` row. One source is `h`'s own formal `u`; the other is function 1's `a`,
    /// stored into the global `$g`, which `h` reads into `s`, and `t = s` is conditional too.
    /// Both reach `t`: the first starts in `h`, the second arrives by a global step.
    #[test]
    fn open_guard_allows_path() {
        let (h, e) = (FunctionId::new(H), Path::empty());
        let g = FlowVariable::global(GlobalId::new("g"));
        let mut facts = cond_facts(
            &[(1, 1), (3, 2)],
            vec![
                on(H, formal(1), TaintDirection::Forward),
                on(1, local("a"), TaintDirection::Forward),
                on(H, local("t"), TaintDirection::Backward),
            ],
        );
        facts.assign = vec![
            (FunctionId::new(1), g, e, local("a"), e),
            (h, local("s"), e, g, e),
        ];
        facts
            .cond_edge
            .push((h, local("t"), e, local("s"), e, CondId(0)));
        let mut expected = vec![
            (vx(H, formal(1)), vx(H, local("t"))),
            (vx(1, local("a")), vx(H, local("t"))),
        ];
        expected.sort_by(|a, b| index_vertex_cmp(&a.0, &b.0));
        assert_eq!(found(&facts), expected, "an open guard does not prune");
    }

    /// The return rule: a guard the path assumed while it was free in `h` must be settled by
    /// the call it returns through. The source is `h`'s local `s`, and `h`'s return is `s`
    /// only under condition 0. Function 1's call 1 discharges the guard and function 3's call
    /// 2 has no row; the sinks are the two calls' return values. Only function 1's is reached.
    #[test]
    fn return_must_settle_assumed_guard() {
        let (h, e) = (FunctionId::new(H), Path::empty());
        let mut facts = cond_facts(
            &[(1, 1), (3, 2)],
            vec![
                on(H, local("s"), TaintDirection::Forward),
                on(1, arg(1, RETURN_INDEX), TaintDirection::Backward),
                on(3, arg(2, RETURN_INDEX), TaintDirection::Backward),
            ],
        );
        facts
            .cond_edge
            .push((h, formal(RETURN_INDEX), e, local("s"), e, CondId(0)));
        facts.settle = vec![discharge(1, 1, 0)];
        assert_eq!(
            found(&facts),
            [(vx(H, local("s")), vx(1, arg(1, RETURN_INDEX)))],
            "the return through the call that fails the guard is pruned"
        );
    }

    /// R2's call clause: a callee the index decided only under a condition is not entered from a
    /// caller that fails it. `k` (function 5) calls `h` at its call 6 through its formal 0, a
    /// decision that holds only under `k`'s guard `x = ptr<first>` (condition 2), and passes its
    /// formal 1 as `h`'s formal 0, the sink. Function 1's call 7 of `k` discharges the guard;
    /// function 3's call 8 has no row. Each passes a source as `k`'s formal 1. Today's query
    /// enters `h` from both.
    #[test]
    fn conditional_call_not_entered_from_failing_caller() {
        let (k, h, e) = (FunctionId::new(5), FunctionId::new(H), Path::empty());
        let mut facts = cond_facts(
            &[(5, 6)],
            vec![
                on(1, arg(7, 1), TaintDirection::Forward),
                on(3, arg(8, 1), TaintDirection::Forward),
                on(H, formal(0), TaintDirection::Backward),
            ],
        );
        facts.formal_param.extend([
            (k, formal(0), FormalType::Shared),
            (k, formal(1), FormalType::Shared),
        ]);
        facts.call.extend([(at(1, 7), k), (at(3, 8), k)]);
        facts.assign = vec![(k, arg(6, 0), e, formal(1), e)];
        facts.cond_call = vec![(k, InsnId::new(6), h, CondId(2))];
        facts.cond_guard.push(guard_row(5, 2, formal(0)));
        facts.settle = vec![discharge(1, 7, 2)];
        assert_eq!(
            found(&facts),
            [(vx(1, arg(7, 1)), vx(H, formal(0)))],
            "the conditional call is entered only from the caller that meets its condition"
        );
    }
}
