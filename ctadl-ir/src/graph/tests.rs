use std::cmp::max;
use std::collections::{HashMap, HashSet};

use super::sweep::{
    BlockSuccessors, RETAINED_PENDING, SweepScratch, SweepSearch, sweep_annotated_paths_from_set,
};
use super::*;

pub(super) struct TestGraph {
    num_nodes: usize,
    start_node: usize,
    successors: HashMap<usize, Vec<usize>>,
    predecessors: HashMap<usize, Vec<usize>>,
}

impl TestGraph {
    pub(super) fn new(start_node: usize, edges: &[(usize, usize)]) -> Self {
        let mut graph = TestGraph {
            num_nodes: start_node + 1,
            start_node,
            successors: HashMap::default(),
            predecessors: HashMap::default(),
        };
        for &(source, target) in edges {
            graph.num_nodes = max(graph.num_nodes, source + 1);
            graph.num_nodes = max(graph.num_nodes, target + 1);
            graph.successors.entry(source).or_default().push(target);
            graph.predecessors.entry(target).or_default().push(source);
        }
        for node in 0..graph.num_nodes {
            graph.successors.entry(node).or_default();
            graph.predecessors.entry(node).or_default();
        }
        graph
    }
}

impl DirectedGraph for TestGraph {
    type Node = usize;

    fn num_nodes(&self) -> usize {
        self.num_nodes
    }
}

impl StartNode for TestGraph {
    fn start_node(&self) -> usize {
        self.start_node
    }
}

impl Predecessors for TestGraph {
    fn predecessors(&self, node: usize) -> impl Iterator<Item = Self::Node> {
        self.predecessors[&node].iter().cloned()
    }
}

impl Successors for TestGraph {
    fn successors(&self, node: usize) -> impl Iterator<Item = Self::Node> {
        self.successors[&node].iter().cloned()
    }
}

// A label-free view: every edge carries `()`. Enough to exercise the annotated
// search with annotations that don't care about edge labels.
impl LabeledSuccessors for TestGraph {
    type Label = ();

    fn labeled_successors(&self, node: usize) -> impl Iterator<Item = (Self::Node, ())> {
        self.successors[&node].iter().map(|&n| (n, ()))
    }
}

#[test]
fn find_path_to_set_reaches_a_target() {
    // 0 -> 1 -> 2 -> 3, plus a 0 -> 4 branch.
    let g = TestGraph::new(0, &[(0, 1), (1, 2), (2, 3), (0, 4)]);

    // Reaches a target in the set; the returned path ends at that target.
    let path = find_path_to_set(&g, 0, |n| n == 3 || n == 4).expect("path exists");
    assert_eq!(*path.first().unwrap(), 0);
    let end = *path.last().unwrap();
    assert!(end == 3 || end == 4);
    // Path is a real walk: each step is a successor of the previous.
    for w in path.windows(2) {
        assert!(g.successors(w[0]).any(|s| s == w[1]));
    }

    // No reachable target -> None.
    assert!(find_path_to_set(&g, 4, |n| n == 3).is_none());

    // start is itself a target -> trivial single-node path.
    assert_eq!(find_path_to_set(&g, 2, |n| n == 2), Some(vec![2]));

    // Single-target predicate recovers `find_path`.
    assert_eq!(find_path_to_set(&g, 0, |n| n == 3), find_path(&g, 0, 3));
}

/// Counts the number of edges traversed to reach a node.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Hops(usize);

impl Annotation<TestGraph> for Hops {
    fn start() -> Self {
        Hops(0)
    }
    fn expand(&self, _graph: &TestGraph, _from: usize, _label: &(), _to: usize) -> Option<Self> {
        Some(Hops(self.0 + 1))
    }
}

/// Counts hops but refuses to expand past a budget of 2 edges, pruning any
/// deeper edge.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Budget(usize);

impl Annotation<TestGraph> for Budget {
    fn start() -> Self {
        Budget(0)
    }
    fn expand(&self, _graph: &TestGraph, _from: usize, _label: &(), _to: usize) -> Option<Self> {
        if self.0 >= 2 {
            None
        } else {
            Some(Budget(self.0 + 1))
        }
    }
}

