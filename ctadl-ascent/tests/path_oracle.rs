//! The path oracle: an exact judge of the query against an index's tables alone.
//!
//! The query is right when the (source, sink) pairs it reports are exactly those joined by a
//! path of the taint graph that is *consistent* with the index's conditions (`docs/query.md`,
//! `Paths`). This binary decides that from the definition, with none of the query's code for it
//! (contexts, interning, antichains, memoized transitions, the compact graph):
//!
//! 1. [`Graph`] is a naive taint graph built straight from the rows of [`QueryFacts`], in hash
//!    maps keyed by `(function, variable)`. Its unconditional steps restate the query's base
//!    step rules (`src/query_engine/compact.rs`, `successors_cut`), which are not what this
//!    judges; its conditional steps come from `cond_edge` and `cond_call`, each carrying its
//!    condition.
//! 2. [`consistent`] decides, for a whole path, whether it is consistent. It is the part to
//!    vet: it follows the definition clause by clause, taking `settle` rows as given.
//! 3. [`Exact`] decides which sinks a consistent path from each source reaches, with no bound.
//!    It searches the states of a path under the query's call/return discipline
//!    ([`state_after`], as `src/query_engine/search.rs`'s: a `Call` enters `Restricted`, a
//!    `Return` is taken only while `Free`, a `Global` step resets to `Free`). It keeps, for the
//!    frame the path is in, the guards it owes or the guards that can hold, a finite summary
//!    that is enough to decide [`consistent`]. Each pair it reports comes with a witness path,
//!    which [`consistent`] must accept.
//! 4. [`Enumeration`] walks every path up to a length bound and judges each with
//!    [`consistent`]. It cross-checks [`Exact`]: every pair it finds, the exact check must find.
//!
//! The inputs ([`Input`]) are (a) tables generated at random within the tables' invariants
//! ([`random_tables`]), (b) hand-edited tables ([`hand_edited_tables`]), and (c) indexes of
//! the `.tnt` corpus and of small generated programs ([`corpus`], [`generated_programs`]),
//! each indexed in both [`CondMode`]s: Cartesian mode's coarser conditions are what the index
//! saves in that mode, and the query must honour them as saved.
//!
//! Readings of the definition where it leaves a choice are marked "Reading:" below.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::PathBuf;

use ctadl_ascent::codegen::flowy;
use ctadl_ascent::facts::{
    CallTargetObjectKind, CondId, FlowEdge, FlowVariable, FlowVertex, FormalIndex, FormalType,
    FunctionId, GlobalId, GuardKind, InsnId, InsnSiteId, Label, PackedInsnSiteId, Path,
    RETURN_INDEX, TaintDirection, TaintLevel, TaintState, schema,
};
use ctadl_ascent::index_engine::{CondMode, IndexConfig};
use ctadl_ascent::models::portcullis::{QuerySpec, parse::parse_program};
use ctadl_ascent::query_engine::path_oracle::{
    Conditions, Graph, Guard, Key, Node, Step, Vertex, consistent, path_failure, show_steps,
    show_vertex, state_after,
};
use ctadl_ascent::query_engine::search::ObjectScope;
use ctadl_ascent::query_engine::{QueryEndpoint, QueryFacts, merge_endpoints, taint_analysis};

// ---------------------------------------------------------------------------------------------
// Path enumeration
// ---------------------------------------------------------------------------------------------

/// A (source, sink) pair: the source's start vertex and level, and the sink vertex.
type Pair = ((Key, Path, TaintLevel), Vertex);

/// Every path of the taint graph from one source, up to `bound` steps.
struct Enumeration<'g, 'a> {
    graph: &'g Graph<'a>,
    conds: &'g Conditions,
    sinks: HashSet<Vertex>,
    bound: usize,
    start: Node,
    /// Whether the start's vertex is a sink's: a path back to it counts only after a step
    /// across a call or a global step (as the query's "home" states).
    start_is_sink: bool,
    steps: Vec<Step>,
    /// The sinks reached by a consistent path, with the first such path's steps.
    found: HashMap<Vertex, Vec<Step>>,
    /// Steps taken, a budget against a blowup.
    work: u64,
}

/// The most steps one input's enumeration may take before the oracle gives up on it.
const WORK_BUDGET: u64 = 50_000_000;

impl Enumeration<'_, '_> {
    /// Whether `node`, reached with `home` (no step across a call or global step since the
    /// start), is a target: a sink vertex, other than the start's own vertex on a route back
    /// home.
    fn is_target(&self, node: &Node, home: bool) -> bool {
        let v = (node.key, node.path);
        self.sinks.contains(&v) && !(home && v == (self.start.key, self.start.path))
    }

    /// Extends the path at `node`, in `state`, with every step the discipline allows.
    ///
    /// The one pruning: a path does not come back to a node it is already on, with the same
    /// `home`, within one frame (no `Call`, `Return` or `Global` step since). Such a loop has
    /// only `Intra` steps, so cutting it leaves every frame and every crossing as it was and
    /// drops only conditions; a consistent path with the loop is consistent without it, and
    /// reaches the same sinks. A loop across a crossing is kept: it changes the frames.
    fn extend(
        &mut self,
        node: Node,
        state: TaintState,
        home: bool,
        frame_nodes: &mut Vec<(Node, bool)>,
    ) {
        if self.steps.len() == self.bound {
            return;
        }
        for step in self.graph.steps(&node) {
            self.work += 1;
            assert!(
                self.work < WORK_BUDGET,
                "the enumeration from {:?} blew its budget",
                self.start
            );
            let Some(state2) = state_after(state, &step.edge) else {
                continue;
            };
            let home2 = home && !step.across;
            let crossing = step.edge != FlowEdge::Intra;
            if !crossing && frame_nodes.contains(&(step.to, home2)) {
                continue;
            }
            self.steps.push(step);
            let v = (step.to.key, step.to.path);
            if self.is_target(&step.to, home2)
                && !self.found.contains_key(&v)
                && consistent(&self.start, &self.steps, self.conds)
            {
                self.found.insert(v, self.steps.clone());
            }
            let mut fresh = vec![(step.to, home2)];
            let nodes = if crossing {
                &mut fresh
            } else {
                &mut *frame_nodes
            };
            if !crossing {
                nodes.push((step.to, home2));
            }
            self.extend(step.to, state2, home2, nodes);
            if !crossing {
                frame_nodes.pop();
            }
            self.steps.pop();
        }
    }
}

