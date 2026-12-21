//! The path oracle (design D10): an exact judge of the query against an index's tables alone.
//!
//! The query is right when the (source, sink) pairs it reports are exactly those joined by a
//! path of the taint graph that is *consistent* with the index's conditions (requirements,
//! Terms). This binary decides that from the definition, with none of the query's code for it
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
//! The inputs ([`Input`]) are (a) tables generated at random within D1's invariants
//! ([`random_tables`]), (b) hand-edited tables ([`hand_edited_tables`]), and (c) indexes of
//! the `.tnt` corpus and of small generated programs ([`corpus`], [`generated_programs`]),
//! each indexed in both [`CondMode`]s: Cartesian mode's coarser conditions are what the index
//! saves in that mode, and the query must honour them as saved (R5).
//!
//! Readings of the definition where it leaves a choice are marked "Reading:" below.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::PathBuf;

use ctadl_ascent::codegen::flowy;
use ctadl_ascent::facts::{
    CallArgId, CallTargetObject, CallTargetObjectKind, CondId, FlowEdge, FlowVariable, FlowVertex,
    FormalIndex, FormalType, FunctionId, GLOBAL_FRAME, GlobalId, GuardKind, InsnId, InsnSiteId,
    Label, PackedInsnSiteId, Path, RETURN_INDEX, Str, TaintDirection, TaintLevel, TaintState,
    isout, schema,
};
use ctadl_ascent::index_engine::{CondMode, IndexConfig};
use ctadl_ascent::models::portcullis::{QuerySpec, parse::parse_program};
use ctadl_ascent::query_engine::search::ObjectScope;
use ctadl_ascent::query_engine::{
    QueryEndpoint, QueryFacts, QueryPath, merge_endpoints, taint_analysis,
};

// ---------------------------------------------------------------------------------------------
// The naive graph
// ---------------------------------------------------------------------------------------------

/// A variable of a function: `(function, variable)`. A global is the global frame's
/// (`GLOBAL_FRAME`), except an endpoint's own key, which names the endpoint's function.
type Key = (FunctionId, FlowVariable);

/// A vertex of the taint graph: a key, an access path, and the query's taint level and object
/// scope, which decide some of its steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Node {
    key: Key,
    path: Path,
    level: TaintLevel,
    scope: ObjectScope,
}

/// One step of a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Step {
    to: Node,
    edge: FlowEdge,
    /// Whether the step goes across a call or a global step in the query's sense, which ends a
    /// route back home (see [`Enumeration::is_target`]).
    across: bool,
    /// The condition the index attaches to the step: a `cond_edge` row's, for every step along
    /// the row, or a `cond_call` row's for a call into or a return out of a conditional
    /// decision. `None` for a step that holds always.
    cond: Option<CondId>,
}

/// A row of `assign` or `cond_edge`: `dst.dp = src.sp` in `f`, with the `cond_edge` row's
/// condition.
#[derive(Clone, Copy, Debug)]
struct Row {
    f: FunctionId,
    dst: FlowVariable,
    dp: Path,
    src: FlowVariable,
    sp: Path,
    cond: Option<CondId>,
}

impl Row {
    /// A load `dst = src.sp`: `dp` empty, `sp` not.
    fn is_load(&self) -> bool {
        self.dp.is_empty() && !self.sp.is_empty()
    }
}

/// A row of `deep_assign`: `y.d <-* x.key` in `f`.
#[derive(Clone, Copy, Debug)]
struct DeepRow {
    f: FunctionId,
    y: FlowVariable,
    d: Path,
    key: Path,
}

/// The key a variable of `f` is a node of: a global's is the global frame's.
fn home(f: FunctionId, v: FlowVariable) -> Key {
    if v.is_global() {
        (GLOBAL_FRAME, v)
    } else {
        (f, v)
    }
}

/// The empty path or `#value`: a taint there is about the variable's own value.
fn is_value_path(p: &Path) -> bool {
    p.is_empty() || p.is_value()
}

fn ends_in_value(p: &Path) -> bool {
    p.iter().last().is_some_and(|s| s.is_value())
}

/// A call's return variable.
fn is_call_return(v: FlowVariable) -> bool {
    v.as_call_arg()
        .and_then(|c| CallArgId::try_from(c).ok())
        .is_some_and(|c| c.formal == RETURN_INDEX)
}

/// The call `(function, insn)` a call-argument variable of `key` belongs to.
fn call_of(key: Key) -> Option<(FunctionId, InsnId)> {
    let c = CallArgId::try_from(key.1.as_call_arg()?).ok()?;
    Some((key.0, c.insn_id))
}

