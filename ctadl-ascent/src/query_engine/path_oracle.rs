//! The path oracle (design D10)'s graph and consistency check, shared by the oracle test
//! (`tests/path_oracle.rs`) and `ctadl query`'s hidden `--check-paths`, which replays every
//! path a query reports on a real index.
//!
//! [`Graph`] is a naive taint graph built straight from the rows of [`QueryFacts`], in hash
//! maps keyed by `(function, variable)`. Its unconditional steps restate the query's base step
//! rules (`compact.rs`, `successors_cut`); its conditional steps come from `cond_edge` and
//! `cond_call`, each carrying its condition. [`consistent`] decides, for a whole path, whether
//! it is consistent with the index's conditions (requirements, Terms), taking `settle` rows as
//! given. [`path_failure`] replays one reported path in the graph and judges it.
//!
//! None of it is the query's code: no contexts, interning, antichains, memoized transitions or
//! compact graph, so a bug there shows up as a disagreement. Readings of the definition where
//! it leaves a choice are marked "Reading:" below.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use crate::facts::{
    CallArgId, CallTargetObject, CondId, FlowEdge, FlowVariable, FormalIndex, FormalType,
    FunctionId, GLOBAL_FRAME, GuardKind, InsnId, InsnSiteId, PackedInsnSiteId, Path, RETURN_INDEX,
    Str, TaintDirection, TaintLevel, TaintState, isout, schema,
};
use crate::query_engine::search::ObjectScope;
use crate::query_engine::{QueryFacts, QueryPath};

// ---------------------------------------------------------------------------------------------
// The naive graph
// ---------------------------------------------------------------------------------------------

/// A variable of a function: `(function, variable)`. A global is the global frame's
/// (`GLOBAL_FRAME`), except an endpoint's own key, which names the endpoint's function.
pub type Key = (FunctionId, FlowVariable);

/// A vertex of the taint graph: a key, an access path, and the query's taint level and object
/// scope, which decide some of its steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Node {
    pub key: Key,
    pub path: Path,
    pub level: TaintLevel,
    pub scope: ObjectScope,
}

/// One step of a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub to: Node,
    pub edge: FlowEdge,
    /// Whether the step goes across a call or a global step in the query's sense, which ends a
    /// route back home (see `Enumeration::is_target` in `tests/path_oracle.rs`).
    pub across: bool,
    /// The condition the index attaches to the step: a `cond_edge` row's, for every step along
    /// the row, or a `cond_call` row's for a call into or a return out of a conditional
    /// decision. `None` for a step that holds always.
    pub cond: Option<CondId>,
}

/// A row of `assign` or `cond_edge`: `dst.dp = src.sp` in `f`, with the `cond_edge` row's
/// condition.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub f: FunctionId,
    pub dst: FlowVariable,
    pub dp: Path,
    pub src: FlowVariable,
    pub sp: Path,
    pub cond: Option<CondId>,
}

impl Row {
    /// A load `dst = src.sp`: `dp` empty, `sp` not.
    pub fn is_load(&self) -> bool {
        self.dp.is_empty() && !self.sp.is_empty()
    }
}

/// A row of `deep_assign`: `y.d <-* x.key` in `f`.
#[derive(Clone, Copy, Debug)]
pub struct DeepRow {
    pub f: FunctionId,
    pub y: FlowVariable,
    pub d: Path,
    pub key: Path,
}

/// The key a variable of `f` is a node of: a global's is the global frame's.
pub fn home(f: FunctionId, v: FlowVariable) -> Key {
    if v.is_global() {
        (GLOBAL_FRAME, v)
    } else {
        (f, v)
    }
}

/// The empty path or `#value`: a taint there is about the variable's own value.
pub fn is_value_path(p: &Path) -> bool {
    p.is_empty() || p.is_value()
}

pub fn ends_in_value(p: &Path) -> bool {
    p.iter().last().is_some_and(|s| s.is_value())
}

/// A call's return variable.
pub fn is_call_return(v: FlowVariable) -> bool {
    v.as_call_arg()
        .and_then(|c| CallArgId::try_from(c).ok())
        .is_some_and(|c| c.formal == RETURN_INDEX)
}

/// The call `(function, insn)` a call-argument variable of `key` belongs to.
pub fn call_of(key: Key) -> Option<(FunctionId, InsnId)> {
    let c = CallArgId::try_from(key.1.as_call_arg()?).ok()?;
    Some((key.0, c.insn_id))
}