#[test]
fn find_annotated_path_threads_annotation() {
    // 0 -> 1 -> 2 -> 3.
    let g = TestGraph::new(0, &[(0, 1), (1, 2), (2, 3)]);

    let path = find_annotated_path_to_set(&g, 0, |n, _a: &Hops| n == 3).expect("path exists");
    let nodes: Vec<usize> = path.iter().map(|(n, _)| *n).collect();
    assert_eq!(nodes, vec![0, 1, 2, 3]);
    // The annotation counts edges traversed: 0 hops at the start, 3 at the goal.
    let hops: Vec<usize> = path.iter().map(|(_, Hops(h))| *h).collect();
    assert_eq!(hops, vec![0, 1, 2, 3]);

    // start is itself a target -> trivial single-node path carrying the start
    // annotation.
    let trivial = find_annotated_path_to_set(&g, 2, |n, _a: &Hops| n == 2);
    assert_eq!(trivial, Some(vec![(2, Hops(0))]));
}

#[test]
fn find_annotated_path_target_depends_on_annotation() {
    // Two routes to the goal 4: a short one 0 -> 1 -> 4 (2 hops) and a long one
    // 0 -> 2 -> 3 -> 4 (3 hops).
    let g = TestGraph::new(0, &[(0, 1), (1, 4), (0, 2), (2, 3), (3, 4)]);

    // Accept the goal only when reached in exactly 3 hops. A node-keyed search
    // would mark node 4 visited via the 2-hop route and give up; keying on
    // `(node, annotation)` lets the 3-hop route through.
    let path =
        find_annotated_path_to_set(&g, 0, |n, Hops(h)| n == 4 && *h == 3).expect("path exists");
    let nodes: Vec<usize> = path.iter().map(|(n, _)| *n).collect();
    assert_eq!(nodes, vec![0, 2, 3, 4]);
    assert_eq!(path.last().unwrap().1, Hops(3));
}

#[test]
fn find_annotated_path_expand_prunes_edges() {
    // 0 -> 1 -> 2 -> 3.
    let g = TestGraph::new(0, &[(0, 1), (1, 2), (2, 3)]);

    // Within budget: node 2 sits 2 hops out and is reachable.
    let path = find_annotated_path_to_set(&g, 0, |n, _a: &Budget| n == 2).expect("path exists");
    assert_eq!(
        path.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );

    // Node 3 needs a 3rd edge, which the budget prunes -> unreachable.
    assert!(find_annotated_path_to_set(&g, 0, |n, _a: &Budget| n == 3).is_none());
}

/// An edge label mirroring the taint use case: an edge is a call, a return, or
/// an intraprocedural step. Calls and returns are tagged with the call site so a
/// return can be matched against the call that must have opened it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Edge {
    Call(u32),
    Return(u32),
    Intra,
}

/// A graph whose edges carry an [`Edge`] label.
#[derive(Clone)]
struct LabeledGraph {
    num_nodes: usize,
    successors: HashMap<usize, Vec<(usize, Edge)>>,
    /// The block of each node, for the sweep search: the node itself unless a test sets it.
    blocks: Vec<u32>,
    num_blocks: u32,
}

impl LabeledGraph {
    fn new(num_nodes: usize, edges: &[(usize, usize, Edge)]) -> Self {
        let mut successors: HashMap<usize, Vec<(usize, Edge)>> = HashMap::default();
        for node in 0..num_nodes {
            successors.entry(node).or_default();
        }
        for &(src, dst, label) in edges {
            successors.entry(src).or_default().push((dst, label));
        }
        Self {
            num_nodes,
            successors,
            blocks: (0..num_nodes as u32).collect(),
            num_blocks: num_nodes as u32,
        }
    }

    /// The same graph with `block(node)` the block of each node, out of `num_blocks`.
    fn with_blocks(mut self, num_blocks: u32, block: impl Fn(usize) -> u32) -> Self {
        self.blocks = (0..self.num_nodes).map(block).collect();
        self.num_blocks = num_blocks;
        self
    }
}

impl DirectedGraph for LabeledGraph {
    type Node = usize;

    fn num_nodes(&self) -> usize {
        self.num_nodes
    }
}