/// Whether a load at `q` off a vertex saturating at `p` reads a saturated value (as
/// `compact.rs`'s `saturating_read`).
fn saturating_read(q: &Path, p: &Path) -> bool {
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

/// The scope of a taint at `p` carried back along a copy or a load, or `None` (as
/// `compact.rs`'s `alias_scope`).
fn alias_scope(scope: ObjectScope, p: &Path) -> Option<ObjectScope> {
    match scope {
        ObjectScope::Fixed => None,
        ObjectScope::All if is_value_path(p) => None,
        ObjectScope::Whole if is_value_path(p) => Some(ObjectScope::Whole),
        ObjectScope::All | ObjectScope::Whole => Some(ObjectScope::All),
    }
}

/// The taint graph of a [`QueryFacts`], built from its rows. Each field is a plain index of
/// some rows by the key a step leaves from.
struct Graph<'a> {
    facts: &'a QueryFacts,
    paths: HashSet<Path>,
    /// `assign` and `cond_edge` rows by their source's key.
    rows_by_src: HashMap<Key, Vec<Row>>,
    /// `deep_assign` rows by their source's key.
    deep_by_src: HashMap<Key, Vec<DeepRow>>,
    /// The loads `dst = src.sp` (`dp` empty, `sp` not) of `assign` and `cond_edge`, by
    /// `(f, dst)` unhomed.
    loads_by_dst: HashMap<Key, Vec<Row>>,
    /// The whole-variable copies of `assign` and `cond_edge` the object hop goes back along, by
    /// `(f, dst)` unhomed.
    copies_by_dst: HashMap<Key, Vec<Row>>,
    /// `formal_param`'s types, by key.
    formal_ty: HashMap<Key, FormalType>,
    /// `call`'s rows by caller site.
    callees: HashMap<PackedInsnSiteId, Vec<FunctionId>>,
    /// `call`'s rows by callee.
    callers: HashMap<FunctionId, Vec<PackedInsnSiteId>>,
    /// `cond_call`'s conditions by `(caller, insn, callee)`: a decision under any of them.
    cond_calls: HashMap<(FunctionId, InsnId, FunctionId), Vec<CondId>>,
}

impl<'a> Graph<'a> {
    fn new(facts: &'a QueryFacts) -> Self {
        assert!(
            facts.wildcard_sinks.is_empty()
                && facts.sanitizers.is_empty()
                && facts.bodiless.is_empty(),
            "the oracle models no wildcard sink, sanitizer or absorption"
        );
        let mut g = Graph {
            facts,
            paths: facts.paths.iter().map(|(p,)| *p).collect(),
            rows_by_src: HashMap::new(),
            deep_by_src: HashMap::new(),
            loads_by_dst: HashMap::new(),
            copies_by_dst: HashMap::new(),
            formal_ty: HashMap::new(),
            callees: HashMap::new(),
            callers: HashMap::new(),
            cond_calls: HashMap::new(),
        };
        let assign = facts.assign.iter().map(|&(f, dst, dp, src, sp)| Row {
            f,
            dst,
            dp,
            src,
            sp,
            cond: None,
        });
        let cond_edge = facts.cond_edge.iter().map(|&(f, dst, dp, src, sp, c)| Row {
            f,
            dst,
            dp,
            src,
            sp,
            cond: Some(c),
        });
        // A `cond_edge` row gets every step an `assign` row of its shape gets (D7), each under
        // the row's condition.
        for row in assign.chain(cond_edge) {
            g.rows_by_src
                .entry(home(row.f, row.src))
                .or_default()
                .push(row);
            if row.is_load() {
                g.loads_by_dst
                    .entry((row.f, row.dst))
                    .or_default()
                    .push(row);
            }
            if row.dp.is_empty()
                && row.sp.is_empty()
                && row.dst.as_formal().is_none()
                && row.dst != row.src
                && !is_call_return(row.dst)
            {
                g.copies_by_dst
                    .entry((row.f, row.dst))
                    .or_default()
                    .push(row);
            }
        }
        for &(f, y, d, x, key) in &facts.deep_assign {
            g.deep_by_src
                .entry(home(f, x))
                .or_default()
                .push(DeepRow { f, y, d, key });
        }
        for &(f, v, ty) in &facts.formal_param {
            g.formal_ty.insert((f, v), ty);
        }
        for &(site, callee) in &facts.call {
            g.callees.entry(site).or_default().push(callee);
            g.callers.entry(callee).or_default().push(site);
        }
        for &(f, insn, target, c) in &facts.cond_call {
            g.cond_calls.entry((f, insn, target)).or_default().push(c);
        }
        g
    }