/// The sink vertices of `facts`, and its sources as start nodes, each once.
fn sinks_and_starts(facts: &QueryFacts) -> (HashSet<Vertex>, Vec<Node>) {
    let sinks: HashSet<Vertex> = facts
        .endpoints
        .iter()
        .filter(|(ep,)| ep.direction == TaintDirection::Backward)
        .map(|(ep,)| ((ep.infunc, ep.vertex.0), ep.vertex.1))
        .collect();
    let mut starts = Vec::new();
    for (ep,) in &facts.endpoints {
        let level = if ep.saturating {
            TaintLevel::Saturating
        } else {
            TaintLevel::Plain
        };
        let start = (ep.infunc, ep.vertex.0, ep.vertex.1, level);
        if ep.direction == TaintDirection::Forward && !starts.contains(&start) {
            starts.push(start);
        }
    }
    let starts = starts
        .into_iter()
        .map(|(f, v, p, level)| Node {
            key: (f, v),
            path: p,
            level,
            scope: ObjectScope::All,
        })
        .collect();
    (sinks, starts)
}

/// The pair a path from `start` to `sink` joins.
fn pair_of(start: &Node, sink: Vertex) -> Pair {
    ((start.key, start.path, start.level), sink)
}

/// The pairs joined by a consistent path of at most `bound` steps, each with such a path, by
/// enumerating every path and judging each with [`consistent`]. Only a cross-check of
/// [`exact_pairs`]: it misses a pair whose consistent paths are all longer than `bound`.
fn bounded_pairs(facts: &QueryFacts, bound: usize) -> HashMap<Pair, (Node, Vec<Step>)> {
    let graph = Graph::new(facts);
    let conds = Conditions::new(facts);
    let (sinks, starts) = sinks_and_starts(facts);
    let mut pairs = HashMap::new();
    for start in starts {
        let ((f, v), p) = (start.key, start.path);
        let mut e = Enumeration {
            graph: &graph,
            conds: &conds,
            start_is_sink: sinks.contains(&((f, v), p)),
            sinks: sinks.clone(),
            bound,
            start,
            steps: Vec::new(),
            found: HashMap::new(),
            work: 0,
        };
        let home = e.start_is_sink;
        e.extend(start, TaintState::Free, home, &mut vec![(start, home)]);
        for (sink, steps) in e.found {
            pairs.insert(pair_of(&start, sink), (start, steps));
        }
    }
    pairs
}

// ---------------------------------------------------------------------------------------------
// The exact check
// ---------------------------------------------------------------------------------------------

/// A guard's number in [`Exact::guards`], where each guard (by content) is once.
type GuardIx = usize;

/// The caller's guards a `settle` row asks to hold: its condition's guards and its `by`.
type Needs = BTreeSet<GuardIx>;

/// What a path knows about the guards of the frame it is in: a finite summary of the frames
/// above it, enough to decide [`consistent`] without the path (see [`Exact`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Mode {
    /// The frame was not entered by a call (the path's start, a return or a global step), and
    /// the path is `Free`. These are the guards the path has relied on in it. They are owed to
    /// the caller if the path returns out of the frame, and open if it leaves by a call, a
    /// global step or its end.
    Free(BTreeSet<GuardIx>),
    /// The frame was entered by a call, and the path is `Restricted`. These are the frame's
    /// guards that can hold, given the calls that link it, frame by frame, to the frame the
    /// path turned down from.
    Restricted(BTreeSet<GuardIx>),
}

/// A state of the exact check: a node, the function of the frame it is in (as [`frames`]
/// counts frames), whether the path is still home (see [`Enumeration::is_target`]), and the
/// [`Mode`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct State {
    node: Node,
    function: FunctionId,
    home: bool,
    mode: Mode,
}

/// The exact check: which sinks a consistent path from a source reaches, with no bound.
///
/// [`consistent`] judges a whole path. It needs only this much of a path's prefix. Under the
/// call/return discipline a path between two global steps first only returns, then only
/// calls: a `Return` is taken only while `Free`, and a `Call` makes it `Restricted` until a
/// `Global` step. The frame it turns at (entered by its start, a return or a global step, and
/// left by a call) has no call linking it to a caller ([`caller_link`]), so its guards are
/// open.
/// - A frame entered by a call is linked to the frame before it. By [`holds`], its guard holds
///   when a `settle` row at the call asks only guards that hold in that frame. So the set of its
///   guards that hold is fixed when the path enters it, computed from the caller's set: all of
///   them in the frame the path turned at. That is [`Mode::Restricted`].
/// - A frame the path has not entered by a call is linked to the frame after it, if the path
///   returns out of it. So its guards are decided later, and the path carries those it relied
///   on ([`Mode::Free`]). At the return through call `s`, each must be met by one of `s`'s
///   `settle` rows, and that row's guards are then owed in the caller. The row is a choice,
///   and each choice is a state of its own. A guard leaving by a call or a global step, or at
///   the path's end, is open.
///
/// A path's states are therefore enough to decide it, and there are finitely many of them
/// (nodes, by subsets of a function's guards), so a search over states decides every pair.
/// Each pair found has a witness path, which [`exact_pairs`] checks against [`consistent`].
struct Exact {
    /// Every guard of `cond_guard`, once by content.
    guards: Vec<Guard>,
    /// Each condition's guards.
    of_cond: HashMap<CondId, BTreeSet<GuardIx>>,
    /// Each function's guards.
    of_function: HashMap<FunctionId, Vec<GuardIx>>,
    /// The `settle` rows by call and callee guard, as the caller's guards each asks.
    settle: HashMap<(FunctionId, InsnId, GuardIx), Vec<Needs>>,
}

impl Exact {
    fn new(facts: &QueryFacts, conds: &Conditions) -> Self {
        let mut e = Exact {
            guards: Vec::new(),
            of_cond: HashMap::new(),
            of_function: HashMap::new(),
            settle: HashMap::new(),
        };
        let mut ids: Vec<CondId> = conds.guards.keys().copied().collect();
        ids.sort();
        for c in ids {
            let gs = conds.guards(c).iter().map(|g| e.intern(g)).collect();
            e.of_cond.insert(c, gs);
        }
        for &(caller, insn, callee_guard, by, d) in &facts.settle {
            let g = e.intern(conds.single_guard(callee_guard));
            let mut needs = e.cond(d);
            if let Some(b) = by {
                needs.insert(e.intern(conds.single_guard(b)));
            }
            e.settle.entry((caller, insn, g)).or_default().push(needs);
        }
        e
    }

    fn intern(&mut self, g: &Guard) -> GuardIx {
        if let Some(i) = self.guards.iter().position(|h| h == g) {
            return i;
        }
        self.guards.push(g.clone());
        self.of_function
            .entry(g.function)
            .or_default()
            .push(self.guards.len() - 1);
        self.guards.len() - 1
    }

    /// The guards of a step's condition; none for a step that holds always.
    fn cond(&self, c: Option<CondId>) -> BTreeSet<GuardIx> {
        c.and_then(|c| self.of_cond.get(&c).cloned())
            .unwrap_or_default()
    }