impl LabeledSuccessors for LabeledGraph {
    type Label = Edge;

    fn labeled_successors(&self, node: usize) -> impl Iterator<Item = (Self::Node, Edge)> {
        self.successors[&node].iter().cloned()
    }
}

/// The call stack accumulated along a path. A `Return(s)` edge is only
/// traversable when `s` matches the call on top of the stack, so the search only
/// admits realizable (call/return-balanced) paths.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct CallStack(Vec<u32>);

impl Annotation<LabeledGraph> for CallStack {
    fn start() -> Self {
        CallStack(Vec::new())
    }

    fn expand(
        &self,
        _graph: &LabeledGraph,
        _from: usize,
        label: &Edge,
        _to: usize,
    ) -> Option<Self> {
        match label {
            Edge::Intra => Some(self.clone()),
            Edge::Call(site) => {
                let mut stack = self.0.clone();
                stack.push(*site);
                Some(CallStack(stack))
            }
            Edge::Return(site) => match self.0.last() {
                // A return must match the call on top of the stack; a mismatch
                // is an unrealizable path and prunes the edge.
                Some(top) if top == site => {
                    let mut stack = self.0.clone();
                    stack.pop();
                    Some(CallStack(stack))
                }
                Some(_) => None,
                // Returning with nothing on the stack is allowed: we may enter a
                // callee and return to an unknown caller.
                None => Some(self.clone()),
            },
        }
    }
}

#[test]
fn find_annotated_path_matches_calls_and_returns() {
    // Balanced route 0 =call1=> 1 -> 2 =return1=> 3, plus a shortcut
    // 1 =return2=> 3 whose return does not match the pending call1.
    let g = LabeledGraph::new(
        4,
        &[
            (0, 1, Edge::Call(1)),
            (1, 2, Edge::Intra),
            (2, 3, Edge::Return(1)),
            (1, 3, Edge::Return(2)),
        ],
    );

    // The mismatched shortcut edge is pruned, so the only path to 3 is the
    // balanced one, and it arrives with an empty (balanced) stack.
    let path = find_annotated_path_to_set(&g, 0, |n, _s: &CallStack| n == 3).expect("path exists");
    let nodes: Vec<usize> = path.iter().map(|(n, _)| *n).collect();
    assert_eq!(nodes, vec![0, 1, 2, 3]);
    assert_eq!(path.last().unwrap().1, CallStack(vec![]));
}

#[test]
fn find_annotated_path_prunes_unrealizable_only_route() {
    // The only route to 3 opens call1 but returns via a mismatched return2.
    let g = LabeledGraph::new(4, &[(0, 1, Edge::Call(1)), (1, 3, Edge::Return(2))]);

    // No realizable path reaches 3.
    assert!(find_annotated_path_to_set(&g, 0, |n, _s: &CallStack| n == 3).is_none());

    // But node 1 (reached with call1 still pending) is fine.
    let path = find_annotated_path_to_set(&g, 0, |n, _s: &CallStack| n == 1).expect("path exists");
    assert_eq!(path.last().unwrap().1, CallStack(vec![1]));
}

/// A lazy view of [`LabeledGraph`]: edges are computed on demand from the
/// successor table, exercising the [`LazySuccessors`] search path.
impl LazySuccessors for LabeledGraph {
    type Node = usize;
    type Label = Edge;

    fn labeled_successors(&self, node: &usize) -> Vec<(usize, Edge)> {
        self.successors[node].clone()
    }
}

/// One-bit call/return matching, the taint use case: a return is only
/// traversable when no call is pending.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Pending {
    Free,
    InCall,
}

impl LazyAnnotation<LabeledGraph> for Pending {
    fn start() -> Self {
        Pending::Free
    }

    fn expand(
        &self,
        _graph: &LabeledGraph,
        _from: &usize,
        label: &Edge,
        _to: &usize,
    ) -> Option<Self> {
        match label {
            Edge::Intra => Some(*self),
            Edge::Call(_) => Some(Pending::InCall),
            Edge::Return(_) => match self {
                Pending::Free => Some(Pending::Free),
                Pending::InCall => None,
            },
        }
    }
}