    /// `p·#value`, when it is an admissible path and `p` does not end in `#value`.
    fn value_path(&self, p: &Path) -> Option<Path> {
        if ends_in_value(p) {
            return None;
        }
        let vp = p.concat(&Path::from_accesses([ctadl_ir::cir::PathSegment::Value]));
        self.paths.contains(&vp).then_some(vp)
    }

    /// The label of a step that is not a call or a return from `from` to `to`: `Global` when
    /// the two are of different functions (one is the global frame's), `Intra` otherwise.
    fn label(from: Key, to: Key) -> FlowEdge {
        if from.0 == to.0 {
            FlowEdge::Intra
        } else {
            FlowEdge::Global
        }
    }

    /// Whether a step along a row from `from` to `to` is a summary step: between two
    /// call-argument variables of one call.
    fn summary(from: Key, to: Key) -> bool {
        Self::label(from, to) == FlowEdge::Intra
            && from.1.is_call_arg()
            && call_of(from).is_some_and(|c| call_of(to) == Some(c))
    }

    /// Whether a step along a row from `from` to `to` is a global step: a `Global` one, or one
    /// off a variable of the global frame.
    fn global(from: Key, to: Key) -> bool {
        Self::label(from, to) == FlowEdge::Global || from.0 == GLOBAL_FRAME
    }

    /// The conditions of the decision of the call at `site` to `callee`: one per `cond_call`
    /// row, or a single `None` when it holds always.
    fn call_conditions(&self, site: PackedInsnSiteId, callee: FunctionId) -> Vec<Option<CondId>> {
        let InsnSiteId { func_id, insn_id } = InsnSiteId::try_from(&site).unwrap();
        match self.cond_calls.get(&(func_id, insn_id, callee)) {
            Some(conds) => conds.iter().map(|c| Some(*c)).collect(),
            None => vec![None],
        }
    }