    /// The ways the caller meets guard `g` at the call `site`: one per `settle` row.
    fn rows(&self, site: PackedInsnSiteId, g: GuardIx) -> &[Needs] {
        let InsnSiteId { func_id, insn_id } = InsnSiteId::try_from(&site).unwrap();
        self.settle
            .get(&(func_id, insn_id, g))
            .map_or(&[], |r| r.as_slice())
    }

    /// The guards of `callee` that hold in a frame entered by the call `site`, when the
    /// caller's guards that hold are `caller` (`None`: all of them, the frame the path turned
    /// at). This is [`holds`] for a frame entered by a call.
    fn entered(
        &self,
        site: PackedInsnSiteId,
        callee: FunctionId,
        caller: Option<&BTreeSet<GuardIx>>,
    ) -> BTreeSet<GuardIx> {
        let all = Vec::new();
        self.of_function
            .get(&callee)
            .unwrap_or(&all)
            .iter()
            .copied()
            .filter(|&g| {
                self.rows(site, g)
                    .iter()
                    .any(|needs| caller.is_none_or(|h| needs.is_subset(h)))
            })
            .collect()
    }

    /// The states after `step` from `state`: none when the step is not allowed (the discipline,
    /// or a condition that cannot hold), several when a return chooses among `settle` rows.
    /// Each condition is in the frame [`frames`] puts it in.
    fn after(&self, state: &State, step: &Step) -> Vec<State> {
        let c = self.cond(step.cond);
        let next = |function, mode| State {
            node: step.to,
            function,
            home: state.home && !step.across,
            mode,
        };
        match (&step.edge, &state.mode) {
            // An `Intra` step's condition is in its frame.
            (FlowEdge::Intra, Mode::Free(owed)) => {
                vec![next(state.function, Mode::Free(&c | owed))]
            }
            (FlowEdge::Intra, Mode::Restricted(hold)) => {
                if c.is_subset(hold) {
                    vec![next(state.function, state.mode.clone())]
                } else {
                    vec![]
                }
            }
            // A `Call` step's condition is in the caller's frame, the one it leaves. Leaving a
            // `Free` frame by a call makes it the frame the path turns at: open.
            (FlowEdge::Call(site), Mode::Free(_)) => {
                let callee = step.to.key.0;
                vec![next(
                    callee,
                    Mode::Restricted(self.entered(*site, callee, None)),
                )]
            }
            (FlowEdge::Call(site), Mode::Restricted(hold)) => {
                if !c.is_subset(hold) {
                    return vec![];
                }
                let callee = step.to.key.0;
                vec![next(
                    callee,
                    Mode::Restricted(self.entered(*site, callee, Some(hold))),
                )]
            }
            // A `Return` step's condition is in the caller's frame, the one it enters. Every
            // guard owed is met by a `settle` row at the call, whose guards are then owed in the
            // caller: one state per choice of rows.
            (FlowEdge::Return(site), Mode::Free(owed)) => {
                let mut choices: Vec<BTreeSet<GuardIx>> = vec![c];
                for &g in owed {
                    let rows = self.rows(*site, g);
                    choices = choices
                        .iter()
                        .flat_map(|chosen| rows.iter().map(move |needs| chosen | needs))
                        .collect();
                    choices.sort();
                    choices.dedup();
                }
                let caller = step.to.key.0;
                choices
                    .into_iter()
                    .map(|owed| next(caller, Mode::Free(owed)))
                    .collect()
            }
            (FlowEdge::Return(_), Mode::Restricted(_)) => vec![],
            // A `Global` step leaves its frame: open if `Free`, and a `Restricted` frame's guards
            // are as they were. Its condition is in the frame of the row's function, on one
            // side of the step.
            (FlowEdge::Global, mode) => {
                let in_left = c
                    .first()
                    .is_some_and(|&g| self.guards[g].function == state.function);
                if in_left
                    && let Mode::Restricted(hold) = mode
                    && !c.is_subset(hold)
                {
                    return vec![];
                }
                let owed = if in_left { BTreeSet::new() } else { c };
                vec![next(step.to.key.0, Mode::Free(owed))]
            }
        }
    }
}

/// The work budget of one search, against a graph the oracle's states do not bound.
const STATE_BUDGET: usize = 10_000_000;

/// The pairs joined by a consistent path, each with such a path, by the exact check
/// ([`Exact`]). Every witness is checked against [`consistent`] and the discipline, so a pair is
/// reported only with a path the definition accepts.
fn exact_pairs(facts: &QueryFacts) -> HashMap<Pair, (Node, Vec<Step>)> {
    let graph = Graph::new(facts);
    let conds = Conditions::new(facts);
    let exact = Exact::new(facts, &conds);
    let (sinks, starts) = sinks_and_starts(facts);
    let mut pairs = HashMap::new();
    for start in starts {
        let start_vertex = (start.key, start.path);
        let first = State {
            node: start,
            function: start.key.0,
            home: sinks.contains(&start_vertex),
            mode: Mode::Free(BTreeSet::new()),
        };
        // Each state's predecessor and the step from it, for the witness.
        let mut seen: HashMap<State, Option<(State, Step)>> = HashMap::new();
        seen.insert(first.clone(), None);
        let mut queue = std::collections::VecDeque::from([first]);
        let mut found: HashMap<Vertex, State> = HashMap::new();
        while let Some(state) = queue.pop_front() {
            assert!(
                seen.len() < STATE_BUDGET,
                "the exact check from {start:?} blew its budget"
            );
            for step in graph.steps(&state.node) {
                for next in exact.after(&state, &step) {
                    if seen.contains_key(&next) {
                        continue;
                    }
                    seen.insert(next.clone(), Some((state.clone(), step)));
                    let v = (next.node.key, next.node.path);
                    if sinks.contains(&v) && !(next.home && v == start_vertex) {
                        found.entry(v).or_insert_with(|| next.clone());
                    }
                    queue.push_back(next);
                }
            }
        }
        for (sink, end) in found {
            let mut steps = Vec::new();
            let mut at = &end;
            while let Some((prev, step)) = &seen[at] {
                steps.push(*step);
                at = prev;
            }
            steps.reverse();
            let mut discipline = Some(TaintState::Free);
            for step in &steps {
                discipline = discipline.and_then(|s| state_after(s, &step.edge));
            }
            assert!(
                discipline.is_some() && consistent(&start, &steps, &conds),
                "the exact check's witness is not a consistent path: {}",
                show_steps(&start, &steps)
            );
            pairs.insert(pair_of(&start, sink), (start, steps));
        }
    }
    pairs
}

/// The paths the query reports for `facts` under `each source -> each sink` that are not
/// consistent paths of the index, each with why.
fn inconsistent_query_paths(facts: &QueryFacts) -> Vec<String> {
    paths_inconsistent_with(facts, facts)
}