/// Two starts, 0 and 1, converge on 2, which fans out to 3 and 4; 5 is reachable only through
/// an unrealizable call-then-return route, 2 =call=> 6 =return=> 5.
fn converging_graph() -> LabeledGraph {
    LabeledGraph::new(
        7,
        &[
            (0, 2, Edge::Intra),
            (1, 2, Edge::Intra),
            (2, 3, Edge::Intra),
            (2, 4, Edge::Intra),
            (2, 6, Edge::Call(9)),
            (6, 5, Edge::Return(9)),
        ],
    )
}

/// 0 =call=> 1 =return=> 2 is unrealizable, but 3 -> 1 reaches 1 `Free`, and from that state
/// the return to 2 is traversable: 1 is reached under two annotations, and only the `Free` one
/// reaches 2.
fn revisiting_graph() -> LabeledGraph {
    LabeledGraph::new(
        4,
        &[
            (0, 1, Edge::Call(7)),
            (3, 1, Edge::Intra),
            (1, 2, Edge::Return(7)),
        ],
    )
}

/// The chain 0 -> 1 -> ... -> n-1, every node in its own block.
fn chain_graph(n: usize) -> LabeledGraph {
    let edges: Vec<(usize, usize, Edge)> = (0..n - 1).map(|i| (i, i + 1, Edge::Intra)).collect();
    LabeledGraph::new(n, &edges)
}

/// The node of each target, in order.
fn target_nodes<A>(search: &AnnotatedSetSearch<usize, Edge, A>) -> Vec<usize> {
    search
        .targets
        .iter()
        .map(|&t| search.states[t as usize].node)
        .collect()
}

/// Every state, `(node, annotation, parent, edge)`, in order, to compare two searches.
fn state_record(
    search: &AnnotatedSetSearch<usize, Edge, Pending>,
) -> Vec<(usize, Pending, Option<u32>, Option<Edge>)> {
    search
        .states
        .iter()
        .map(|s| (s.node, s.annot, s.parent, s.edge))
        .collect()
}

/// The `(node, annotation)` of every state.
fn reached(search: &AnnotatedSetSearch<usize, Edge, Pending>) -> HashSet<(usize, Pending)> {
    search.states.iter().map(|s| (s.node, s.annot)).collect()
}

#[test]
fn find_annotated_paths_from_set_shares_visited_and_finds_all_targets() {
    let g = converging_graph();

    let targets = [3usize, 4, 5];
    let search = find_annotated_paths_from_set(&g, [0usize, 1], |n, _a: &Pending| {
        Visit::target_if(targets.contains(n))
    });

    // 3 and 4 are found; 5 is pruned (return while a call is pending).
    assert_eq!(target_nodes(&search), vec![3, 4]);

    // Each target's path starts at one of the starts and is a real walk.
    for &t in &search.targets {
        let path = search.path_to(t);
        let first = search.states[path[0] as usize].node;
        assert!(first == 0 || first == 1);
        for w in path.windows(2) {
            let from = search.states[w[0] as usize].node;
            let to = search.states[w[1] as usize].node;
            assert!(g.successors[&from].iter().any(|(s, _)| *s == to));
            // The traversed edge label is recorded on the child state.
            assert!(search.states[w[1] as usize].edge.is_some());
        }
    }

    // The visited set is shared across starts: node 2 (and everything past it)
    // is explored once, so the state count stays linear in the reachable
    // subgraph. Reached states: 0, 1, 2, 3, 4, 6 (5 is pruned).
    assert_eq!(search.states.len(), 6);

    // A start that is itself a target is reported as a trivial path.
    let search =
        find_annotated_paths_from_set(&g, [3usize], |n, _a: &Pending| Visit::target_if(*n == 3));
    assert_eq!(search.targets.len(), 1);
    assert_eq!(search.path_to(search.targets[0]).len(), 1);

    // Stopping at the first target returns it alone, before the whole
    // reachable space is explored.
    let search = find_annotated_paths_from_set(&g, [0usize, 1], |n, _a: &Pending| {
        let target = targets.contains(n);
        Visit {
            target,
            stop: target,
        }
    });
    assert_eq!(target_nodes(&search), vec![3]);
    assert!(search.states.len() < 6);
    let path = search.path_to(search.targets[0]);
    assert_eq!(search.states[*path.last().unwrap() as usize].node, 3);

    // Stopping once both reachable targets are seen returns both.
    let mut seen = Vec::new();
    let search = find_annotated_paths_from_set(&g, [0usize, 1], |n, _a: &Pending| {
        let target = targets.contains(n);
        if target {
            seen.push(*n);
        }
        Visit {
            target,
            stop: seen.contains(&3) && seen.contains(&4),
        }
    });
    assert_eq!(target_nodes(&search), vec![3, 4]);
    assert_eq!(seen, vec![3, 4]);

    // A start that is a target can stop the search before anything is expanded.
    let search = find_annotated_paths_from_set(&g, [3usize, 0], |n, _a: &Pending| Visit {
        target: *n == 3,
        stop: *n == 3,
    });
    assert_eq!(target_nodes(&search), vec![3]);
    assert_eq!(search.states.len(), 1);
}