    /// The steps out of `node`, by the query's step rules. Each rule is one block, in
    /// `compact.rs`'s order.
    fn steps(&self, node: &Node) -> Vec<Step> {
        let Node {
            key,
            path: p,
            level,
            scope,
        } = *node;
        let mut out = Vec::new();
        let mut push = |to: Node, edge, across, cond| {
            let step = Step {
                to,
                edge,
                across,
                cond,
            };
            if !out.contains(&step) {
                out.push(step);
            }
        };
        let endpoints = self.facts.endpoints.iter().map(|(ep,)| ep);

        // A source on `v.p` also taints `v.p.#value`; a sink on `v.p` also matches
        // `v.p.#value`. From the endpoint's own key to its homed key.
        for ep in endpoints.clone() {
            let own = (ep.infunc, ep.vertex.0);
            if own != key {
                continue;
            }
            let homed = home(ep.infunc, ep.vertex.0);
            let Some(vp) = self.value_path(&ep.vertex.1) else {
                continue;
            };
            let (from_path, to_path) = match ep.direction {
                TaintDirection::Forward => (ep.vertex.1, vp),
                TaintDirection::Backward => (vp, ep.vertex.1),
            };
            if from_path == p {
                let to = Node {
                    key: homed,
                    path: to_path,
                    level,
                    scope,
                };
                push(to, Self::label(key, homed), false, None);
            }
        }

        // Direct assign flow with path substitution, along `assign` and `cond_edge` rows:
        // `src.(sp·rest)` reaches `dst.(dp·rest)` at an admissible path.
        for row in self.rows_by_src.get(&key).into_iter().flatten() {
            let to = home(row.f, row.dst);
            if let Some(p2) = p.substitute_prefix(&row.sp, &row.dp)
                && self.paths.contains(&p2)
            {
                let summary = Self::summary(key, to);
                let scope2 = if summary && is_value_path(&p2) && !is_call_return(row.dst) {
                    ObjectScope::Whole
                } else if row.dp.is_empty() && row.sp.is_empty() {
                    ObjectScope::Fixed
                } else {
                    ObjectScope::All
                };
                let node = Node {
                    key: to,
                    path: p2,
                    level,
                    scope: scope2,
                };
                let across = summary || Self::global(key, to);
                push(node, Self::label(key, to), across, row.cond);
            }
        }

        // Address computation: a row whose source path ends in an offset off `k` takes a
        // taint at exactly `k` to `dst.dp`.
        for row in self.rows_by_src.get(&key).into_iter().flatten() {
            if let Some((k, _)) = row.sp.split_trailing_offset()
                && k == p
                && self.paths.contains(&row.dp)
            {
                let to = home(row.f, row.dst);
                let node = Node {
                    key: to,
                    path: row.dp,
                    level,
                    scope: ObjectScope::All,
                };
                let across = Self::summary(key, to) || Self::global(key, to);
                push(node, Self::label(key, to), across, row.cond);
            }
        }

        // Deep read `y.d <-* x.key`: a taint at `x.(key·rest)` with `rest` under the segment
        // policy reaches `y.d`, plain.
        for row in self.deep_by_src.get(&key).into_iter().flatten() {
            if let Some(rest) = p.strip_exact_prefix(&row.key)
                && rest.under()
                && self.paths.contains(&row.d)
            {
                let to = home(row.f, row.y);
                let summary = Self::summary(key, to);
                let scope2 = if summary && is_value_path(&row.d) && !is_call_return(row.y) {
                    ObjectScope::Whole
                } else {
                    ObjectScope::All
                };
                let node = Node {
                    key: to,
                    path: row.d,
                    level: TaintLevel::Plain,
                    scope: scope2,
                };
                let across = summary || Self::global(key, to);
                push(node, Self::label(key, to), across, None);
            }
        }

        let alias = alias_scope(scope, &p);

        // Field-alias back-flow: a load `x = a.q` takes a taint that may go back from `x.p` to
        // `a.(q·p)`.
        if let Some(scope2) = alias {
            for row in self.loads_by_dst.get(&key).into_iter().flatten() {
                let qp = row.sp.concat(&p);
                if self.paths.contains(&qp) {
                    let to = home(row.f, row.src);
                    let node = Node {
                        key: to,
                        path: qp,
                        level,
                        scope: scope2,
                    };
                    push(node, Self::label(key, to), false, row.cond);
                }
            }
        }

        // Object hop: a taint that may go back holds at every copy source of its variable.
        if let Some(scope2) = alias
            && (p.is_empty() || self.paths.contains(&p))
        {
            for row in self.copies_by_dst.get(&key).into_iter().flatten() {
                let to = home(row.f, row.src);
                let node = Node {
                    key: to,
                    path: p,
                    level,
                    scope: scope2,
                };
                push(node, Self::label(key, to), false, row.cond);
            }
        }

        if level == TaintLevel::Saturating {
            // Saturating read: a load off a saturating vertex within its subtree is tainted at
            // the empty path, saturating.
            for row in self.rows_by_src.get(&key).into_iter().flatten() {
                if !row.is_load() {
                    continue;
                }
                if saturating_read(&row.sp, &p) {
                    let to = home(row.f, row.dst);
                    let node = Node {
                        key: to,
                        path: Path::empty(),
                        level: TaintLevel::Saturating,
                        scope: ObjectScope::All,
                    };
                    let across = Self::summary(key, to) || Self::global(key, to);
                    push(node, Self::label(key, to), across, row.cond);
                }
            }
            // Saturating sink-side read: a sink on the same variable at a longer path.
            for ep in endpoints.clone() {
                if ep.direction != TaintDirection::Backward || (ep.infunc, ep.vertex.0) != key {
                    continue;
                }
                let q = ep.vertex.1;
                if q.len() > p.len() && q.is_extension_of(&p) {
                    let homed = home(ep.infunc, ep.vertex.0);
                    let node = Node {
                        key: homed,
                        path: q,
                        level: TaintLevel::Saturating,
                        scope,
                    };
                    push(node, Self::label(key, homed), false, None);
                }
            }
        }

        // Return (function exit): a taint on an out-flowing formal continues at the call
        // vertex of every caller.
        if let Some(formal) = key.1.as_formal()
            && let Some(&fty) = self.formal_ty.get(&key)
            && (*formal < 0 || fty != FormalType::Copied)
            && isout(&formal, fty, &p)
        {
            let scope2 =
                if fty == FormalType::Shared && *formal != RETURN_INDEX && is_value_path(&p) {
                    ObjectScope::Whole
                } else {
                    ObjectScope::All
                };
            for &site in self.callers.get(&key.0).into_iter().flatten() {
                let InsnSiteId { func_id, insn_id } = InsnSiteId::try_from(&site).unwrap();
                let node = Node {
                    key: (func_id, FlowVariable::call_actual(insn_id, formal)),
                    path: p,
                    level,
                    scope: scope2,
                };
                for cond in self.call_conditions(site, key.0) {
                    push(node, FlowEdge::Return(site), true, cond);
                }
            }
        }

        // Call (function entry): a taint on a call-argument variable continues at the formal of
        // every callee of the call.
        if let Some(packed) = key.1.as_call_arg()
            && let Ok(arg) = CallArgId::try_from(packed)
            && let Ok(site) = PackedInsnSiteId::try_from_parts(key.0, arg.insn_id)
        {
            let formal = FlowVariable::formal_index(FormalIndex::new(arg.formal));
            for &callee in self.callees.get(&site).into_iter().flatten() {
                if !self.formal_ty.contains_key(&(callee, formal)) {
                    continue;
                }
                let node = Node {
                    key: (callee, formal),
                    path: p,
                    level,
                    scope: ObjectScope::All,
                };
                for cond in self.call_conditions(site, callee) {
                    push(node, FlowEdge::Call(site), true, cond);
                }
            }
        }
        out
    }
}