/// The paths the query reports for `queried` under `each source -> each sink` that are not
/// consistent paths of `judged`, each with why.
fn paths_inconsistent_with(queried: &QueryFacts, judged: &QueryFacts) -> Vec<String> {
    let result = taint_analysis(
        QueryFacts {
            query: each_source_each_sink(),
            ..queried.clone()
        },
        None,
    );
    let graph = Graph::new(judged);
    let conds = Conditions::new(judged);
    result
        .paths
        .iter()
        .filter_map(|p| {
            path_failure(&graph, &conds, p).map(|why| {
                let (f, v, path, level, _) = p.start;
                let pair = (((f, v), path, level), ((p.sink.0, p.sink.1), p.sink.2));
                format!("  reported path {}: {why}", show_pair(&pair))
            })
        })
        .collect()
}

/// The query `each source -> each sink`.
fn each_source_each_sink() -> QuerySpec {
    let program = parse_program("query(each source -> each sink);").unwrap();
    QuerySpec::from_query(&program.queries[0])
}

/// The pairs the query reports for `facts` under `each source -> each sink`.
fn query_pairs(facts: &QueryFacts) -> HashSet<Pair> {
    let facts = QueryFacts {
        query: each_source_each_sink(),
        ..facts.clone()
    };
    let result = taint_analysis(facts, None);
    result
        .paths
        .iter()
        .map(|p| {
            let (f, v, path, level, _) = p.start;
            (((f, v), path, level), ((p.sink.0, p.sink.1), p.sink.2))
        })
        .collect()
}

fn show_pair(p: &Pair) -> String {
    let ((key, path, _), sink) = p;
    format!("{} -> {}", show_vertex(&(*key, *path)), show_vertex(sink))
}

// ---------------------------------------------------------------------------------------------
// Inputs
// ---------------------------------------------------------------------------------------------

/// One input of the oracle: a name, which kind, and its query facts.
struct Input {
    name: String,
    facts: QueryFacts,
}

impl Input {
    fn conditional_rows(&self) -> usize {
        self.facts.cond_edge.len()
            + self.facts.cond_call.len()
            + self.facts.cond_guard.len()
            + self.facts.settle.len()
    }
}

/// The shortest bound the oracle enumerates to. An input's bound is at least the longest path
/// the query reports for it, so a pair the query joins by a consistent path is in reach. A
/// pair the query misses is found only if a consistent path of at most this many steps joins
/// The bound of [`bounded_pairs`] when it cross-checks [`exact_pairs`].
const CROSS_CHECK_BOUND: usize = 12;

/// The outcome of one input.
struct Outcome {
    pairs: usize,
    disagreement: Option<String>,
}

/// Compares the oracle's pairs with the query's on `input`.
fn judge(input: &Input) -> Outcome {
    let query = query_pairs(&input.facts);
    let oracle = exact_pairs(&input.facts);
    let mut report = String::new();
    let mut missed: Vec<_> = oracle.keys().filter(|p| !query.contains(p)).collect();
    missed.sort_by_key(|p| show_pair(p));
    for p in &missed {
        let (start, steps) = &oracle[*p];
        writeln!(
            report,
            "  missing finding (a consistent path exists): {}\n    path: {}",
            show_pair(p),
            show_steps(start, steps)
        )
        .unwrap();
    }
    let mut extra: Vec<_> = query.iter().filter(|p| !oracle.contains_key(*p)).collect();
    extra.sort_by_key(|p| show_pair(p));
    for p in &extra {
        writeln!(
            report,
            "  finding to prune (no consistent path): {}",
            show_pair(p)
        )
        .unwrap();
    }
    for why in inconsistent_query_paths(&input.facts) {
        writeln!(report, "{why}").unwrap();
    }
    Outcome {
        pairs: oracle.keys().filter(|p| query.contains(p)).count(),
        disagreement: (!report.is_empty()).then(|| {
            format!(
                "{} ({} conditional rows):\n{report}",
                input.name,
                input.conditional_rows()
            )
        }),
    }
}

/// A small deterministic generator (SplitMix64), so each seed gives the same tables.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number below `n`.
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// True one time in `n`.
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[self.below(xs.len())]
    }
}

fn formal(i: i16) -> FlowVariable {
    FlowVariable::formal_index(FormalIndex::new(i))
}

fn local(name: &str) -> FlowVariable {
    FlowVariable::local(name.into())
}

fn arg(insn: u64, k: i16) -> FlowVariable {
    FlowVariable::call_actual(InsnId::new(insn), FormalIndex::new(k))
}

fn site(f: FunctionId, insn: u64) -> PackedInsnSiteId {
    PackedInsnSiteId::try_from_parts(f, InsnId::new(insn)).unwrap()
}

fn endpoint(f: FunctionId, var: FlowVariable, direction: TaintDirection) -> QueryEndpoint {
    QueryEndpoint {
        infunc: f,
        vertex: FlowVertex::new(var, Path::empty()),
        labels: vec![Label("X".into())],
        direction,
        call_site: None,
        saturating: false,
    }
}

/// The condition that holds always: a null `settle.cond_id`.
const TRUE: Option<CondId> = None;

/// The `cond_guard` row of a single-guard condition `cond`: `var` of `f` holds function
/// `target`.
fn guard_row(
    f: FunctionId,
    cond: CondId,
    var: FlowVariable,
    target: u32,
) -> schema::cond_guard::Record {
    (
        f,
        cond,
        0,
        GuardKind::Class,
        var,
        Path::empty(),
        Some(CallTargetObjectKind::FunctionId(FunctionId::new(target)).into()),
        None,
    )
}