#[test]
fn find_annotated_paths_from_set_revisits_node_under_new_annotation() {
    let g = revisiting_graph();

    let search =
        find_annotated_paths_from_set(&g, [0usize, 3], |n, _a: &Pending| Visit::target_if(*n == 2));
    assert_eq!(search.targets.len(), 1);
    let path = search.path_to(search.targets[0]);
    let nodes: Vec<usize> = path
        .iter()
        .map(|&i| search.states[i as usize].node)
        .collect();
    assert_eq!(nodes, vec![3, 1, 2]);
    // Node 1 appears twice among the states: once InCall (from 0), once Free
    // (from 3).
    let annots_at_1: Vec<Pending> = search
        .states
        .iter()
        .filter(|s| s.node == 1)
        .map(|s| s.annot)
        .collect();
    assert_eq!(annots_at_1.len(), 2);
}

#[test]
fn find_path_to_set_handles_deep_graph() {
    // A long linear chain: 0 -> 1 -> ... -> N. A recursive DFS would overflow
    // the stack here; the iterative implementation must not.
    const N: usize = 200_000;
    let edges: Vec<(usize, usize)> = (0..N).map(|i| (i, i + 1)).collect();
    let g = TestGraph::new(0, &edges);

    let path = find_path_to_set(&g, 0, |n| n == N).expect("path exists");
    assert_eq!(*path.first().unwrap(), 0);
    assert_eq!(*path.last().unwrap(), N);
    assert_eq!(path.len(), N + 1);

    // Unreachable target in a deep graph still terminates with None.
    let g2 = TestGraph::new(0, &(0..N).map(|i| (i, i + 1)).collect::<Vec<_>>());
    assert!(find_path_to_set(&g2, 0, |n| n == N + 5).is_none());
}

impl BlockSuccessors for LabeledGraph {
    fn num_blocks(&self) -> u32 {
        self.num_blocks
    }

    fn block(&self, node: &usize) -> u32 {
        self.blocks[*node]
    }
}

/// A graph of `n` nodes and `3 n` edges of every kind, from a fixed pseudo-random sequence.
fn tangled_graph(n: usize) -> LabeledGraph {
    let mut x: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move |m: usize| {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((x >> 33) as usize) % m
    };
    let edges: Vec<(usize, usize, Edge)> = (0..3 * n)
        .map(|_| {
            let label = match next(4) {
                0 => Edge::Call(next(3) as u32),
                1 => Edge::Return(next(3) as u32),
                _ => Edge::Intra,
            };
            (next(n), next(n), label)
        })
        .collect();
    LabeledGraph::new(n, &edges)
}

/// The sweep search with the `(node, annotation)` pair as the key, checked by
/// [`check_sweep`].
fn sweep(
    g: &LabeledGraph,
    scratch: &mut SweepScratch,
    starts: &[usize],
    visit: impl FnMut(&usize, &Pending) -> Visit,
) -> SweepSearch<usize, Edge, Pending> {
    let found =
        sweep_annotated_paths_from_set(g, scratch, starts.iter().copied(), |n, a| (*n, *a), visit);
    check_sweep(g, scratch, starts, &found);
    found
}