/// The call/return discipline (as `search.rs`'s `state_after`): an `Intra` step keeps the
/// state, a `Call` step enters `Restricted`, a `Global` step resets to `Free`, and a `Return`
/// step is taken only while `Free`.
fn state_after(state: TaintState, edge: &FlowEdge) -> Option<TaintState> {
    match edge {
        FlowEdge::Intra => Some(state),
        FlowEdge::Call(_) => Some(TaintState::Restricted),
        FlowEdge::Return(_) => (state == TaintState::Free).then_some(TaintState::Free),
        FlowEdge::Global => Some(TaintState::Free),
    }
}

// ---------------------------------------------------------------------------------------------
// Conditions, and the consistency check
// ---------------------------------------------------------------------------------------------

/// A guard: one requirement on the points-to set of an access path over a parameter of
/// `function`, met by any of its outcomes.
#[derive(Clone, Debug)]
struct Guard {
    function: FunctionId,
    kind: GuardKind,
    var: FlowVariable,
    path: Path,
    outcomes: Vec<(Option<CallTargetObject>, Option<Str>)>,
}

/// Two guards are one when they have the same function, kind and access path and the same set
/// of outcomes: `settle` names a guard by a single-guard condition of its own id, so a guard of
/// a condition is matched to a `settle` row by content.
impl PartialEq for Guard {
    fn eq(&self, other: &Self) -> bool {
        self.function == other.function
            && self.kind == other.kind
            && self.var == other.var
            && self.path == other.path
            && self.outcomes.iter().all(|o| other.outcomes.contains(o))
            && other.outcomes.iter().all(|o| self.outcomes.contains(o))
    }
}

/// The index's conditions: each `cond_id`'s guards, from `cond_guard`, and the `settle` rows.
struct Conditions {
    guards: HashMap<CondId, Vec<Guard>>,
    settle: Vec<schema::settle::Record>,
}

impl Conditions {
    fn new(facts: &QueryFacts) -> Self {
        // A guard is the rows of one condition with one `guard` number, so two guards on one
        // access path (`x:A ∧ x:B`) stay two.
        let mut numbered: HashMap<CondId, Vec<(u32, Guard)>> = HashMap::new();
        for &(function, cond, n, kind, var, path, outcome, outcome_str) in &facts.cond_guard {
            let of_cond = numbered.entry(cond).or_default();
            let o = (outcome, outcome_str);
            match of_cond.iter_mut().find(|(m, _)| *m == n) {
                Some((_, g)) => {
                    assert_eq!(
                        (g.function, g.kind, g.var, g.path),
                        (function, kind, var, path),
                        "guard {n} of condition {cond:?} is over two access paths"
                    );
                    g.outcomes.push(o);
                }
                None => of_cond.push((
                    n,
                    Guard {
                        function,
                        kind,
                        var,
                        path,
                        outcomes: vec![o],
                    },
                )),
            }
        }
        let guards = numbered
            .into_iter()
            .map(|(c, mut gs)| {
                gs.sort_by_key(|(n, _)| *n);
                (c, gs.into_iter().map(|(_, g)| g).collect())
            })
            .collect();
        Conditions {
            guards,
            settle: facts.settle.clone(),
        }
    }

    /// The guards of condition `c`, whose conjunction it is. Every `cond_id` has `cond_guard`
    /// rows (loading an index checks it); `true` is a null `settle.cond_id`, never an id.
    fn guards(&self, c: CondId) -> &[Guard] {
        self.guards
            .get(&c)
            .unwrap_or_else(|| panic!("condition {c:?} has no cond_guard rows"))
    }