/// Tables generated from `seed` within the conditional tables' invariants: every `cond_id` a
/// row names has its `cond_guard` rows (`TRUE`, in `settle.cond_id`, is null), every guard is
/// over a parameter of its function, and every `settle` row is at a call of `call` and names
/// a guard of one of its callees. All access paths are empty.
///
/// Two to four functions, each with one or two parameters and a return, all `Shared` but now
/// and then a `Copied` one; two locals; up to two call sites, each to one or two functions
/// (recursion included); three to seven copies among its variables, now and then one to or
/// from a global; one or two
/// guards over its parameters; some conditional edges and conditional call decisions, under a
/// guard or a conjunction of two; and at each call, for each guard of each callee, no `settle`
/// row (the call fails it), or one or two: an outright discharge, a caller's condition, or a
/// renaming onto a caller's guard. Three sources and three sinks, on any of the variables.
fn random_tables(seed: u64) -> QueryFacts {
    let mut rng = Rng(seed);
    let e = Path::empty();
    let n = 2 + rng.below(3);
    let functions: Vec<FunctionId> = (1..=n as u32).map(FunctionId::new).collect();
    let mut params: HashMap<FunctionId, i16> = HashMap::new();
    let mut facts = QueryFacts {
        paths: vec![(e,)],
        ..Default::default()
    };
    for &f in &functions {
        let np = 1 + rng.below(2) as i16;
        params.insert(f, np);
        for i in 0..np {
            let ty = if rng.one_in(5) {
                FormalType::Copied
            } else {
                FormalType::Shared
            };
            facts.formal_param.push((f, formal(i), ty));
        }
        facts
            .formal_param
            .push((f, formal(RETURN_INDEX), FormalType::Shared));
    }
    let global = FlowVariable::global(GlobalId::new("g"));
    let mut next_cond = 1u32;
    let mut fresh = || {
        let c = CondId(next_cond);
        next_cond += 1;
        c
    };
    // Each function's variables, guards and conditions.
    let mut vars: HashMap<FunctionId, Vec<FlowVariable>> = HashMap::new();
    let mut guards: HashMap<FunctionId, Vec<(CondId, schema::cond_guard::Record)>> = HashMap::new();
    let mut sites: Vec<(FunctionId, u64, Vec<FunctionId>)> = Vec::new();
    for &f in &functions {
        let mut vs: Vec<FlowVariable> = (0..params[&f]).map(formal).collect();
        vs.extend([formal(RETURN_INDEX), local("a"), local("b")]);
        for j in 0..rng.below(3) as u64 {
            let insn = 10 * u64::from(f.id) + j;
            let mut targets = vec![rng.pick(&functions)];
            if rng.one_in(4) {
                let t = rng.pick(&functions);
                if !targets.contains(&t) {
                    targets.push(t);
                }
            }
            let most = targets.iter().map(|t| params[t]).max().unwrap();
            vs.extend((0..most).map(|k| arg(insn, k)));
            vs.push(arg(insn, RETURN_INDEX));
            for &t in &targets {
                facts.call.push((site(f, insn), t));
            }
            sites.push((f, insn, targets));
        }
        let mut gs = Vec::new();
        for _ in 0..1 + rng.below(2) {
            let c = fresh();
            let row = guard_row(
                f,
                c,
                formal(rng.below(params[&f] as usize) as i16),
                100 + rng.below(2) as u32,
            );
            facts.cond_guard.push(row);
            gs.push((c, row));
        }
        guards.insert(f, gs);
        vars.insert(f, vs);
    }
    // A condition of `f`: one of its guards, or now and then the conjunction of two.
    let mut condition = |rng: &mut Rng, facts: &mut QueryFacts, f: FunctionId| -> CondId {
        let gs = &guards[&f];
        let (c, _) = gs[rng.below(gs.len())];
        if gs.len() < 2 || !rng.one_in(3) {
            return c;
        }
        let conj = fresh();
        for (i, (_, other)) in gs.iter().enumerate() {
            let mut r = *other;
            (r.1, r.2) = (conj, i as u32);
            facts.cond_guard.push(r);
        }
        conj
    };
    for &f in &functions {
        let vs = vars[&f].clone();
        for _ in 0..3 + rng.below(5) {
            let (dst, src) = (rng.pick(&vs), rng.pick(&vs));
            if dst != src {
                facts.assign.push((f, dst, e, src, e));
            }
        }
        if rng.one_in(3) {
            let v = rng.pick(&vs);
            if rng.one_in(2) {
                facts.assign.push((f, global, e, v, e));
            } else {
                facts.assign.push((f, v, e, global, e));
            }
        }
        for _ in 0..rng.below(3) {
            let (dst, src) = (rng.pick(&vs), rng.pick(&vs));
            if dst != src {
                let c = condition(&mut rng, &mut facts, f);
                facts.cond_edge.push((f, dst, e, src, e, c));
            }
        }
    }
    for (f, insn, targets) in &sites {
        for &t in targets {
            if rng.one_in(2) {
                let c = condition(&mut rng, &mut facts, *f);
                facts.cond_call.push((*f, InsnId::new(*insn), t, c));
            }
            for &(g, _) in &guards[&t] {
                for _ in 0..rng.below(3) {
                    let by = rng.one_in(3).then(|| rng.pick(&guards[f]).0);
                    let d = if rng.one_in(3) {
                        Some(condition(&mut rng, &mut facts, *f))
                    } else {
                        TRUE
                    };
                    facts.settle.push((*f, InsnId::new(*insn), g, by, d));
                }
            }
        }
    }
    for _ in 0..3 {
        let f = rng.pick(&functions);
        let v = rng.pick(&vars[&f]);
        facts
            .endpoints
            .push((endpoint(f, v, TaintDirection::Forward),));
    }
    for _ in 0..3 {
        let f = rng.pick(&functions);
        let v = rng.pick(&vars[&f]);
        facts
            .endpoints
            .push((endpoint(f, v, TaintDirection::Backward),));
    }
    merge_endpoints(&mut facts.endpoints);
    check_invariants(&facts);
    facts
}

/// Checks the conditional tables' invariants on `facts`: every condition a `cond_edge`,
/// `cond_call` or `settle` row names has `cond_guard` rows (`settle.cond_id` may be null,
/// `true`), over its row's function, its guards numbered `0..n`; every `settle` row is at a
/// call of `call`, for a guard of one of the call's callees, with its `by` a guard of the
/// caller.
fn check_invariants(facts: &QueryFacts) {
    let mut numbers: HashMap<CondId, BTreeSet<u32>> = HashMap::new();
    for r in &facts.cond_guard {
        numbers.entry(r.1).or_default().insert(r.2);
    }
    for (c, ns) in &numbers {
        assert!(
            ns.iter().copied().eq(0..ns.len() as u32),
            "{c:?}'s guards are numbered {ns:?}"
        );
    }
    let conds = Conditions::new(facts);
    let of = |c: CondId, f: FunctionId, what: &str| {
        let gs = conds.guards(c);
        assert!(!gs.is_empty(), "{what}: condition {c:?} has no guards");
        assert!(
            gs.iter().all(|g| g.function == f),
            "{what}: {c:?} is not over {f:?}"
        );
        assert!(
            gs.iter().all(|g| g.var.as_formal().is_some()),
            "{what}: {c:?} is not closed"
        );
    };
    for &(f, .., c) in &facts.cond_edge {
        of(c, f, "cond_edge");
    }
    for &(f, _, _, c) in &facts.cond_call {
        of(c, f, "cond_call");
    }
    for &(caller, insn, g, by, d) in &facts.settle {
        let s = PackedInsnSiteId::try_from_parts(caller, insn).unwrap();
        let callees: Vec<FunctionId> = facts
            .call
            .iter()
            .filter(|c| c.0 == s)
            .map(|c| c.1)
            .collect();
        assert!(!callees.is_empty(), "settle at {s:?}, no call");
        let callee = conds.single_guard(g).function;
        assert!(
            callees.contains(&callee),
            "settle at {s:?} for a guard of {callee:?}, not a callee"
        );
        if let Some(b) = by {
            of(b, caller, "settle.by");
        }
        if let Some(d) = d {
            of(d, caller, "settle.cond_id");
        }
    }
}