/// What every sweep search guarantees: each state appears once, a parent is recorded before
/// its child, a start has no parent and every other state has the edge it was reached by, and
/// the scratch is empty afterwards.
fn check_sweep(
    g: &LabeledGraph,
    scratch: &SweepScratch,
    starts: &[usize],
    found: &SweepSearch<usize, Edge, Pending>,
) {
    let states = &found.search.states;
    let mut seen = HashSet::new();
    for (i, st) in states.iter().enumerate() {
        assert!(seen.insert((st.node, st.annot)), "state {i} appears twice");
        match (st.parent, st.edge) {
            (None, None) => {
                assert!(starts.contains(&st.node));
                assert_eq!(st.annot, Pending::Free);
            }
            (Some(p), Some(edge)) => {
                assert!((p as usize) < i, "parent {p} is not before state {i}");
                let from = states[p as usize].node;
                assert!(g.successors[&from].contains(&(st.node, edge)));
            }
            _ => panic!("state {i} has a parent without an edge, or an edge without a parent"),
        }
    }
    for &t in &found.search.targets {
        assert!((t as usize) < states.len());
    }
    assert!(scratch.is_clear());
}

/// Everything the search found, in order, to compare two searches.
fn sweep_record(
    found: &SweepSearch<usize, Edge, Pending>,
) -> (
    Vec<(usize, Pending, Option<u32>, Option<Edge>)>,
    Vec<u32>,
    u32,
    u64,
) {
    (
        state_record(&found.search),
        found.search.targets.clone(),
        found.sweeps,
        found.block_visits,
    )
}

#[test]
fn sweep_follows_forward_edges_in_the_same_sweep() {
    let g = LabeledGraph::new(
        7,
        &[
            (0, 5, Edge::Intra),
            (0, 1, Edge::Intra),
            (1, 2, Edge::Intra),
            (5, 6, Edge::Intra),
            (6, 3, Edge::Intra),
        ],
    );
    let mut scratch = SweepScratch::new(g.num_blocks);
    let found = sweep(&g, &mut scratch, &[0], |_, _| Visit::target_if(false));
    let order: Vec<usize> = found.search.states.iter().map(|s| s.node).collect();
    // Breadth-first would give [0, 5, 1, 6, 2, 3]. 2 is ahead of 5 and found from 1 in the
    // same sweep; 3 is behind 6, so it waits for the second.
    assert_eq!(order, vec![0, 5, 1, 2, 6, 3]);
    assert_eq!(found.sweeps, 2);
    assert_eq!(found.block_visits, 6);
}

#[test]
fn one_block_is_discovery_order() {
    for (g, starts, targets) in [
        (converging_graph(), vec![0, 1], vec![3, 4, 5]),
        (revisiting_graph(), vec![0, 3], vec![2]),
    ] {
        let g = g.with_blocks(1, |_| 0);
        let mut scratch = SweepScratch::new(1);
        let visit = |n: &usize, _: &Pending| Visit::target_if(targets.contains(n));
        let found = sweep(&g, &mut scratch, &starts, visit);
        let bfs = find_annotated_paths_from_set(&g, starts.iter().copied(), visit);
        assert_eq!(state_record(&found.search), state_record(&bfs));
        assert_eq!(found.search.targets, bfs.targets);
        assert_eq!(found.sweeps, 1);
    }
}

#[test]
fn sweep_reaches_what_breadth_first_reaches() {
    let cases = [
        (converging_graph(), vec![0, 1]),
        (revisiting_graph(), vec![0, 3]),
        (tangled_graph(60), vec![0, 7, 3, 7]),
        (tangled_graph(200), vec![5]),
    ];
    for (g, starts) in cases {
        let n = g.num_nodes;
        let block_fns: [(u32, &dyn Fn(usize) -> u32); 4] = [
            (n as u32, &|i| i as u32),
            (n as u32, &|i| (n - 1 - i) as u32),
            (1, &|_| 0),
            (5, &|i| (i % 5) as u32),
        ];
        let reference = reached(&find_annotated_paths_from_set(
            &g,
            starts.iter().copied(),
            |_, _: &Pending| Visit::target_if(false),
        ));
        for (num_blocks, block) in block_fns {
            let g = g.clone().with_blocks(num_blocks, block);
            let mut scratch = SweepScratch::new(num_blocks);
            let found = sweep(&g, &mut scratch, &starts, |_, _| Visit::target_if(false));
            assert_eq!(reached(&found.search), reference);
            assert_eq!(found.search.states.len(), reference.len());
        }
    }
}