    /// The guards of a `settle` row's caller condition `c`: none for `true`, a null `c`.
    fn guards_or_true(&self, c: Option<CondId>) -> &[Guard] {
        c.map_or(&[], |c| self.guards(c))
    }

    /// The guard of a single-guard condition `c`, as `settle` names guards.
    fn single_guard(&self, c: CondId) -> &Guard {
        match self.guards(c) {
            [g] => g,
            gs => panic!("settle names {c:?}, with {} guards, as a guard", gs.len()),
        }
    }

    /// The `settle` rows for guard `g` at the call `site`: each is one way the caller meets it.
    fn settle_rows<'s>(
        &'s self,
        site: PackedInsnSiteId,
        g: &'s Guard,
    ) -> impl Iterator<Item = &'s schema::settle::Record> + 's {
        let InsnSiteId { func_id, insn_id } = InsnSiteId::try_from(&site).unwrap();
        self.settle
            .iter()
            .filter(move |(caller, insn, callee_guard, _, _)| {
                *caller == func_id && *insn == insn_id && self.single_guard(*callee_guard) == g
            })
    }
}

/// How a [`Frame`] begins or ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Crossing {
    /// The path's start or end.
    End,
    /// A `Call` step at this site.
    Call(PackedInsnSiteId),
    /// A `Return` step through this site.
    Return(PackedInsnSiteId),
    /// A `Global` step.
    Global,
}

/// A stretch of a path inside one function, between two crossings (`Call`, `Return` or
/// `Global` steps) or the path's ends: one activation of `function` as the path sees it.
#[derive(Debug)]
struct Frame {
    function: FunctionId,
    entered: Crossing,
    left: Crossing,
    /// The conditions of the conditional steps the path takes in this frame, each over
    /// `function`'s parameters.
    conditions: Vec<CondId>,
}

/// The frames of a path from `start` along `steps`, with each conditional step's condition in
/// the frame of the function it is over:
/// - an `Intra` step's, in its frame;
/// - a `Call` step's (a conditional decision), in the caller's frame, the one the step leaves;
/// - a `Return` step's (returning out of a conditional decision), in the caller's frame, the
///   one the step enters;
/// - a `Global` step's (a `cond_edge` row with a global end), in the frame on its side that is
///   of the row's function. Reading: a condition over a function the step is in on neither
///   side does not occur (D1: rows' guards are closed in the row's function).
fn frames(start: &Node, steps: &[Step], conds: &Conditions) -> Vec<Frame> {
    let mut frames = vec![Frame {
        function: start.key.0,
        entered: Crossing::End,
        left: Crossing::End,
        conditions: Vec::new(),
    }];
    for step in steps {
        let crossing = match step.edge {
            FlowEdge::Intra => None,
            FlowEdge::Call(site) => Some(Crossing::Call(site)),
            FlowEdge::Return(site) => Some(Crossing::Return(site)),
            FlowEdge::Global => Some(Crossing::Global),
        };
        if let Some(crossing) = crossing {
            frames.last_mut().unwrap().left = crossing;
            frames.push(Frame {
                function: step.to.key.0,
                entered: crossing,
                left: Crossing::End,
                conditions: Vec::new(),
            });
        }
        let Some(c) = step.cond else { continue };
        let n = frames.len();
        let frame = match step.edge {
            FlowEdge::Intra | FlowEdge::Return(_) => n - 1,
            FlowEdge::Call(_) => n - 2,
            FlowEdge::Global => {
                let function = conds.guards(c).first().map(|g| g.function);
                if Some(frames[n - 2].function) == function {
                    n - 2
                } else {
                    n - 1
                }
            }
        };
        for g in conds.guards(c) {
            assert_eq!(
                g.function, frames[frame].function,
                "condition {c:?} of a step is over another function's parameters"
            );
        }
        frames[frame].conditions.push(c);
    }
    frames
}