/// The seeds of the random tables.
const SEEDS: std::ops::Range<u64> = 1..61;

fn random_inputs() -> Vec<Input> {
    SEEDS
        .map(|seed| Input {
            name: format!("random tables, seed {seed}"),
            facts: random_tables(seed),
        })
        .collect()
}

/// The repro's shape as tables: `h` (2) takes `x1` (formal 0) and `u` (formal 1), and `t = u`
/// holds only under `x1 = ptr<first>` (condition 1); `h` returns `t`. `fwd` (4) forwards its
/// formals to `h` at its call 40 and returns what `h` returns; its call renames `h`'s guard
/// onto `fwd`'s `x1 = ptr<first>` (condition 2). `main` (1) passes a source to `fwd` at call 10
/// and discharges the guard; `main2` (3) passes one at call 30 and does not. The sinks are `t`
/// and each main's return value of its call.
fn repro_tables() -> QueryFacts {
    let [main, h, main2, fwd] = [1, 2, 3, 4].map(FunctionId::new);
    let e = Path::empty();
    let mut facts = QueryFacts {
        paths: vec![(e,)],
        formal_param: [h, fwd]
            .into_iter()
            .flat_map(|f| {
                [formal(0), formal(1), formal(RETURN_INDEX)].map(|v| (f, v, FormalType::Shared))
            })
            .collect(),
        call: vec![
            (site(fwd, 40), h),
            (site(main, 10), fwd),
            (site(main2, 30), fwd),
        ],
        assign: vec![
            (h, formal(RETURN_INDEX), e, local("t"), e),
            (fwd, arg(40, 0), e, formal(0), e),
            (fwd, arg(40, 1), e, formal(1), e),
            (fwd, formal(RETURN_INDEX), e, arg(40, RETURN_INDEX), e),
        ],
        cond_edge: vec![(h, local("t"), e, formal(1), e, CondId(1))],
        cond_guard: vec![
            guard_row(h, CondId(1), formal(0), 9),
            guard_row(fwd, CondId(2), formal(0), 9),
        ],
        settle: vec![
            (fwd, InsnId::new(40), CondId(1), Some(CondId(2)), TRUE),
            (main, InsnId::new(10), CondId(2), None, TRUE),
        ],
        endpoints: vec![
            (endpoint(main, arg(10, 1), TaintDirection::Forward),),
            (endpoint(main2, arg(30, 1), TaintDirection::Forward),),
            (endpoint(h, formal(1), TaintDirection::Forward),),
            (endpoint(h, local("t"), TaintDirection::Backward),),
            (endpoint(
                main,
                arg(10, RETURN_INDEX),
                TaintDirection::Backward,
            ),),
            (endpoint(
                main2,
                arg(30, RETURN_INDEX),
                TaintDirection::Backward,
            ),),
        ],
        ..Default::default()
    };
    merge_endpoints(&mut facts.endpoints);
    facts
}

/// A conditional load and a conditional whole copy, gone back along. In `h` (2), `t = u.f` and
/// `a = u` hold only under `x1 = ptr<first>` (condition 1), over its formals `x1` (0) and `u`
/// (1). A taint at `t.g` may go back along the load to `u.f.g` (the field-alias back-flow), and
/// one at `a.g` along the copy to `u.g` (the object hop); from `u` each returns to the callers'
/// actuals. `main` (1) calls `h` at 10 and discharges the guard; `main2` (3) calls it at 30
/// and does not. No forward step reaches a sink.
fn conditional_alias_tables() -> QueryFacts {
    let [main, h, main2] = [1, 2, 3].map(FunctionId::new);
    let p = |s: &str| Path::parse(s).unwrap();
    let e = Path::empty();
    let at = |f, var, path: &str, direction| {
        let mut ep = endpoint(f, var, direction);
        ep.vertex = FlowVertex::new(var, p(path));
        (ep,)
    };
    let mut facts = QueryFacts {
        paths: [e, p(".f"), p(".g"), p(".f.g")].map(|x| (x,)).to_vec(),
        formal_param: [formal(0), formal(1), formal(RETURN_INDEX)]
            .map(|v| (h, v, FormalType::Shared))
            .to_vec(),
        call: vec![(site(main, 10), h), (site(main2, 30), h)],
        cond_edge: vec![
            (h, local("t"), e, formal(1), p(".f"), CondId(1)),
            (h, local("a"), e, formal(1), e, CondId(1)),
        ],
        cond_guard: vec![guard_row(h, CondId(1), formal(0), 9)],
        settle: vec![(main, InsnId::new(10), CondId(1), None, TRUE)],
        endpoints: vec![
            at(h, local("t"), ".g", TaintDirection::Forward),
            at(h, local("a"), ".g", TaintDirection::Forward),
            at(main, arg(10, 1), ".f.g", TaintDirection::Backward),
            at(main, arg(10, 1), ".g", TaintDirection::Backward),
            at(main2, arg(30, 1), ".f.g", TaintDirection::Backward),
            at(main2, arg(30, 1), ".g", TaintDirection::Backward),
        ],
        ..Default::default()
    };
    merge_endpoints(&mut facts.endpoints);
    check_invariants(&facts);
    facts
}

/// [`repro_tables`] as is, and with rows added or dropped as a user's rules or the index's
/// settings might, and [`conditional_alias_tables`].
fn hand_edited_tables() -> Vec<Input> {
    let [main, h, main2, fwd] = [1, 2, 3, 4].map(FunctionId::new);
    let e = Path::empty();
    let base = repro_tables();
    let mut inputs = vec![("as is", base.clone())];
    let edit = |name: &'static str, f: &dyn Fn(&mut QueryFacts)| {
        let mut facts = base.clone();
        f(&mut facts);
        check_invariants(&facts);
        (name, facts)
    };
    inputs.extend([
        edit("main's discharge dropped", &|t| {
            t.settle.retain(|s| s.0 != main)
        }),
        edit("main2's call discharges the guard too", &|t| {
            t.settle
                .push((main2, InsnId::new(30), CondId(2), None, TRUE))
        }),
        edit("fwd's call discharges h's guard outright", &|t| {
            t.settle.retain(|s| s.0 != fwd);
            t.settle.push((fwd, InsnId::new(40), CondId(1), None, TRUE));
        }),
        edit("fwd's renaming dropped", &|t| {
            t.settle.retain(|s| s.0 != fwd)
        }),
        edit("fwd's call of h decided only under fwd's guard", &|t| {
            t.cond_call.push((fwd, InsnId::new(40), h, CondId(2)))
        }),
        edit("main's discharge needs main's own guard", &|t| {
            t.formal_param.push((main, formal(0), FormalType::Shared));
            t.cond_guard.push(guard_row(main, CondId(3), formal(0), 9));
            t.settle.retain(|s| s.0 != main);
            t.settle
                .push((main, InsnId::new(10), CondId(2), None, Some(CondId(3))));
        }),
        edit("an unconditional t = u added", &|t| {
            t.assign.push((h, local("t"), e, formal(1), e))
        }),
        (
            "a conditional load and copy, gone back along",
            conditional_alias_tables(),
        ),
    ]);
    inputs
        .into_iter()
        .map(|(name, facts)| Input {
            name: format!("hand-edited tables: {name}"),
            facts,
        })
        .collect()
}