/// Whether a load at `q` off a vertex saturating at `p` reads a saturated value (as
/// `compact.rs`'s `saturating_read`).
pub fn saturating_read(q: &Path, p: &Path) -> bool {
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
pub fn alias_scope(scope: ObjectScope, p: &Path) -> Option<ObjectScope> {
    match scope {
        ObjectScope::Fixed => None,
        ObjectScope::All if is_value_path(p) => None,
        ObjectScope::Whole if is_value_path(p) => Some(ObjectScope::Whole),
        ObjectScope::All | ObjectScope::Whole => Some(ObjectScope::All),
    }
}

/// The taint graph of a [`QueryFacts`], built from its rows. Each field is a plain index of
/// some rows by the key a step leaves from.
pub struct Graph<'a> {
    pub facts: &'a QueryFacts,
    pub paths: HashSet<Path>,
    /// `assign` and `cond_edge` rows by their source's key.
    pub rows_by_src: HashMap<Key, Vec<Row>>,
    /// `deep_assign` rows by their source's key.
    pub deep_by_src: HashMap<Key, Vec<DeepRow>>,
    /// The loads `dst = src.sp` (`dp` empty, `sp` not) of `assign` and `cond_edge`, by
    /// `(f, dst)` unhomed.
    pub loads_by_dst: HashMap<Key, Vec<Row>>,
    /// The whole-variable copies of `assign` and `cond_edge` the object hop goes back along, by
    /// `(f, dst)` unhomed.
    pub copies_by_dst: HashMap<Key, Vec<Row>>,
    /// `formal_param`'s types, by key.
    pub formal_ty: HashMap<Key, FormalType>,
    /// `call`'s rows by caller site.
    pub callees: HashMap<PackedInsnSiteId, Vec<FunctionId>>,
    /// `call`'s rows by callee.
    pub callers: HashMap<FunctionId, Vec<PackedInsnSiteId>>,
    /// `cond_call`'s conditions by `(caller, insn, callee)`: a decision under any of them.
    pub cond_calls: HashMap<(FunctionId, InsnId, FunctionId), Vec<CondId>>,
}

impl<'a> Graph<'a> {
    /// The graph of `facts`, which has no wildcard sink, sanitizer or bodiless callee: the
    /// oracle's searches model none of them.
    pub fn new(facts: &'a QueryFacts) -> Self {
        assert!(
            facts.wildcard_sinks.is_empty()
                && facts.sanitizers.is_empty()
                && facts.bodiless.is_empty(),
            "the oracle models no wildcard sink, sanitizer or absorption"
        );
        Self::for_reported_paths(facts)
    }