/// The call that links frame `i` to its caller's frame, and that frame: the call frame `i` was
/// entered by (the frame before it is the caller's), or else the return it left by (the frame
/// after it is the caller's). `None` when it has neither: it begins at the path's start, by a
/// return from a callee, or by a global step, and ends at the path's end, by a call into a
/// callee, or by a global step.
///
/// Reading: only the call between a function and its caller decides the function's guards,
/// and "never leaves by such a call or return" means the path never crosses that call, in
/// either direction. A call the frame makes into a callee says nothing of its own parameters.
/// The discipline never lets a frame entered by a call leave by a return, so at most one of the
/// two is there.
fn caller_link(frames: &[Frame], i: usize) -> Option<(PackedInsnSiteId, usize)> {
    match (frames[i].entered, frames[i].left) {
        (Crossing::Call(_), Crossing::Return(_)) => {
            unreachable!("a frame entered by a call is left by a return")
        }
        (Crossing::Call(site), _) => Some((site, i - 1)),
        (_, Crossing::Return(site)) => Some((site, i + 1)),
        _ => None,
    }
}

/// Whether guard `g`, over the parameters of frame `i`'s function, can hold on the path.
///
/// > At a call the path crosses, the callee's condition is met or not as the index says for
/// > that call.
///
/// The index says it by the `settle` rows of the call linking frame `i` to its caller: a row
/// `(caller, insn, g, by, d)` says `g` holds when the caller's condition `d` holds and, if `by`
/// is set, the caller's own guard `by` does (`schema::settle`). Those are guards over the
/// caller's parameters, so whether they hold is the same question one frame out. `g` can hold
/// when some row's guards all can; with no row, the call fails it.
///
/// > A condition over the parameters of a function the path never leaves by such a call or
/// > return stays *open*, and an open condition is allowed.
///
/// So with no call linking frame `i` to a caller ([`caller_link`]), `g` is open, and allowed.
///
/// > There are no entry points: every function is analysed, and no step depends on how a
/// > function might be reached.
///
/// So nothing is asked of a frame's guards beyond the calls the path itself crosses.
///
/// Reading: "some choice of rows" (design D10) is made per guard and frame, and the guards a
/// row asks of the caller are each answered on their own. Whether a guard holds depends only
/// on its frame and the path, so a row that meets it once meets every occurrence of it there:
/// answering each occurrence on its own finds a choice exactly when one exists.
///
/// Reading: a guard the path relied on while it was free in a frame it entered at its start,
/// by a return, or by a global step (D5's "assumed" guards of the root) is open until the
/// path returns out of that frame, and must then be settled by the call it returns through.
/// That is this function with the frame's link being the return.
fn holds(frames: &[Frame], i: usize, g: &Guard, conds: &Conditions) -> bool {
    let Some((site, caller)) = caller_link(frames, i) else {
        return true;
    };
    assert_eq!(
        Some(frames[caller].function),
        InsnSiteId::try_from(&site).ok().map(|s| s.func_id),
        "the call linking a frame to its caller is the caller's"
    );
    conds.settle_rows(site, g).any(|&(_, _, _, by, d)| {
        conds
            .guards_or_true(d)
            .iter()
            .all(|h| holds(frames, caller, h, conds))
            && by.is_none_or(|b| holds(frames, caller, conds.single_guard(b), conds))
    })
}

/// Whether the path from `start` along `steps` is consistent with the index's conditions:
///
/// > **Consistent**: a path is consistent with the index's conditions when the condition of
/// > each conditional step it takes can hold, given the calls and returns the path itself
/// > takes.
///
/// A condition is the conjunction of its guards (`schema::cond_guard`), so it can hold when
/// each of its guards can, given the path's calls and returns ([`holds`]). Each condition is
/// judged in the frame of the function it is over ([`frames`]). A step that holds always has
/// no condition.
///
/// > The saved index is the only arbiter: neither the program nor the IR is consulted [...]
///
/// Only `cond_edge`, `cond_call`, `cond_guard` and `settle` rows are read, as given.
fn consistent(start: &Node, steps: &[Step], conds: &Conditions) -> bool {
    let frames = frames(start, steps, conds);
    frames.iter().enumerate().all(|(i, frame)| {
        frame
            .conditions
            .iter()
            .all(|&c| conds.guards(c).iter().all(|g| holds(&frames, i, g, conds)))
    })
}

// ---------------------------------------------------------------------------------------------
// Path enumeration
// ---------------------------------------------------------------------------------------------

/// A vertex a pair names: a key and an access path.
type Vertex = (Key, Path);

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

// ---------------------------------------------------------------------------------------------
// The check of the query's own paths
// ---------------------------------------------------------------------------------------------

/// Most readings of one reported path kept at once, against a path whose steps each match
/// several rows.
const READINGS_BUDGET: usize = 100_000;