/// The `.tnt` programs of `tests/tnt/` and of its `conditional`, `open` and `cartesian`
/// subdirectories, sorted.
fn corpus_files() -> Vec<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/tnt");
    let mut files = Vec::new();
    for dir in ["", "open", "cartesian"] {
        for entry in std::fs::read_dir(root.join(dir)).unwrap() {
            let p = entry.unwrap().path();
            if p.extension().is_some_and(|x| x == "tnt") {
                files.push(p);
            }
        }
    }
    files.sort();
    files
}

/// Held while indexing: the condition mode is process-wide (the index sets it from its
/// config when it starts), so two tests indexing in different modes at once would change it
/// under each other.
static INDEXING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The index of `file`, in `mode`, as the query's facts.
fn indexed(file: &std::path::Path, mode: CondMode) -> QueryFacts {
    let _indexing = INDEXING.lock().unwrap_or_else(|e| e.into_inner());
    let config = IndexConfig {
        cond_mode: mode,
        ..IndexConfig::default()
    };
    flowy::query_facts(file, config).unwrap_or_else(|e| panic!("{}: {e:#}", file.display()))
}

fn corpus(mode: CondMode) -> Vec<Input> {
    corpus_files()
        .into_iter()
        .map(|file| Input {
            name: format!(
                "corpus ({mode:?}): {}",
                file.strip_prefix(env!("CARGO_MANIFEST_DIR"))
                    .unwrap()
                    .display()
            ),
            facts: indexed(&file, mode),
        })
        .collect()
}

/// A program that calls `h` through a function pointer, through a chain of `depth` forwarding
/// functions that return what they call returns. `h` takes the pointer, a `u` and a `v`, and
/// returns `x1(u, v)`. `main` passes `ptr<first>` (which returns its first argument) and
/// `main2` `ptr<second>`. With `through_global`, `main` gets its pointer from a global another
/// function stores it in; with `global_source`, `main` also stores a source in a global that
/// `h` reads and passes to `x1`.
fn generated_program(depth: usize, through_global: bool, global_source: bool) -> String {
    let mut s = String::new();
    if through_global {
        s.push_str("var fp;\n");
    }
    if global_source {
        s.push_str("var gs;\n");
    }
    s.push_str(
        "def first(a, b):1 {\nstart:\n  return a;\n}\n\n\
         def second(a, b):1 {\nstart:\n  return b;\n}\n\n",
    );
    s.push_str("def h(x1, u, v):1 {\nstart:\n  t = x1(u, v);\n  sink(t, U);\n  errsink(t, V);\n");
    if global_source {
        s.push_str("  w = gs.deref;\n  t2 = x1(w, v);\n  sink(t2, G);\n");
    }
    s.push_str("  return t;\n}\n\n");
    for d in 1..=depth {
        let callee = if d == 1 {
            "h".to_string()
        } else {
            format!("fwd{}", d - 1)
        };
        writeln!(
            s,
            "def fwd{d}(x1, u, v):1 {{\nstart:\n  r = {callee}(x1, u, v);\n  return r;\n}}\n"
        )
        .unwrap();
    }
    if through_global {
        s.push_str("def init() {\nstart:\n  k = ptr<first>;\n  fp.deref = k;\n  return;\n}\n\n");
    }
    s.push_str("def main() {\nstart:\n");
    if through_global {
        s.push_str("  f = fp.deref;\n");
    } else {
        s.push_str("  f = ptr<first>;\n");
    }
    s.push_str("  u = source(U);\n  v = source(V);\n");
    if global_source {
        s.push_str("  g = source(G);\n  gs.deref = g;\n");
    }
    writeln!(
        s,
        "  r = fwd{depth}(f, u, v);\n  sink(r, U);\n  errsink(r, V);\n  return;\n}}\n"
    )
    .unwrap();
    writeln!(
        s,
        "def main2() {{\nstart:\n  f = ptr<second>;\n  w = source(W);\n  c = 0;\n  r = fwd{depth}(f, w, c);\n  errsink(r, W);\n  return;\n}}"
    )
    .unwrap();
    s
}

fn generated_programs(mode: CondMode) -> Vec<Input> {
    let dir = tempfile::tempdir().unwrap();
    let mut inputs = Vec::new();
    for depth in 1..=3 {
        for through_global in [false, true] {
            for global_source in [false, true] {
                let name =
                    format!("depth{depth}_global_ptr{through_global}_global_source{global_source}");
                let file = dir.path().join(format!("{name}.tnt"));
                std::fs::write(
                    &file,
                    generated_program(depth, through_global, global_source),
                )
                .unwrap();
                inputs.push(Input {
                    name: format!("generated program ({mode:?}): {name}"),
                    facts: indexed(&file, mode),
                });
            }
        }
    }
    inputs
}

/// The inputs with no conditional rows, each with its conditional rows dropped: the random
/// tables (whose conditional decisions stay in `call`, unconditional), the hand-edited
/// tables, and the corpus and generated programs that have none.
fn without_conditional_rows(inputs: Vec<Input>) -> Vec<Input> {
    inputs
        .into_iter()
        .map(|mut input| {
            input.facts.cond_edge.clear();
            input.facts.cond_call.clear();
            input.facts.cond_guard.clear();
            input.facts.settle.clear();
            input
        })
        .collect()
}

/// Runs the oracle and the query on `inputs` and prints a line per input kind. Returns the
/// disagreements.
fn judge_all(kind: &str, inputs: &[Input]) -> Vec<String> {
    let mut agreed = 0;
    let mut pairs = 0;
    let mut disagreements = Vec::new();
    for input in inputs {
        let outcome = judge(input);
        pairs += outcome.pairs;
        match outcome.disagreement {
            Some(d) => disagreements.push(d),
            None => agreed += 1,
        }
    }
    let conditional = inputs.iter().filter(|i| i.conditional_rows() > 0).count();
    println!(
        "{kind}: {} inputs ({conditional} with conditional rows), {agreed} agree, {} disagree; {pairs} pairs found by both",
        inputs.len(),
        disagreements.len()
    );
    disagreements
}