#[test]
fn sweep_stops_at_discovery() {
    // In block order 3 and 4 are found in that order whatever the blocks are, since both are
    // found from 2's one expansion.
    let g = converging_graph().with_blocks(7, |i| [6, 5, 4, 0, 1, 3, 2][i]);
    let targets = [3usize, 4, 5];
    let mut scratch = SweepScratch::new(7);

    // The first target stops the search: it is the last state, and nothing after it is
    // discovered.
    let first = sweep(&g, &mut scratch, &[0, 1], |n, _| {
        let target = targets.contains(n);
        Visit {
            target,
            stop: target,
        }
    });
    assert_eq!(target_nodes(&first.search), vec![3]);
    assert_eq!(
        *first.search.targets.last().unwrap() as usize + 1,
        first.search.states.len()
    );

    // The last wanted target stops it.
    let mut seen = Vec::new();
    let last = sweep(&g, &mut scratch, &[0, 1], |n, _| {
        let target = targets.contains(n);
        if target {
            seen.push(*n);
        }
        Visit {
            target,
            stop: seen.contains(&3) && seen.contains(&4),
        }
    });
    assert_eq!(target_nodes(&last.search), vec![3, 4]);
    assert_eq!(
        *last.search.targets.last().unwrap() as usize + 1,
        last.search.states.len()
    );

    // A start that is a target and stops leaves one state, and nothing is expanded.
    let start = sweep(&g, &mut scratch, &[3, 0], |n, _| Visit {
        target: *n == 3,
        stop: *n == 3,
    });
    assert_eq!(target_nodes(&start.search), vec![3]);
    assert_eq!(start.search.states.len(), 1);
    assert_eq!(start.sweeps, 0);

    // After a search stopped with work pending in several blocks, the same scratch answers as
    // a fresh one.
    let stopped = sweep(&g, &mut scratch, &[0, 1], |n, _| Visit {
        target: *n == 2,
        stop: *n == 2,
    });
    assert_eq!(target_nodes(&stopped.search), vec![2]);
    let all = |n: &usize, _: &Pending| Visit::target_if(targets.contains(n));
    let reused = sweep(&g, &mut scratch, &[0, 1], all);
    let fresh = sweep(&g, &mut SweepScratch::new(7), &[0, 1], all);
    assert_eq!(sweep_record(&reused), sweep_record(&fresh));
    assert_eq!(target_nodes(&reused.search), vec![3, 4]);
}

#[test]
fn sweep_cost_does_not_grow_with_blocks() {
    // A chain 0 -> 1 -> ... -> n-1 where each edge goes to a lower block, among a million
    // blocks: one sweep per node, each a single block visit, and finding the next block costs
    // a few bitmap words per visit, not a scan of the blocks.
    let n = 1000;
    let num_blocks = 1_000_000;
    let g = chain_graph(n).with_blocks(num_blocks, |i| (n - 1 - i) as u32);
    let mut scratch = SweepScratch::new(num_blocks);
    let found = sweep(&g, &mut scratch, &[0], |_, _| Visit::target_if(false));
    assert_eq!(found.search.states.len(), n);
    assert_eq!(found.sweeps as usize, n);
    assert_eq!(found.block_visits as usize, n);
    assert!(
        found.block_steps <= 16 * n as u64,
        "{} steps to find the next block",
        found.block_steps
    );

    // A large search does not leave its memory in the scratch: after it, a one-state search
    // leaves what it leaves in a fresh scratch.
    let big = RETAINED_PENDING * 4;
    let g = chain_graph(big);
    let mut scratch = SweepScratch::new(g.num_blocks);
    let found = sweep(&g, &mut scratch, &[0], |_, _| Visit::target_if(false));
    assert_eq!(found.search.states.len(), big);
    let one = sweep(&g, &mut scratch, &[big - 1], |_, _| Visit::target_if(false));
    assert_eq!(one.search.states.len(), 1);
    let mut fresh = SweepScratch::new(g.num_blocks);
    sweep(&g, &mut fresh, &[big - 1], |_, _| Visit::target_if(false));
    assert_eq!(scratch.retained_capacity(), fresh.retained_capacity());
    assert!(scratch.retained_capacity() <= RETAINED_PENDING);
}