/// Why a path the query reports is not a consistent path of the index, or `None` if it is.
///
/// It replays the path in the naive [`Graph`]: each reported step `(edge, vertex)` must be a step
/// of the graph out of the node before it, with that edge, to that vertex. Several rows can give
/// the same step (with different conditions, levels or object scopes), so it keeps every
/// reading, and the path is consistent when one of them obeys the discipline ([`state_after`])
/// and [`consistent`] accepts it. It searches nothing beyond the path, so it costs about the
/// path's length times its readings.
fn path_failure(graph: &Graph<'_>, conds: &Conditions, path: &QueryPath) -> Option<String> {
    let (f, v, p, level, scope) = path.start;
    let start = Node {
        key: (f, v),
        path: p,
        level,
        scope,
    };
    let mut readings: Vec<(Node, Option<TaintState>, Vec<Step>)> =
        vec![(start, Some(TaintState::Free), Vec::new())];
    for (i, (edge, (vf, vv, vp))) in path.steps.iter().enumerate() {
        let mut next = Vec::new();
        for (node, state, steps) in &readings {
            for step in graph.steps(node) {
                if step.edge != *edge || (step.to.key, step.to.path) != ((*vf, *vv), *vp) {
                    continue;
                }
                let mut steps = steps.clone();
                steps.push(step);
                next.push((
                    step.to,
                    state.and_then(|s| state_after(s, &step.edge)),
                    steps,
                ));
            }
        }
        if next.is_empty() {
            return Some(format!(
                "step {} ({edge:?} to {}) is no step of the index's graph",
                i + 1,
                show_vertex(&((*vf, *vv), *vp))
            ));
        }
        if next.len() > READINGS_BUDGET {
            return Some(format!(
                "more than {READINGS_BUDGET} readings at step {}",
                i + 1
            ));
        }
        readings = next;
    }
    let (sf, sv, sp) = path.sink;
    if path.steps.last().map_or((f, v, p), |(_, to)| *to) != (sf, sv, sp) {
        return Some("it does not end at its sink".to_string());
    }
    let disciplined: Vec<_> = readings.iter().filter(|(_, s, _)| s.is_some()).collect();
    if disciplined.is_empty() {
        return Some("it breaks the call/return discipline".to_string());
    }
    if disciplined
        .iter()
        .any(|(_, _, steps)| consistent(&start, steps, conds))
    {
        None
    } else {
        Some(format!(
            "it is not consistent with the index's conditions: {}",
            show_steps(&start, &disciplined[0].2)
        ))
    }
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

fn show_vertex(v: &Vertex) -> String {
    format!("{}:{}{}", v.0.0.id, v.0.1, v.1)
}

fn show_pair(p: &Pair) -> String {
    let ((key, path, _), sink) = p;
    format!("{} -> {}", show_vertex(&(*key, *path)), show_vertex(sink))
}

fn show_steps(start: &Node, steps: &[Step]) -> String {
    let mut s = show_vertex(&(start.key, start.path));
    for step in steps {
        let edge = match step.edge {
            FlowEdge::Intra => "-".to_string(),
            FlowEdge::Global => "-global-".to_string(),
            FlowEdge::Call(site) => format!("-call {}-", show_site(site)),
            FlowEdge::Return(site) => format!("-return {}-", show_site(site)),
        };
        let cond = step.cond.map_or(String::new(), |c| format!("[if {}]", c.0));
        write!(
            s,
            " {edge}{cond}> {}",
            show_vertex(&(step.to.key, step.to.path))
        )
        .unwrap();
    }
    s
}

fn show_site(site: PackedInsnSiteId) -> String {
    let s = InsnSiteId::try_from(&site).unwrap();
    format!("{}@{}", s.insn_id.id, s.func_id.id)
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

/// Tables generated from `seed` within D1's invariants: every `cond_id` a row names has its
/// `cond_guard` rows (`TRUE`, in `settle.cond_id`, is null), every guard is over a parameter of its
/// function, and every `settle` row is at a call of `call` and names a guard of one of its
/// callees. All access paths are empty.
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

/// Checks D1's invariants on `facts`: every condition a `cond_edge`, `cond_call` or `settle`
/// row names has `cond_guard` rows (`settle.cond_id` may be null, `true`), over its row's
/// function, its guards numbered `0..n`; every `settle` row is at a call of `call`, for a guard
/// of one of the call's callees, with its `by` a guard of the caller.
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

/// A `cond_edge` row gets the steps an `assign` row of its shape gets, under its condition
/// (D7): the oracle goes back along a conditional load (the field-alias back-flow) and a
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