/// The query's pairs are exactly the oracle's, on every input, conditional rows included.
#[test]
fn the_query_reports_exactly_the_pairs_with_a_consistent_path() {
    let mut disagreements = judge_all("random tables", &random_inputs());
    disagreements.extend(judge_all("hand-edited tables", &hand_edited_tables()));
    for mode in [CondMode::Dnf, CondMode::Cartesian] {
        disagreements.extend(judge_all(&format!("corpus ({mode:?})"), &corpus(mode)));
        disagreements.extend(judge_all(
            &format!("generated programs ({mode:?})"),
            &generated_programs(mode),
        ));
    }
    assert!(
        disagreements.is_empty(),
        "{} inputs where the query and the oracle disagree:\n{}",
        disagreements.len(),
        disagreements.join("\n")
    );
}

/// Where there are no conditional rows every path is consistent, so this checks only the
/// oracle's graph and its path enumeration against the query's. The corpus and the generated
/// programs are run as indexed, those with conditional rows left out; the random and
/// hand-edited tables with their conditional rows dropped.
#[test]
fn the_oracle_agrees_with_the_query_without_conditional_rows() {
    let unconditional = |inputs: Vec<Input>| -> Vec<Input> {
        inputs
            .into_iter()
            .filter(|i| i.conditional_rows() == 0)
            .collect()
    };
    let mut disagreements = judge_all(
        "random tables, unconditional",
        &without_conditional_rows(random_inputs()),
    );
    disagreements.extend(judge_all(
        "hand-edited tables, unconditional",
        &without_conditional_rows(hand_edited_tables()),
    ));
    for mode in [CondMode::Dnf, CondMode::Cartesian] {
        disagreements.extend(judge_all(
            &format!("corpus ({mode:?}), unconditional"),
            &unconditional(corpus(mode)),
        ));
        disagreements.extend(judge_all(
            &format!("generated programs ({mode:?}), unconditional"),
            &unconditional(generated_programs(mode)),
        ));
    }
    assert!(
        disagreements.is_empty(),
        "{} inputs where the query and the oracle disagree:\n{}",
        disagreements.len(),
        disagreements.join("\n")
    );
}

/// The exact check against the definition, on every input. Each pair it finds has a witness
/// path that [`consistent`] accepts ([`exact_pairs`] checks it), and it finds every pair that
/// enumerating each path of at most [`CROSS_CHECK_BOUND`] steps, judged by [`consistent`],
/// finds.
#[test]
fn the_exact_check_finds_every_pair_a_consistent_path_joins() {
    let mut inputs = random_inputs();
    inputs.extend(hand_edited_tables());
    for mode in [CondMode::Dnf, CondMode::Cartesian] {
        inputs.extend(corpus(mode));
        inputs.extend(generated_programs(mode));
    }
    let mut missed = Vec::new();
    let (mut exact_total, mut bounded_total) = (0, 0);
    for input in &inputs {
        let exact = exact_pairs(&input.facts);
        let bounded = bounded_pairs(&input.facts, CROSS_CHECK_BOUND);
        exact_total += exact.len();
        bounded_total += bounded.len();
        for (p, (start, steps)) in &bounded {
            if !exact.contains_key(p) {
                missed.push(format!(
                    "{}: {}\n    path: {}",
                    input.name,
                    show_pair(p),
                    show_steps(start, steps)
                ));
            }
        }
    }
    println!(
        "{} inputs: the exact check finds {exact_total} pairs, enumeration to {CROSS_CHECK_BOUND} steps {bounded_total}",
        inputs.len()
    );
    assert!(
        missed.is_empty(),
        "pairs a consistent path joins that the exact check misses:\n{}",
        missed.join("\n")
    );
}

/// The check of the query's paths, on its own: it accepts every path the query reports where
/// there are no conditional rows (so its replay of the query's steps is right), and it rejects
/// a path that takes a conditional call its caller does not settle (one the query takes once
/// the call's condition is dropped).
#[test]
fn the_path_check_accepts_unconditional_paths_and_rejects_an_unsettled_call() {
    let mut inputs = without_conditional_rows(random_inputs());
    inputs.extend(without_conditional_rows(hand_edited_tables()));
    for mode in [CondMode::Dnf, CondMode::Cartesian] {
        inputs.extend(
            corpus(mode)
                .into_iter()
                .filter(|i| i.conditional_rows() == 0),
        );
    }
    let mut rejected = Vec::new();
    for input in &inputs {
        for why in inconsistent_query_paths(&input.facts) {
            rejected.push(format!("{}:\n{why}", input.name));
        }
    }
    assert!(
        rejected.is_empty(),
        "the path check rejects paths of inputs with no conditions:\n{}",
        rejected.join("\n")
    );
    // Seed 21 has a conditional call that no settle row meets. With its `cond_call` rows
    // cleared the query takes that call freely, and the check, judging by seed 21's own
    // conditions, rejects the path.
    let seed21 = random_tables(21);
    let calls_free = QueryFacts {
        cond_call: Vec::new(),
        ..seed21.clone()
    };
    let rejected = paths_inconsistent_with(&calls_free, &seed21);
    assert!(
        rejected.iter().any(|why| why.contains("not consistent")),
        "a path through seed 21's call that no settle row meets is rejected: {rejected:?}"
    );
}

/// A `cond_edge` row gets the steps an `assign` row of its shape gets, under its condition:
/// the oracle goes back along a conditional load (the field-alias back-flow) and a
/// conditional whole copy (the object hop) to `h`'s formal and returns to the caller that
/// discharges the guard, and not to the one that fails it ([`conditional_alias_tables`]).
#[test]
fn a_conditional_row_is_gone_back_along_under_its_condition() {
    let facts = conditional_alias_tables();
    let mut found: Vec<String> = exact_pairs(&facts).keys().map(show_pair).collect();
    found.sort();
    let [main, h] = [1, 2].map(FunctionId::new);
    let p = |s: &str| Path::parse(s).unwrap();
    let pair = |var, from: &str, to: &str| {
        show_pair(&(
            ((h, local(var)), p(from), TaintLevel::Plain),
            ((main, arg(10, 1)), p(to)),
        ))
    };
    let mut want = vec![pair("t", ".g", ".f.g"), pair("a", ".g", ".g")];
    want.sort();
    assert_eq!(found, want);

    // With the condition dropped, both reach `main2` too: only the guard keeps them out.
    let mut always = facts.clone();
    always.assign = always
        .cond_edge
        .drain(..)
        .map(|(f, dst, dp, src, sp, _)| (f, dst, dp, src, sp))
        .collect();
    always.cond_guard.clear();
    always.settle.clear();
    assert_eq!(exact_pairs(&always).len(), 4);
}