/// A call's outcome, guessed at the call: a `Call(c)` edge forks a state into one per outcome,
/// `2c` and `2c + 1`, and a `Return(r)` edge is traversable only by the outcome `r`, or with
/// no call open.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Outcome(Option<u32>);

impl LazyAnnotation<LabeledGraph> for Outcome {
    fn start() -> Self {
        Outcome(None)
    }

    /// The first outcome only; the search asks [`expand_into`](Self::expand_into) for both.
    fn expand(&self, graph: &LabeledGraph, from: &usize, label: &Edge, to: &usize) -> Option<Self> {
        let mut out = Vec::new();
        self.expand_into(graph, from, label, to, &mut out);
        out.first().copied()
    }

    fn expand_into(
        &self,
        _graph: &LabeledGraph,
        _from: &usize,
        label: &Edge,
        _to: &usize,
        out: &mut Vec<Self>,
    ) {
        match *label {
            Edge::Intra => out.push(*self),
            Edge::Call(c) => out.extend([Outcome(Some(2 * c)), Outcome(Some(2 * c + 1))]),
            Edge::Return(r) => {
                if self.0.is_none_or(|o| o == r) {
                    out.push(Outcome(None));
                }
            }
        }
    }
}

#[test]
fn sweep_follows_each_annotation_an_edge_yields() {
    // 0 =call 5=> 1 forks into outcomes 10 and 11. From 1, the return 10 to 2 is taken by
    // outcome 10 only, the return 11 to 3 by 11 only, the return 12 to 5 by neither, and the
    // step to 4 by both. 6 =call 5=> 1 yields the two states 1 already has.
    let g = LabeledGraph::new(
        7,
        &[
            (0, 1, Edge::Call(5)),
            (1, 2, Edge::Return(10)),
            (1, 3, Edge::Return(11)),
            (1, 5, Edge::Return(12)),
            (1, 4, Edge::Intra),
            (6, 1, Edge::Call(5)),
        ],
    );
    let none = Outcome(None);
    let (o10, o11) = (Outcome(Some(10)), Outcome(Some(11)));
    let expected = vec![
        (0, none, None, None),
        (6, none, None, None),
        (1, o10, Some(0), Some(Edge::Call(5))),
        (1, o11, Some(0), Some(Edge::Call(5))),
        (2, none, Some(2), Some(Edge::Return(10))),
        (4, o10, Some(2), Some(Edge::Intra)),
        (3, none, Some(3), Some(Edge::Return(11))),
        (4, o11, Some(3), Some(Edge::Intra)),
    ];
    let record = |states: &[SearchState<usize, Edge, Outcome>]| -> Vec<_> {
        states
            .iter()
            .map(|s| (s.node, s.annot, s.parent, s.edge))
            .collect()
    };

    // Every node in its own block, ascending, so one sweep finds the states in that order.
    let mut scratch = SweepScratch::new(g.num_blocks);
    let found = sweep_annotated_paths_from_set(
        &g,
        &mut scratch,
        [0, 6],
        |n, a: &Outcome| (*n, *a),
        |n, _| Visit::target_if(*n == 2 || *n == 3),
    );
    assert_eq!(record(&found.search.states), expected);
    assert_eq!(target_nodes(&found.search), vec![2, 3]);
    assert!(scratch.is_clear());

    // Breadth-first reaches the same states.
    let bfs = find_annotated_paths_from_set(&g, [0, 6], |_, _: &Outcome| Visit::target_if(false));
    let states = |states: &[SearchState<usize, Edge, Outcome>]| -> HashSet<(usize, Outcome)> {
        states.iter().map(|s| (s.node, s.annot)).collect()
    };
    assert_eq!(states(&bfs.states), states(&found.search.states));
}