    /// The graph of `facts` for replaying the paths a query reported on them ([`path_failure`]),
    /// whatever the query's endpoints. It ignores what replaying a reported path does not need:
    /// - sanitizers, which only remove steps, so a reported path is still a path without them;
    /// - bodiless callees, which give absorptions, not steps (a path that ends at one is not
    ///   replayed);
    /// - wildcard sinks: the facts the query hands back with its paths
    ///   ([`answer_query_keeping_facts`](super::search::answer_query_keeping_facts)) carry
    ///   each one it reached as a sink on the access path reached, so a path's last step onto
    ///   it is that sink's `#value` step.
    pub fn for_reported_paths(facts: &'a QueryFacts) -> Self {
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
    pub fn value_path(&self, p: &Path) -> Option<Path> {
        if ends_in_value(p) {
            return None;
        }
        let vp = p.concat(&Path::from_accesses([ctadl_ir::cir::PathSegment::Value]));
        self.paths.contains(&vp).then_some(vp)
    }

    /// The label of a step that is not a call or a return from `from` to `to`: `Global` when
    /// the two are of different functions (one is the global frame's), `Intra` otherwise.
    pub fn label(from: Key, to: Key) -> FlowEdge {
        if from.0 == to.0 {
            FlowEdge::Intra
        } else {
            FlowEdge::Global
        }
    }

    /// Whether a step along a row from `from` to `to` is a summary step: between two
    /// call-argument variables of one call.
    pub fn summary(from: Key, to: Key) -> bool {
        Self::label(from, to) == FlowEdge::Intra
            && from.1.is_call_arg()
            && call_of(from).is_some_and(|c| call_of(to) == Some(c))
    }

    /// Whether a step along a row from `from` to `to` is a global step: a `Global` one, or one
    /// off a variable of the global frame.
    pub fn global(from: Key, to: Key) -> bool {
        Self::label(from, to) == FlowEdge::Global || from.0 == GLOBAL_FRAME
    }

    /// The conditions of the decision of the call at `site` to `callee`: one per `cond_call`
    /// row, or a single `None` when it holds always.
    pub fn call_conditions(
        &self,
        site: PackedInsnSiteId,
        callee: FunctionId,
    ) -> Vec<Option<CondId>> {
        let InsnSiteId { func_id, insn_id } = InsnSiteId::try_from(&site).unwrap();
        match self.cond_calls.get(&(func_id, insn_id, callee)) {
            Some(conds) => conds.iter().map(|c| Some(*c)).collect(),
            None => vec![None],
        }
    }

    /// The steps out of `node`, by the query's step rules. Each rule is one block, in
    /// `compact.rs`'s order.
    pub fn steps(&self, node: &Node) -> Vec<Step> {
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
pub fn state_after(state: TaintState, edge: &FlowEdge) -> Option<TaintState> {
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
pub struct Guard {
    pub function: FunctionId,
    pub kind: GuardKind,
    pub var: FlowVariable,
    pub path: Path,
    pub outcomes: Vec<(Option<CallTargetObject>, Option<Str>)>,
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
pub struct Conditions {
    pub guards: HashMap<CondId, Vec<Guard>>,
    pub settle: Vec<schema::settle::Record>,
}

impl Conditions {
    pub fn new(facts: &QueryFacts) -> Self {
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
    pub fn guards(&self, c: CondId) -> &[Guard] {
        self.guards
            .get(&c)
            .unwrap_or_else(|| panic!("condition {c:?} has no cond_guard rows"))
    }

    /// The guards of a `settle` row's caller condition `c`: none for `true`, a null `c`.
    pub fn guards_or_true(&self, c: Option<CondId>) -> &[Guard] {
        c.map_or(&[], |c| self.guards(c))
    }

    /// The guard of a single-guard condition `c`, as `settle` names guards.
    pub fn single_guard(&self, c: CondId) -> &Guard {
        match self.guards(c) {
            [g] => g,
            gs => panic!("settle names {c:?}, with {} guards, as a guard", gs.len()),
        }
    }

    /// The `settle` rows for guard `g` at the call `site`: each is one way the caller meets it.
    pub fn settle_rows<'s>(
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
pub enum Crossing {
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
pub struct Frame {
    pub function: FunctionId,
    pub entered: Crossing,
    pub left: Crossing,
    /// The conditions of the conditional steps the path takes in this frame, each over
    /// `function`'s parameters.
    pub conditions: Vec<CondId>,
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
pub fn frames(start: &Node, steps: &[Step], conds: &Conditions) -> Vec<Frame> {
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
pub fn caller_link(frames: &[Frame], i: usize) -> Option<(PackedInsnSiteId, usize)> {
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
pub fn holds(frames: &[Frame], i: usize, g: &Guard, conds: &Conditions) -> bool {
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
pub fn consistent(start: &Node, steps: &[Step], conds: &Conditions) -> bool {
    let frames = frames(start, steps, conds);
    frames.iter().enumerate().all(|(i, frame)| {
        frame
            .conditions
            .iter()
            .all(|&c| conds.guards(c).iter().all(|g| holds(&frames, i, g, conds)))
    })
}

/// A vertex a pair names: a key and an access path.
pub type Vertex = (Key, Path);

// ---------------------------------------------------------------------------------------------
// The check of the query's own paths
// ---------------------------------------------------------------------------------------------

/// Most readings of one reported path kept at once, against a path whose steps each match
/// several rows.
pub const READINGS_BUDGET: usize = 100_000;

/// Why a path the query reports is not a consistent path of the index, or `None` if it is.
///
/// It replays the path in the naive [`Graph`]: each reported step `(edge, vertex)` must be a step
/// of the graph out of the node before it, with that edge, to that vertex. Several rows can give
/// the same step (with different conditions, levels or object scopes), so it keeps every
/// reading, and the path is consistent when one of them obeys the discipline ([`state_after`])
/// and [`consistent`] accepts it. It searches nothing beyond the path, so it costs about the
/// path's length times its readings.
pub fn path_failure(graph: &Graph<'_>, conds: &Conditions, path: &QueryPath) -> Option<String> {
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

// ---------------------------------------------------------------------------------------------
// Showing paths
// ---------------------------------------------------------------------------------------------

pub fn show_vertex(v: &Vertex) -> String {
    format!("{}:{}{}", v.0.0.id, v.0.1, v.1)
}

pub fn show_steps(start: &Node, steps: &[Step]) -> String {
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

pub fn show_site(site: PackedInsnSiteId) -> String {
    let s = InsnSiteId::try_from(&site).unwrap();
    format!("{}@{}", s.insn_id.id, s.func_id.id)
}
