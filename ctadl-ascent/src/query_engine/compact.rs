/*! The taint graph the query searches, with dense variable ids and array adjacency.

[`CompactGraph`] is implicit: its edges are computed on demand from indexed program tables, never
materialized. They cover direct assigns with path substitution, deep reads, address computations
off a tainted value, field-alias back-flow from loads, the backward copy hop that carries object
identity (see [`ObjectScope`]), and formal/actual call-boundary steps. A node names its variable
by a dense [`VarId`] instead of a `(FunctionId, FlowVariable)` key, and the successor function
finds a variable's edges by indexing arrays with that id: no hash lookup keyed by function or
variable.

# Variable ids

Every variable key a search can reach is numbered when the graph is built:

- both ends of every `assign` row, each under [`home`]: a global is the global frame's;
- both ends of every `deep_assign` row, the same way;
- every `formal_param` key;
- for every call and every formal of its callee that can flow out, the caller's call-argument
  variable the return step lands on;
- every endpoint's own key, which is not homed, and its homed key, where the steps an endpoint
  adds (a source's or sink's `#value`, a saturating sink's longer path) land.

The ids of one function are contiguous, and functions are in ascending [`FunctionId`] order, so
the global frame, whose id is the largest, comes last. A function with ids is a *block*, and
blocks are numbered densely in that same order. Within a function, ids are in first-appearance
order; nothing may depend on it.

The keys are first numbered as the facts are read, which interleaves functions, and then
renumbered by a counting sort on function. So a block is one id range, a node's block is one
array read, and whether a step crosses blocks (a `Global` step) is one comparison. Since block
order is [`FunctionId`] order, the search's discovery order follows function ids and content,
not the order of the index's rows.

# Edges

One array of edges per kind, and per kind one offset per variable: a variable's list ends where
the next one's starts. Every list is in content order: the search tries successors in list
order, so that order decides which path it finds, and the index's row order depends on handles.
Whether an `Intra` step is a `Global` one is decided when the graph is built: it is when its two
ends are in different blocks.

# Wildcard sinks

A wildcard sink on a port `a.q` ([`QueryFacts::wildcard_sinks`]) is one endpoint, on the port,
and matches a taint at any extension `a.q.r`, at whichever access path the taint reaches `a`:
one the sink's own function names, one a callee wrote (`a.<extras>.k` after a helper's
`putExtra`), or one a caller passed in. Every such access path the search reaches is already in
the program's path set, the gate of every step, so nothing is expanded up front: a state on a
strict extension of a selected port is a target there (`answer::Sinks`), and the finding
names the access path it reached. A sink matches `a.q.r.#value` at `a.q.r`, as an exact sink
matches its `#value` (`sink_of_value`): the graph takes a *hit* step from the one to the other,
whose node has no successors, so the value taint does not flow on from its container.

# Absorptions

With bodiless callees ([`QueryFacts::bodiless`]), each call-argument variable `call_arg(insn, k)`,
`k >= 0`, of a call to one has an absorption `(callee, k)` per bodiless callee of the call, in a
side table built once with the graph. A variable that holds a sink endpoint, wildcard or not, has
none: the sink says what that argument is. Nor does an argument of a call that is a sanitizer
site ([`QueryFacts::sanitizers`]): what the call hands back is safe. The table changes no edge;
an absorbing search reads it to tell its targets (`answer::Targets`).

# Sanitizers

A sanitizer site ([`QueryFacts::sanitizers`]) is a barrier on its call-argument variable, at the
port's access path. A crossing of the call onto that variable, at the access path or an
extension of it, is not a successor: what the call writes there is safe. Every other step onto
the variable is kept, the caller's copy of an actual into it among them, so data still enters
the call. The barriers are the graph's, the same for every search.
*/

use std::cmp::Ordering;
use std::mem::size_of;

use crate::facts::{
    CallArgId, FlowEdge, FlowVariable, FormalIndex, FormalType, FunctionId, GLOBAL_FRAME,
    InsnSiteId, PackedInsnSiteId, Path, TaintDirection, TaintLevel, TaintState, isout,
};

use ctadl_ir::graph::sweep::{
    BlockSuccessors, SweepScratch, SweepSearch, sweep_annotated_paths_from_set,
};
use ctadl_ir::graph::{LazyAnnotation, LazySuccessors, Visit};

use super::QueryFacts;
use super::search::{HashMap, HashSet, ObjectScope, TaintNode, TaintVertex, state_after};

/// The function a vertex `v` of `f` is a node of: `f`, or the global frame for a global, which
/// every function shares.
#[inline]
fn home(f: FunctionId, v: &FlowVariable) -> FunctionId {
    if v.is_global() { GLOBAL_FRAME } else { f }
}

/// Whether `p` ends in `#value`.
pub(crate) fn ends_in_value(p: &Path) -> bool {
    p.iter().last().is_some_and(|s| s.is_value())
}

/// `p` without its last segment, when that is `#value`.
fn value_base(p: &Path) -> Option<Path> {
    let segments: Vec<_> = p.iter().cloned().collect();
    let (last, init) = segments.split_last()?;
    last.is_value()
        .then(|| Path::from_accesses(init.iter().cloned()))
}

/// `p·#value`, when it is a materialized path and `p` does not already end in `#value`.
fn value_path(p: &Path, paths: &HashSet<Path>) -> Option<Path> {
    if ends_in_value(p) {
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

/// True for the empty path and `#value`: a taint there is about the variable's own value.
fn is_value_path(p: &Path) -> bool {
    p.is_empty() || p.is_value()
}

/// The scope of a taint at `p` carried back to what its variable was read from, by the object
/// hop or the field-alias back-flow, or `None`: never from `Fixed`, `All` from a field taint,
/// and from a value taint only a whole write, as `Whole`. See [`ObjectScope`].
fn alias_scope(scope: ObjectScope, p: &Path) -> Option<ObjectScope> {
    match scope {
        ObjectScope::Fixed => None,
        ObjectScope::All if is_value_path(p) => None,
        ObjectScope::Whole if is_value_path(p) => Some(ObjectScope::Whole),
        ObjectScope::All | ObjectScope::Whole => Some(ObjectScope::All),
    }
}

/// True for a call's return vertex.
fn is_call_return(v: &FlowVariable) -> bool {
    v.as_call_arg()
        .and_then(|c| CallArgId::try_from(c).ok())
        .is_some_and(|c| c.formal == crate::codegen::RETURN_INDEX)
}

/// The dense number of a variable key `(function, variable)`.
pub(crate) type VarId = u32;

type Key = (FunctionId, FlowVariable);

const LEVEL_MASK: u32 = 0b11;
const FIXED_BIT: u32 = 0b100;
const RESTRICTED_BIT: u32 = 0b1000;
const WHOLE_BIT: u32 = 0b1_0000;
/// A wildcard sink hit: a step from an extension `a.q.r.#value` of a wildcard sink's port
/// `a.q` to `a.q.r`, the target. Its node has no successors (see the module docs).
const HIT_BIT: u32 = 0b10_0000;
/// The flags take the low byte of a node's bits, the origin the 24 bits above them.
const ORIGIN_SHIFT: u32 = 8;
const FLAG_MASK: u32 = (1 << ORIGIN_SHIFT) - 1;
/// The number of origins a node can name.
const ORIGINS: u32 = (1 << (32 - ORIGIN_SHIFT)) - 1;

fn level_bits(level: TaintLevel) -> u32 {
    match level {
        TaintLevel::Bottom => 0,
        TaintLevel::Saturating => 1,
        TaintLevel::Plain => 2,
    }
}

/// A node of the compact graph: a variable, a path, a [`TaintLevel`], an [`ObjectScope`] and an
/// origin, the last three in one word. The level and scope live in the node, not the annotation,
/// because successor generation sees only the node, and a saturating node generates extra edges a
/// plain one does not, just as an `All` or `Whole` node generates the backward copy hop and load
/// back-flow a `Fixed` one does not, and a `Whole` one generates them at a value path too. The
/// [`TaintState`] call/return discipline stays the annotation: the three are orthogonal.
///
/// The origin is nothing, or the number of a shared vertex (see [`SharedVertices`]) whose start
/// the node is reached from across no call and no global step. Successor generation ignores it,
/// except to pass it on as [`CompactGraph::successors_into`] says: a node with an origin has the
/// successors of the node without. Being part of the node, it is part of the visited key, so a
/// node with an origin and the same node without are two states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CompactNode {
    var: VarId,
    path: Path,
    bits: u32,
}

/// A [`CompactNode`] with the [`TaintState`] it is reached in, in the node's flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CompactState {
    var: VarId,
    path: Path,
    bits: u32,
}

const _: () = assert!(size_of::<CompactNode>() <= 12);
const _: () = assert!(size_of::<CompactState>() <= 12);

impl CompactNode {
    /// A node with no origin.
    pub(crate) fn new(var: VarId, path: Path, level: TaintLevel, scope: ObjectScope) -> Self {
        let scope = match scope {
            ObjectScope::All => 0,
            ObjectScope::Fixed => FIXED_BIT,
            ObjectScope::Whole => WHOLE_BIT,
        };
        CompactNode {
            var,
            path,
            bits: level_bits(level) | scope,
        }
    }

    pub(crate) fn var(&self) -> VarId {
        self.var
    }

    pub(crate) fn path(&self) -> Path {
        self.path
    }

    pub(crate) fn level(&self) -> TaintLevel {
        match self.bits & LEVEL_MASK {
            0 => TaintLevel::Bottom,
            1 => TaintLevel::Saturating,
            _ => TaintLevel::Plain,
        }
    }

    pub(crate) fn scope(&self) -> ObjectScope {
        if self.bits & FIXED_BIT != 0 {
            ObjectScope::Fixed
        } else if self.bits & WHOLE_BIT != 0 {
            ObjectScope::Whole
        } else {
            ObjectScope::All
        }
    }

    /// The number of the shared vertex this node is on a home route of, if any.
    pub(crate) fn origin(&self) -> Option<u32> {
        self.origin_bits().checked_sub(1)
    }

    /// This node with origin `origin`.
    ///
    /// # Panics
    ///
    /// If `origin` is not below [`ORIGINS`].
    pub(crate) fn with_origin(&self, origin: Option<u32>) -> Self {
        let bits = origin.map_or(0, |o| {
            assert!(o < ORIGINS, "an origin below 2^24 - 1");
            o + 1
        });
        self.with_origin_bits(bits)
    }

    /// The origin as it is stored: zero for none, `index + 1` otherwise.
    #[inline]
    fn origin_bits(&self) -> u32 {
        self.bits >> ORIGIN_SHIFT
    }

    #[inline]
    fn with_origin_bits(&self, bits: u32) -> Self {
        CompactNode {
            var: self.var,
            path: self.path,
            bits: (self.bits & FLAG_MASK) | (bits << ORIGIN_SHIFT),
        }
    }

    /// The state of this node in `state`, its origin included.
    pub(crate) fn with_state(&self, state: TaintState) -> CompactState {
        let state = match state {
            TaintState::Free => 0,
            TaintState::Restricted => RESTRICTED_BIT,
        };
        CompactState {
            var: self.var,
            path: self.path,
            bits: self.bits | state,
        }
    }
}

#[cfg(test)]
impl CompactState {
    pub(crate) fn node(&self) -> CompactNode {
        CompactNode {
            var: self.var,
            path: self.path,
            bits: self.bits & !RESTRICTED_BIT,
        }
    }

    pub(crate) fn state(&self) -> TaintState {
        if self.bits & RESTRICTED_BIT == 0 {
            TaintState::Free
        } else {
            TaintState::Restricted
        }
    }
}

/// The shared vertices of a set of start nodes and target vertices, those with a start and a
/// target on them, numbered in the order of their first start. A start on a shared vertex
/// begins with its number as its origin; a plain and a saturating start on one vertex have the
/// same. For an absorbing query they are numbered by variable instead (see
/// [`by_variable`](Self::by_variable)).
pub(crate) struct SharedVertices {
    /// The vertex of each number; by variable, the variable at the empty access path.
    vertices: Vec<(VarId, Path)>,
    /// The number of each vertex.
    numbers: HashMap<(VarId, Path), u32>,
    by_variable: bool,
}

impl SharedVertices {
    /// The shared vertices of the start nodes `starts` and the vertices `is_target` holds. With
    /// none, it allocates nothing.
    ///
    /// # Panics
    ///
    /// If there are 2^24 shared vertices or more.
    pub(crate) fn new(starts: &[CompactNode], is_target: impl Fn(&(VarId, Path)) -> bool) -> Self {
        let mut shared = SharedVertices {
            vertices: Vec::new(),
            numbers: HashMap::default(),
            by_variable: false,
        };
        for start in starts {
            let vertex = (start.var, start.path);
            if is_target(&vertex) {
                shared.number(vertex);
            }
        }
        shared
    }

    /// The shared variables of the start nodes `starts`, for an absorbing query: those of a
    /// start whose variable `has_absorptions` holds, numbered by variable in the order of their
    /// first start. Every start on a shared variable, at any access path, has its number as its
    /// origin, and a node is home on any vertex of its origin's variable.
    ///
    /// # Panics
    ///
    /// If there are 2^24 shared variables or more.
    pub(crate) fn by_variable(
        starts: &[CompactNode],
        has_absorptions: impl Fn(VarId) -> bool,
    ) -> Self {
        let mut shared = SharedVertices {
            vertices: Vec::new(),
            numbers: HashMap::default(),
            by_variable: true,
        };
        for start in starts {
            if has_absorptions(start.var) {
                shared.number((start.var, Path::empty()));
            }
        }
        shared
    }

    /// Gives `vertex` the next number, unless it has one.
    fn number(&mut self, vertex: (VarId, Path)) {
        if !self.numbers.contains_key(&vertex) {
            let number = self.vertices.len() as u32;
            assert!(number < ORIGINS, "fewer than 2^24 shared vertices");
            self.numbers.insert(vertex, number);
            self.vertices.push(vertex);
        }
    }

    /// The vertex `node` is numbered by: its own, or by variable its variable's.
    fn vertex(&self, node: &CompactNode) -> (VarId, Path) {
        if self.by_variable {
            (node.var, Path::empty())
        } else {
            (node.var, node.path)
        }
    }

    /// The number of shared vertices.
    pub(crate) fn len(&self) -> usize {
        self.vertices.len()
    }

    /// `node` with its vertex's number as its origin when its vertex is shared, otherwise
    /// `node` unchanged.
    pub(crate) fn start(&self, node: CompactNode) -> CompactNode {
        match self.numbers.get(&self.vertex(&node)) {
            Some(number) => node.with_origin(Some(*number)),
            None => node,
        }
    }

    /// Whether `node` has an origin and is on that origin's vertex, or by variable on any vertex
    /// of its variable: the start, or a home route come back to it.
    pub(crate) fn is_home(&self, node: &CompactNode) -> bool {
        node.origin()
            .is_some_and(|o| self.vertices[o as usize] == self.vertex(node))
    }
}

/// The destination of an `Intra` step, and whether the step is a `Global` one.
#[derive(Clone, Copy, Debug)]
struct Target(u32);

const GLOBAL_BIT: u32 = 1 << 31;

impl Target {
    fn new(var: VarId, global: bool) -> Self {
        Target(var | if global { GLOBAL_BIT } else { 0 })
    }

    fn var(self) -> VarId {
        self.0 & !GLOBAL_BIT
    }

    fn edge(self) -> FlowEdge {
        if self.0 & GLOBAL_BIT == 0 {
            FlowEdge::Intra
        } else {
            FlowEdge::Global
        }
    }
}

/// An `assign` row from its source: the destination and the paths `dst.dp = src.sp`.
#[derive(Clone, Copy, Debug)]
struct AssignEdge {
    dst: Target,
    dp: Path,
    sp: Path,
}

/// An address computation `dst.dp = src.(key·[n])` from its source.
#[derive(Clone, Copy, Debug)]
struct AddrEdge {
    key: Path,
    dst: Target,
    dp: Path,
}

/// A deep read `dst.d <-* src.key` from its source.
#[derive(Clone, Copy, Debug)]
struct DeepEdge {
    key: Path,
    dst: Target,
    d: Path,
}

/// A load `x = a.q`, from either end: `other` is the end it is not listed under.
#[derive(Clone, Copy, Debug)]
struct LoadEdge {
    other: Target,
    q: Path,
}

/// A call or return step: the call site and the variable it lands on.
type CallEdge = (PackedInsnSiteId, VarId);

/// A call and a formal of its callee, as ids: `actual` is the caller's call-argument variable
/// for the formal, or [`NO_VAR`] when it has no id, and `out` is whether the formal can flow out.
struct Pair {
    site: PackedInsnSiteId,
    callee: FunctionId,
    formal: VarId,
    actual: VarId,
    out: bool,
}

const NO_VAR: VarId = VarId::MAX;

/// Entries on a few of the graph's variables, looked up by a step's destination. A bit per
/// variable says whether it has any, so a step onto a variable without costs one bit test; the
/// entries are one flat list, and a hash map gives each variable's `(start, len)` in it. With no
/// entry it allocates nothing, so it costs O(variables / 8 + entries) bytes only when it has one.
struct SideTable<E> {
    /// A bit per variable, set when it has an entry; empty when no variable has one.
    has: Vec<u64>,
    /// Each variable's entries, as `(start, len)` in `entries`.
    ranges: HashMap<VarId, (u32, u32)>,
    entries: Vec<E>,
}

impl<E> SideTable<E> {
    /// The table over `n` variables of `rows`, each a variable and an entry on it. A variable's
    /// entries keep their order in `rows`.
    fn new(n: usize, mut rows: Vec<(VarId, E)>) -> Self {
        let mut table = SideTable {
            has: Vec::new(),
            ranges: HashMap::default(),
            entries: Vec::with_capacity(rows.len()),
        };
        if rows.is_empty() {
            return table;
        }
        rows.sort_by_key(|(v, _)| *v);
        table.has = vec![0; n.div_ceil(64)];
        for (v, entry) in rows {
            table.has[v as usize / 64] |= 1 << (v % 64);
            let start = table.entries.len() as u32;
            table.ranges.entry(v).or_insert((start, 0)).1 += 1;
            table.entries.push(entry);
        }
        table
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `v` has an entry.
    #[inline(always)]
    fn has(&self, v: VarId) -> bool {
        self.has
            .get(v as usize / 64)
            .is_some_and(|w| w >> (v % 64) & 1 != 0)
    }

    /// The entries on `v`.
    fn of(&self, v: VarId) -> &[E] {
        self.ranges.get(&v).map_or(&[], |&(start, len)| {
            &self.entries[start as usize..(start + len) as usize]
        })
    }

    fn bytes(&self) -> usize {
        self.has.capacity() * size_of::<u64>()
            + self.ranges.capacity() * (size_of::<(VarId, (u32, u32))>() + 1)
            + self.entries.capacity() * size_of::<E>()
    }
}

/// An absorption: a bodiless callee and an argument position `k`. The tuple order is content
/// order.
pub(crate) type Absorption = (FunctionId, FormalIndex);

/// A sanitizer site's port on its call-argument variable: a crossing of the call onto the
/// variable at `path` or an extension of it is not taken. `actual` is the variable the call
/// wires to the port, under [`home`], or [`NO_VAR`]: a step from any other global onto the
/// port is a summary of a callee that hands back a global it read, and so a crossing.
#[derive(Clone, Copy, Debug)]
struct Barrier {
    path: Path,
    actual: VarId,
}

/// Lists of edges per variable: `edges[offsets[v]..offsets[v + 1]]` is `v`'s.
struct Adjacency<E> {
    offsets: Vec<u32>,
    edges: Vec<E>,
}

impl<E> Adjacency<E> {
    #[inline]
    fn of(&self, v: VarId) -> &[E] {
        let v = v as usize;
        &self.edges[self.offsets[v] as usize..self.offsets[v + 1] as usize]
    }

    fn bytes(&self) -> usize {
        self.offsets.len() * size_of::<u32>() + self.edges.len() * size_of::<E>()
    }
}

/// Builds an [`Adjacency`] over `n` variables from the items `each` yields, each with the
/// variable it is listed under: a count per variable, then a fill. Each list is sorted by `cmp`,
/// runs of items `same` calls equal keep their first, and `emit` turns an item into an edge.
/// `each` is called twice and must yield the same items both times.
fn bucketed<T: Copy, E>(
    n: usize,
    each: impl Fn(&mut dyn FnMut(VarId, T)),
    cmp: impl Fn(&T, &T) -> Ordering,
    same: impl Fn(&T, &T) -> bool,
    mut emit: impl FnMut(VarId, T) -> E,
) -> Adjacency<E> {
    // `ends[v]` is where `v`'s list ends, then, after the fill, where it starts.
    let mut ends = vec![0u32; n + 1];
    let mut first: Option<T> = None;
    each(&mut |v, t| {
        ends[v as usize] += 1;
        first.get_or_insert(t);
    });
    let mut total: u32 = 0;
    for e in &mut ends[..n] {
        total = total
            .checked_add(*e)
            .expect("fewer than 2^32 edges of a kind");
        *e = total;
    }
    ends[n] = total;
    let mut items = first.map_or_else(Vec::new, |t| vec![t; total as usize]);
    each(&mut |v, t| {
        let end = &mut ends[v as usize];
        *end -= 1;
        items[*end as usize] = t;
    });

    let mut offsets = ends;
    let mut edges = Vec::with_capacity(items.len());
    let mut start = 0usize;
    for v in 0..n {
        let end = offsets[v + 1] as usize;
        offsets[v] = edges.len() as u32;
        let list = &mut items[start..end];
        list.sort_unstable_by(&cmp);
        for (i, t) in list.iter().enumerate() {
            if i == 0 || !same(&list[i - 1], t) {
                edges.push(emit(v as VarId, *t));
            }
        }
        start = end;
    }
    offsets[n] = edges.len() as u32;
    edges.shrink_to_fit();
    Adjacency { offsets, edges }
}

/// Whether a formal of type `ty` can flow out of its function at some path.
fn may_flow_out(formal: FormalIndex, ty: FormalType) -> bool {
    *formal < 0 || ty != FormalType::Copied
}

/// The ids given so far, in first-appearance order.
#[derive(Default)]
struct Numbering {
    ids: HashMap<Key, u32>,
    keys: Vec<Key>,
}

impl Numbering {
    fn number(&mut self, key: Key) -> u32 {
        let next = self.keys.len() as u32;
        let keys = &mut self.keys;
        *self.ids.entry(key).or_insert_with(|| {
            keys.push(key);
            next
        })
    }
}

/// The taint graph over dense variable ids (see the module docs).
pub(crate) struct CompactGraph {
    /// The key of each id.
    keys: Vec<Key>,
    /// The block of each id.
    block_of: Vec<u32>,
    /// The first id of each block, and one past the last id at the end.
    block_start: Vec<VarId>,
    /// The function of each block.
    block_function: Vec<FunctionId>,
    /// The ids of the endpoints' own keys, for translating start nodes and targets.
    endpoint_ids: HashMap<Key, VarId>,

    /// `assign` rows `dst.dp = src.sp` by the id of `home(f, src)`. A global's are its loads in
    /// every function.
    assign_by_src: Adjacency<AssignEdge>,
    /// Address computations `dst.dp = src.(k·[n])`, rows whose source path ends in an offset
    /// (C's `&a[2]`, pcode's `PTRADD`), by source id and keyed by the path `k` before the
    /// offset.
    addrs_by_src: Adjacency<AddrEdge>,
    /// Deep reads `y.d <-* x.key` by the id of `home(f, x)`, grouped by key. Forward only: no
    /// other list holds them, so no step moves a label from `y` back to `x`.
    deep_by_src: Adjacency<DeepEdge>,
    /// Field/offset loads `x = a.q` (destination path empty, `q` non-empty) by the id of `x`'s
    /// own key.
    loads_by_dst: Adjacency<LoadEdge>,
    /// The same loads by the id of `home(f, a)`.
    loads_by_src: Adjacency<LoadEdge>,
    /// Whole-variable copies `dst = src` (both paths empty) by the id of `dst`'s own key,
    /// deduplicated: the backward direction of the copy graph (the forward direction is in
    /// `assign_by_src`). Two kinds of copy are left out. A copy that writes a formal: codegen emits `formal_i = v_k` at the return to
    /// hand the parameter's final version back to the caller, and since a formal is one node
    /// rather than an SSA chain, hopping back across it would fuse the values entering and
    /// leaving the function, the same cycle the index's `alias_of_formal` refuses to close. And
    /// a copy into a call's return: the return is derived from the arguments by summary edges,
    /// not a copied reference.
    copies_by_dst: Adjacency<Target>,
    /// The `formal_param` type of each id; the last row of a key wins.
    formal_ty: Vec<Option<FormalType>>,
    /// Per formal that can flow out, a return step to each caller's call-argument variable, in
    /// call-site order.
    returns: Adjacency<CallEdge>,
    /// Per call-argument variable, a call step to the formal of each callee that has one, in
    /// callee order.
    calls: Adjacency<CallEdge>,

    /// The materialized paths.
    paths: HashSet<Path>,
    /// The sink paths on each variable, from the backward endpoints, with the step to the
    /// sink's homed key. Bounded by the number of sinks.
    sink_ext_by_var: HashMap<VarId, (Target, Vec<Path>)>,
    /// The wildcard sink ports on each variable, with the step to its homed key, where a hit
    /// lands.
    wildcard_ports: HashMap<VarId, (Target, Vec<Path>)>,
    /// Each source vertex `v.p`, keyed to the step to its `#value` vertex `v.p.#value`. Empty
    /// when the program has no `#value` paths (see [`ctadl_ir::cir::PathSegment::Value`]).
    value_of_source: HashMap<(VarId, Path), (Target, Path)>,
    /// Each `#value` vertex `v.p.#value` of a sink vertex `v.p`, keyed to the step to `v.p`.
    sink_of_value: HashMap<(VarId, Path), (Target, Path)>,
    /// The absorptions of each call-argument variable `call_arg(insn, k)`, `k >= 0`, of a call
    /// with a bodiless callee ([`QueryFacts::bodiless`]), one per such callee, sorted. A
    /// variable that holds a sink endpoint has none.
    absorptions: SideTable<Absorption>,
    /// The sanitizer sites' barriers, by their call-argument variable.
    barriers: SideTable<Barrier>,
}

/// The sorted `(key, value)` rows whose key is `k`.
fn rows_of<K: Ord + Copy, V>(rows: &[(K, V)], k: K) -> &[(K, V)] {
    let lo = rows.partition_point(|(r, _)| *r < k);
    let hi = lo + rows[lo..].partition_point(|(r, _)| *r <= k);
    &rows[lo..hi]
}

impl CompactGraph {
    pub(crate) fn new(facts: &QueryFacts) -> Self {
        // Give each `(function, variable)` key a dense id, recording each `assign` row's two ends.
        // Half the `assign` rows: below the number of keys on large programs, so the table
        // skips its early rehashes, and not so far above it on small ones that it wastes memory.
        let mut num = Numbering {
            ids: HashMap::with_capacity_and_hasher(facts.assign.len() / 2, Default::default()),
            keys: Vec::with_capacity(facts.assign.len() / 2),
        };
        let mut src_id: Vec<u32> = Vec::with_capacity(facts.assign.len());
        let mut dst_id: Vec<u32> = Vec::with_capacity(facts.assign.len());
        // The index saves rows grouped by function, so a row's source is most often the previous
        // row's.
        let mut last_src: Option<(Key, u32)> = None;
        for (f, dst, _, src, _) in &facts.assign {
            dst_id.push(num.number((home(*f, dst), *dst)));
            let key = (home(*f, src), *src);
            let id = match last_src {
                Some((k, id)) if k == key => id,
                _ => num.number(key),
            };
            last_src = Some((key, id));
            src_id.push(id);
        }
        let (mut deep_src_id, mut deep_dst_id): (Vec<u32>, Vec<u32>) = facts
            .deep_assign
            .iter()
            .map(|(f, y, _, x, _)| (num.number((home(*f, x), *x)), num.number((home(*f, y), *y))))
            .unzip();
        let mut formal_ty_given: Vec<Option<FormalType>> = Vec::new();
        let mut formals: Vec<(FunctionId, i16, u32)> = Vec::new();
        for (f, v, ty) in &facts.formal_param {
            let i = num.number((*f, *v));
            if formal_ty_given.len() <= i as usize {
                formal_ty_given.resize(i as usize + 1, None);
            }
            formal_ty_given[i as usize] = Some(*ty);
            if let Some(formal) = v.as_formal() {
                formals.push((*f, *formal, i));
            }
        }
        formals.sort_unstable();
        formals.dedup();
        for (ep,) in &facts.endpoints {
            let (f, v) = (ep.infunc, ep.vertex.0);
            num.number((f, v));
            num.number((home(f, &v), v));
        }
        // Every (call, callee formal) pair with its caller's call-argument variable: numbered
        // when the formal can flow out, since the return step lands on it, and otherwise looked
        // up once every other key has its number.
        let mut callers: Vec<(FunctionId, PackedInsnSiteId)> =
            facts.call.iter().map(|(site, f)| (*f, *site)).collect();
        callers.sort_unstable();
        let mut pairs: Vec<Pair> = Vec::new();
        let mut unnumbered: Vec<(usize, Key)> = Vec::new();
        for &(callee, i, formal) in &formals {
            let index = FormalIndex::new(i);
            let out = formal_ty_given[formal as usize].is_some_and(|ty| may_flow_out(index, ty));
            for (_, site) in rows_of(&callers, callee) {
                let InsnSiteId { func_id, insn_id } = InsnSiteId::try_from(site).unwrap();
                let key = (func_id, FlowVariable::call_actual(insn_id, index));
                let actual = if out {
                    num.number(key)
                } else {
                    unnumbered.push((pairs.len(), key));
                    NO_VAR
                };
                pairs.push(Pair {
                    site: *site,
                    callee,
                    formal,
                    actual,
                    out,
                });
            }
        }
        drop((callers, formals));
        for (i, key) in unnumbered {
            if let Some(actual) = num.ids.get(&key) {
                pairs[i].actual = *actual;
            }
        }

        // Give the final ids, function by function: count each function's keys, give each
        // function a start in `FunctionId` order (the global frame last), and map every id
        // through `perm` (see "Variable ids" in the module doc).
        let n = num.keys.len();
        assert!(n < GLOBAL_BIT as usize, "fewer than 2^31 variables");
        let n_functions = num
            .keys
            .iter()
            .filter(|(f, _)| *f != GLOBAL_FRAME)
            .map(|(f, _)| f.id as usize + 1)
            .max()
            .unwrap_or(0);
        // A slot per function id, and the last for the global frame.
        let slot = |f: FunctionId| {
            if f == GLOBAL_FRAME {
                n_functions
            } else {
                f.id as usize
            }
        };
        let mut next_of_slot = vec![0u32; n_functions + 1];
        for (f, _) in &num.keys {
            next_of_slot[slot(*f)] += 1;
        }
        let mut block_start: Vec<VarId> = Vec::new();
        let mut block_function: Vec<FunctionId> = Vec::new();
        let mut start = 0u32;
        for (s, count) in next_of_slot.iter_mut().enumerate() {
            if *count > 0 {
                block_start.push(start);
                block_function.push(if s == n_functions {
                    GLOBAL_FRAME
                } else {
                    FunctionId::new(s as u32)
                });
                let c = *count;
                *count = start;
                start += c;
            }
        }
        block_start.push(start);
        let mut perm: Vec<VarId> = Vec::with_capacity(n);
        let mut keys: Vec<Key> = num.keys.clone();
        for key in &num.keys {
            let next = &mut next_of_slot[slot(key.0)];
            perm.push(*next);
            keys[*next as usize] = *key;
            *next += 1;
        }
        drop(next_of_slot);
        num.keys = Vec::new();
        let mut block_of = vec![0u32; n];
        for b in 0..block_function.len() {
            block_of[block_start[b] as usize..block_start[b + 1] as usize].fill(b as u32);
        }
        for i in src_id
            .iter_mut()
            .chain(dst_id.iter_mut())
            .chain(deep_src_id.iter_mut())
            .chain(deep_dst_id.iter_mut())
        {
            *i = perm[*i as usize];
        }
        for pair in &mut pairs {
            pair.formal = perm[pair.formal as usize];
            if pair.actual != NO_VAR {
                pair.actual = perm[pair.actual as usize];
            }
        }
        let mut formal_ty = vec![None; n];
        for (i, ty) in formal_ty_given.into_iter().enumerate() {
            formal_ty[perm[i] as usize] = ty;
        }
        let id = |k: &Key| num.ids.get(k).map(|i| perm[*i as usize]);
        let target = |from: VarId, to: VarId| {
            Target::new(to, block_of[from as usize] != block_of[to as usize])
        };
        // The id of a row's own `(function, destination)` key, when it has one: a global's
        // is an endpoint's or none.
        let own_dst = |row: usize| {
            let (f, dst, ..) = &facts.assign[row];
            if home(*f, dst) == *f {
                Some(dst_id[row])
            } else {
                id(&(*f, *dst))
            }
        };

        // The edge kinds, one at a time.
        let assign = &facts.assign;
        let assign_by_src = bucketed(
            n,
            |push| {
                for (row, (f, dst, dp, _, sp)) in assign.iter().enumerate() {
                    push(src_id[row], (*dst, *f, *dp, *sp, row as u32));
                }
            },
            |a, b| {
                a.1.cmp(&b.1)
                    .then_with(|| a.0.content_cmp(&b.0))
                    .then_with(|| a.2.content_cmp(&b.2))
                    .then_with(|| a.3.content_cmp(&b.3))
            },
            |_, _| false,
            |v, (_, _, dp, sp, row)| AssignEdge {
                dst: target(v, dst_id[row as usize]),
                dp,
                sp,
            },
        );
        let addr_keys: Vec<Option<Path>> = assign
            .iter()
            .map(|(.., sp)| sp.split_trailing_offset().map(|(k, _)| k))
            .collect();
        let addrs_by_src = bucketed(
            n,
            |push| {
                for (row, (f, dst, dp, ..)) in assign.iter().enumerate() {
                    if let Some(k) = addr_keys[row] {
                        push(src_id[row], (*dst, k, *f, *dp, row as u32));
                    }
                }
            },
            |a, b| {
                a.1.content_cmp(&b.1)
                    .then_with(|| a.2.cmp(&b.2))
                    .then_with(|| a.0.content_cmp(&b.0))
                    .then_with(|| a.3.content_cmp(&b.3))
            },
            |_, _| false,
            |v, (_, key, _, dp, row)| AddrEdge {
                key,
                dst: target(v, dst_id[row as usize]),
                dp,
            },
        );
        drop(addr_keys);
        let deep_by_src = bucketed(
            n,
            |push| {
                for (row, (f, y, d, _, key)) in facts.deep_assign.iter().enumerate() {
                    push(deep_src_id[row], (*key, *f, *y, *d, row as u32));
                }
            },
            |a, b| {
                a.0.content_cmp(&b.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.content_cmp(&b.2))
                    .then_with(|| a.3.content_cmp(&b.3))
            },
            |a, b| a.0 == b.0 && a.1 == b.1 && a.2 == b.2 && a.3 == b.3,
            |v, (key, _, _, d, row)| DeepEdge {
                key,
                dst: target(v, deep_dst_id[row as usize]),
                d,
            },
        );
        drop((deep_src_id, deep_dst_id));
        let is_load = |dp: &Path, sp: &Path| dp.is_empty() && !sp.is_empty();
        let loads_by_dst = bucketed(
            n,
            |push| {
                for (row, (_, _, dp, src, sp)) in assign.iter().enumerate() {
                    if is_load(dp, sp)
                        && let Some(v) = own_dst(row)
                    {
                        push(v, (*src, *sp, row as u32));
                    }
                }
            },
            |a, b| a.0.content_cmp(&b.0).then_with(|| a.1.content_cmp(&b.1)),
            |_, _| false,
            |v, (_, q, row)| LoadEdge {
                other: target(v, src_id[row as usize]),
                q,
            },
        );
        let loads_by_src = bucketed(
            n,
            |push| {
                for (row, (f, dst, dp, _, sp)) in assign.iter().enumerate() {
                    if is_load(dp, sp) {
                        push(src_id[row], (*dst, *f, *sp, row as u32));
                    }
                }
            },
            |a, b| {
                a.1.cmp(&b.1)
                    .then_with(|| a.0.content_cmp(&b.0))
                    .then_with(|| a.2.content_cmp(&b.2))
            },
            |_, _| false,
            |v, (_, _, q, row)| LoadEdge {
                other: target(v, dst_id[row as usize]),
                q,
            },
        );
        let copies_by_dst = bucketed(
            n,
            |push| {
                for (row, (_, dst, dp, src, sp)) in assign.iter().enumerate() {
                    if dp.is_empty()
                        && sp.is_empty()
                        && dst.as_formal().is_none()
                        && dst != src
                        && !is_call_return(dst)
                        && let Some(v) = own_dst(row)
                    {
                        push(v, (*src, row as u32));
                    }
                }
            },
            |a, b| a.0.content_cmp(&b.0),
            |a, b| a.0 == b.0,
            |v, (_, row)| target(v, src_id[row as usize]),
        );
        drop((src_id, dst_id));

        let returns = bucketed(
            n,
            |push| {
                for p in pairs.iter().filter(|p| p.out) {
                    push(p.formal, (p.site, p.actual));
                }
            },
            |a, b| a.0.cmp(&b.0),
            |_, _| false,
            |_, step| step,
        );
        let calls = bucketed(
            n,
            |push| {
                for p in pairs.iter().filter(|p| p.actual != NO_VAR) {
                    push(p.actual, (p.callee, p.site, p.formal));
                }
            },
            |a, b| a.0.cmp(&b.0),
            |_, _| false,
            |_, (_, site, formal)| (site, formal),
        );
        drop(pairs);

        let paths: HashSet<Path> = facts.paths.iter().map(|(p,)| *p).collect();

        // The endpoints' own keys, and the steps an endpoint adds.
        let mut endpoint_ids: HashMap<Key, VarId> =
            HashMap::with_capacity_and_hasher(facts.endpoints.len(), Default::default());
        let mut sink_ext_by_var: HashMap<VarId, (Target, Vec<Path>)> = HashMap::default();
        let mut value_of_source: HashMap<(VarId, Path), (Target, Path)> = HashMap::default();
        let mut sink_of_value: HashMap<(VarId, Path), (Target, Path)> = HashMap::default();
        for (ep,) in &facts.endpoints {
            let (f, v, p) = (ep.infunc, ep.vertex.0, ep.vertex.1);
            let own = id(&(f, v)).expect("an endpoint's key is numbered");
            let to = target(
                own,
                id(&(home(f, &v), v)).expect("an endpoint's homed key is numbered"),
            );
            endpoint_ids.insert((f, v), own);
            if ep.direction == TaintDirection::Backward {
                sink_ext_by_var
                    .entry(own)
                    .or_insert_with(|| (to, Vec::new()))
                    .1
                    .push(p);
            }
            let Some(vp) = value_path(&p, &paths) else {
                continue;
            };
            match ep.direction {
                TaintDirection::Forward => {
                    value_of_source.insert((own, p), (to, vp));
                }
                TaintDirection::Backward => {
                    sink_of_value.insert((own, vp), (to, p));
                }
            }
        }
        for (_, sinks) in sink_ext_by_var.values_mut() {
            sinks.sort_unstable_by(|a, b| a.content_cmp(b));
        }
        let mut wildcard_ports: HashMap<VarId, (Target, Vec<Path>)> = HashMap::default();
        for (ep,) in &facts.wildcard_sinks {
            let (f, v, p) = (ep.infunc, ep.vertex.0, ep.vertex.1);
            let own = id(&(f, v)).expect("a wildcard sink is an endpoint");
            let to = target(
                own,
                id(&(home(f, &v), v)).expect("an endpoint's homed key is numbered"),
            );
            wildcard_ports
                .entry(own)
                .or_insert_with(|| (to, Vec::new()))
                .1
                .push(p);
        }
        for (_, ports) in wildcard_ports.values_mut() {
            ports.sort_unstable_by(|a, b| a.content_cmp(b));
            ports.dedup();
        }
        // The calls to bodiless callees, by site, then one pass over `actual_param` for their
        // arguments. An argument with no id has no step onto it, and one with a sink endpoint
        // is the sink's. A call that is a sanitizer site absorbs nothing.
        let mut rows: Vec<(VarId, Absorption)> = Vec::new();
        if !facts.bodiless.is_empty() {
            let mut bodiless: Vec<FunctionId> = facts.bodiless.iter().map(|(f,)| *f).collect();
            bodiless.sort_unstable();
            let mut sanitized: Vec<PackedInsnSiteId> =
                facts.sanitizers.iter().map(|s| s.site).collect();
            sanitized.sort_unstable();
            let mut absorbing_calls: Vec<(PackedInsnSiteId, FunctionId)> = facts
                .call
                .iter()
                .filter(|(site, callee)| {
                    bodiless.binary_search(callee).is_ok() && sanitized.binary_search(site).is_err()
                })
                .copied()
                .collect();
            absorbing_calls.sort_unstable();
            for (site, k, _) in &facts.actual_param {
                if **k < 0 {
                    continue;
                }
                let calls = rows_of(&absorbing_calls, *site);
                if calls.is_empty() {
                    continue;
                }
                let InsnSiteId { func_id, insn_id } = InsnSiteId::try_from(site).unwrap();
                let Some(var) = id(&(func_id, FlowVariable::call_actual(insn_id, *k))) else {
                    continue;
                };
                if !sink_ext_by_var.contains_key(&var) {
                    rows.extend(calls.iter().map(|(_, callee)| (var, (*callee, *k))));
                }
            }
            rows.sort_unstable();
            rows.dedup();
        }
        let absorptions = SideTable::new(n, rows);
        // A site whose variable has no id has no step onto it, and so no barrier.
        let barriers = SideTable::new(
            n,
            facts
                .sanitizers
                .iter()
                .filter_map(|s| {
                    let InsnSiteId { insn_id, .. } = InsnSiteId::try_from(&s.site).unwrap();
                    let var = id(&(s.caller, FlowVariable::call_actual(insn_id, s.formal)))?;
                    let actual = s
                        .actual
                        .and_then(|a| id(&(home(s.caller, &a), a)))
                        .unwrap_or(NO_VAR);
                    Some((
                        var,
                        Barrier {
                            path: s.path,
                            actual,
                        },
                    ))
                })
                .collect(),
        );
        drop(num);

        let graph = CompactGraph {
            keys,
            block_of,
            block_start,
            block_function,
            endpoint_ids,
            assign_by_src,
            addrs_by_src,
            deep_by_src,
            loads_by_dst,
            loads_by_src,
            copies_by_dst,
            formal_ty,
            returns,
            calls,
            paths,
            sink_ext_by_var,
            wildcard_ports,
            value_of_source,
            sink_of_value,
            absorptions,
            barriers,
        };
        graph.log_sizes(facts.call.len());
        graph
    }

    fn log_sizes(&self, call_edges: usize) {
        if !log::log_enabled!(log::Level::Debug) {
            return;
        }
        let bytes: Vec<String> = self
            .sizes()
            .iter()
            .map(|(name, b)| format!("{name}={b}"))
            .collect();
        log::debug!(
            "COMPACT_GRAPH vars={} blocks={} return_steps={} call_steps={} call_edges={} bytes: {}",
            self.keys.len(),
            self.num_blocks(),
            self.returns.edges.len(),
            self.calls.edges.len(),
            call_edges,
            bytes.join(" "),
        );
    }

    /// The bytes each part of the graph holds, by name.
    fn sizes(&self) -> [(&'static str, usize); 19] {
        fn table<K, V>(m: &HashMap<K, V>) -> usize {
            m.capacity() * (size_of::<(K, V)>() + 1)
        }
        let sink_ext_paths: usize = self
            .sink_ext_by_var
            .values()
            .map(|(_, ps)| ps.capacity() * size_of::<Path>())
            .sum();
        [
            ("keys", self.keys.capacity() * size_of::<Key>()),
            ("block_of", self.block_of.capacity() * size_of::<u32>()),
            (
                "blocks",
                self.block_start.capacity() * size_of::<VarId>()
                    + self.block_function.capacity() * size_of::<FunctionId>(),
            ),
            ("endpoint_ids", table(&self.endpoint_ids)),
            ("assign_by_src", self.assign_by_src.bytes()),
            ("addrs_by_src", self.addrs_by_src.bytes()),
            ("deep_by_src", self.deep_by_src.bytes()),
            ("loads_by_dst", self.loads_by_dst.bytes()),
            ("loads_by_src", self.loads_by_src.bytes()),
            ("copies_by_dst", self.copies_by_dst.bytes()),
            (
                "formal_ty",
                self.formal_ty.capacity() * size_of::<Option<FormalType>>(),
            ),
            ("returns", self.returns.bytes()),
            ("calls", self.calls.bytes()),
            ("paths", self.paths.capacity() * (size_of::<Path>() + 1)),
            (
                "sink_ext_by_var",
                table(&self.sink_ext_by_var) + sink_ext_paths,
            ),
            ("value_of_source", table(&self.value_of_source)),
            ("sink_of_value", table(&self.sink_of_value)),
            ("absorptions", self.absorptions.bytes()),
            ("barriers", self.barriers.bytes()),
        ]
    }

    /// The number of variable ids.
    #[cfg(test)]
    pub(crate) fn num_vars(&self) -> usize {
        self.keys.len()
    }

    /// The number of blocks: the functions with at least one variable id, the global frame
    /// last.
    pub(crate) fn num_blocks(&self) -> usize {
        self.block_function.len()
    }

    /// The block of `var`.
    #[inline]
    pub(crate) fn block_of_var(&self, var: VarId) -> u32 {
        self.block_of[var as usize]
    }

    /// The block of `node`.
    #[inline]
    pub(crate) fn block_of(&self, node: &CompactNode) -> u32 {
        self.block_of_var(node.var)
    }

    /// The function of block `block`.
    #[cfg(test)]
    pub(crate) fn block_function(&self, block: u32) -> FunctionId {
        self.block_function[block as usize]
    }

    /// The ids of block `block`.
    #[cfg(test)]
    pub(crate) fn block_vars(&self, block: u32) -> std::ops::Range<VarId> {
        self.block_start[block as usize]..self.block_start[block as usize + 1]
    }

    /// The `(function, variable)` key of `var`.
    pub(crate) fn key_of(&self, var: VarId) -> (FunctionId, FlowVariable) {
        self.keys[var as usize]
    }

    /// Whether any variable has absorptions.
    pub(crate) fn has_any_absorption(&self) -> bool {
        !self.absorptions.is_empty()
    }

    /// Whether `var` has absorptions.
    #[inline]
    pub(crate) fn has_absorptions(&self, var: VarId) -> bool {
        self.absorptions.has(var)
    }

    /// The absorptions of `var`, sorted.
    pub(crate) fn absorptions(&self, var: VarId) -> &[Absorption] {
        self.absorptions.of(var)
    }

    /// The id of an endpoint's own key `(function, variable)`, the key its start node or sink
    /// vertex is on; `None` for a key no endpoint names.
    pub(crate) fn endpoint_var(&self, f: FunctionId, v: FlowVariable) -> Option<VarId> {
        self.endpoint_ids.get(&(f, v)).copied()
    }

    /// The compact node of `node`, whose key is an endpoint's.
    pub(crate) fn endpoint_node(&self, node: &TaintNode) -> Option<CompactNode> {
        let (f, v, p, level, scope) = *node;
        self.endpoint_var(f, v)
            .map(|var| CompactNode::new(var, p, level, scope))
    }

    /// The compact node of a start node, whose key is a source endpoint's.
    ///
    /// # Panics
    ///
    /// If no endpoint names its key: every start node is an endpoint's, so that is a bug.
    pub(crate) fn endpoint_start(&self, node: &TaintNode) -> CompactNode {
        self.endpoint_node(node)
            .unwrap_or_else(|| panic!("start node {node:?} is no endpoint's"))
    }

    /// The `(variable id, path)` of a sink vertex, whose key is a sink endpoint's.
    ///
    /// # Panics
    ///
    /// If no endpoint names its key: every target vertex is an endpoint's, so that is a bug.
    pub(crate) fn endpoint_vertex(&self, vertex: &TaintVertex) -> (VarId, Path) {
        let (f, v, p) = *vertex;
        let var = self
            .endpoint_var(f, v)
            .unwrap_or_else(|| panic!("target vertex {vertex:?} is no endpoint's"));
        (var, p)
    }

    /// A scratch for [`sweep`](Self::sweep), to reuse across the searches of one answer.
    pub(crate) fn scratch(&self) -> SweepScratch {
        SweepScratch::new(BlockSuccessors::num_blocks(self))
    }

    /// One search from `starts`, in sweep order, the blocks being functions (see
    /// [`sweep_annotated_paths_from_set`]), each state annotated with an `A`. `key` packs a
    /// state into its visited key; [`taint_state_key`] is [`TaintState`]'s.
    pub(crate) fn sweep<A, K>(
        &self,
        scratch: &mut SweepScratch,
        starts: impl IntoIterator<Item = CompactNode>,
        key: impl Fn(&CompactNode, &A) -> K,
        visit: impl FnMut(&CompactNode, &A) -> Visit,
    ) -> SweepSearch<CompactNode, FlowEdge, A>
    where
        A: LazyAnnotation<CompactGraph>,
        K: Eq + std::hash::Hash,
    {
        sweep_annotated_paths_from_set(self, scratch, starts, key, visit)
    }

    /// The [`TaintNode`] of `node`. It has no origin: a [`TaintNode`] has no place for one.
    pub(crate) fn taint_node(&self, node: &CompactNode) -> TaintNode {
        let (f, v) = self.key_of(node.var);
        (f, v, node.path, node.level(), node.scope())
    }

    /// Whether `a` and `b` are call-argument variables of one call instruction in one function.
    fn same_call(&self, a: VarId, b: VarId) -> bool {
        let call = |v: VarId| {
            let (f, var) = self.keys[v as usize];
            let CallArgId { insn_id, .. } = CallArgId::try_from(var.as_call_arg()?).ok()?;
            Some((f, insn_id))
        };
        call(a).is_some_and(|c| call(b) == Some(c))
    }

    /// Appends the successors of `node` to `out`, with their edge labels. The taint level rides
    /// along every edge unchanged unless a rule says otherwise, so saturating-ness is preserved
    /// through precise propagation (e.g. across the bare-base copy `formal(1) -> @p1_0`, making
    /// `@p1_0` saturating).
    ///
    /// Each successor has `node`'s origin, except one across a call or a global step, which has
    /// none: a `Call` step, a `Return` step, a summary step, one taken forward along an `assign`
    /// row between two call-argument variables of one call, the call's effect by a summary or a
    /// model, and a global step, one taken forward along an `assign` or `deep_assign` row with
    /// a global end: a function's read or write of a global, or a flow between two globals, an
    /// edge of the global frame. The step from an endpoint's own key to its homed key keeps the
    /// origin, as do the field-alias back-flow and the object hop, which go back along a row.
    ///
    /// A successor is [`ObjectScope::Whole`], a call's write to an argument's whole value, when
    /// it lands at a value path of a call's argument, not its return, by a `Return` step from a
    /// `Shared` formal or by a summary step along an `assign` row; and when it is the object
    /// hop or the field-alias back-flow from a `Whole` node at a value path, or a step that
    /// keeps a `Whole` node's scope. Both steps that make one go across a call, so a `Whole`
    /// node has no origin.
    ///
    /// A sanitized step is left out (see [`cuts`](Self::cuts)). A graph with no barrier
    /// branches on that once per call and gives the successors it would without sanitizers, in
    /// the same order.
    pub(crate) fn successors_into(
        &self,
        node: &CompactNode,
        out: &mut Vec<(CompactNode, FlowEdge)>,
    ) {
        if self.barriers.is_empty() {
            self.successors_cut::<false>(node, out);
        } else {
            self.successors_cut::<true>(node, out);
        }
    }

    /// Whether a step from `from` onto `to` at `p` is a sanitized step: `to` has a barrier at an
    /// access path `p` is an extension of, and the step is a crossing of the barrier's call. A
    /// `Return` step is one (`returning`); a step along an `assign` row, an address step, a
    /// deep read or a saturating read is one when it comes from another call-argument variable
    /// of the call, or from a global other than the barrier's wired actual. The bit test comes
    /// first, inline, so a step onto a variable without a barrier pays only that.
    #[inline(always)]
    fn cuts(&self, from: VarId, to: VarId, p: &Path, returning: bool) -> bool {
        self.barriers.has(to) && self.cuts_barred(from, to, p, returning)
    }

    /// [`cuts`](Self::cuts) for a `to` with a barrier.
    #[cold]
    #[inline(never)]
    fn cuts_barred(&self, from: VarId, to: VarId, p: &Path, returning: bool) -> bool {
        self.barriers.of(to).iter().any(|b| {
            p.is_extension_of(&b.path)
                && (returning
                    || self.same_call(from, to)
                    || (self.keys[from as usize].1.is_global() && from != b.actual))
        })
    }

    /// [`successors_into`](Self::successors_into), testing each step that may cross a call
    /// against the barriers when `BARRED`.
    ///
    /// Not inlined, so that `successors_into` stays a small dispatch and each copy is compiled
    /// on its own.
    #[inline(never)]
    fn successors_cut<const BARRED: bool>(
        &self,
        node: &CompactNode,
        out: &mut Vec<(CompactNode, FlowEdge)>,
    ) {
        let cut =
            |to: VarId, p: &Path, returning: bool| BARRED && self.cuts(node.var, to, p, returning);
        if node.bits & HIT_BIT != 0 {
            return;
        }
        let (v, p, level, scope) = (node.var, node.path, node.level(), node.scope());
        let origin = node.origin_bits();

        // A wildcard sink hit (see the module docs), unless `sink_of_value` below takes the
        // same step to a sink endpoint.
        if let Some((t, ports)) = self.wildcard_ports.get(&v)
            && let Some(base) = value_base(&p)
            && ports.iter().any(|q| base != *q && base.is_extension_of(q))
            && !self.sink_of_value.contains_key(&(v, p))
        {
            let hit = CompactNode::new(t.var(), base, level, scope).with_origin_bits(origin);
            out.push((
                CompactNode {
                    bits: hit.bits | HIT_BIT,
                    ..hit
                },
                t.edge(),
            ));
        }

        // Whether a step to `t` is a summary step. It matters for a node with an origin, which
        // the step clears, and for an `assign` step onto a value path, which it makes a whole
        // write; only then is it asked. Only a node on a call-argument variable takes one, so
        // its own key is read at most once, and a destination's key only when it is.
        let from_call_arg = std::cell::OnceCell::new();
        let summary = |t: Target| {
            t.edge() == FlowEdge::Intra
                && *from_call_arg.get_or_init(|| self.keys[v as usize].1.is_call_arg())
                && self.same_call(v, t.var())
        };
        // Whether a forward step along a row to `t` is a global step: a `Global` edge, between
        // a function's variable and a global, or a step off a variable of the global frame, an
        // edge of the frame, whose two ends are in the frame's block. It clears the origin, so
        // it is asked only of a node with one; it is no whole write.
        let global =
            |t: Target| t.edge() == FlowEdge::Global || self.keys[v as usize].0 == GLOBAL_FRAME;
        let mut push = |to: VarId, path: Path, level, scope, edge, across: bool| {
            let node = CompactNode::new(to, path, level, scope);
            let node = if across {
                node
            } else {
                node.with_origin_bits(origin)
            };
            debug_assert!(
                node.scope() != ObjectScope::Whole || node.origin().is_none(),
                "a whole write {node:?} has an origin"
            );
            out.push((node, edge));
        };

        // A value-derived fact at an endpoint: a source on `v.p` also taints `v.p.#value`, what
        // its value is computed into, and a sink on `v.p` also matches `v.p.#value`. The step
        // reaches the sink at the vertex its endpoint names, so a sink matched both ways is
        // still one finding. Same variable, same object: keep the scope.
        if let Some((t, vp)) = self.value_of_source.get(&(v, p)) {
            push(t.var(), *vp, level, scope, t.edge(), false);
        }
        if let Some((t, sp)) = self.sink_of_value.get(&(v, p)) {
            push(t.var(), *sp, level, scope, t.edge(), false);
        }

        // Direct assign flow with path substitution: taint on `src.p` with `p = sp·rest` flows to
        // `dst.(dp·rest)`, for materialized paths only. A summary step onto a value path of an
        // argument, not the return, is a call's write to its whole value, which the index
        // derives only for a `Shared` formal: `Whole`, whatever the row's own paths. Otherwise a
        // whole-variable copy carries the taint to the same object, so the destination's scope
        // is `Fixed`; any other step is a fresh derivation about whatever the destination holds,
        // so it starts `All`.
        for e in self.assign_by_src.of(v) {
            if let Some(p2) = p.substitute_prefix(&e.sp, &e.dp)
                && self.paths.contains(&p2)
                && !cut(e.dst.var(), &p2, false)
            {
                let value = is_value_path(&p2);
                let is_summary = (origin != 0 || value) && summary(e.dst);
                let across = is_summary || (origin != 0 && global(e.dst));
                let scope2 =
                    if is_summary && value && !is_call_return(&self.keys[e.dst.var() as usize].1) {
                        ObjectScope::Whole
                    } else if e.dp.is_empty() && e.sp.is_empty() {
                        ObjectScope::Fixed
                    } else {
                        ObjectScope::All
                    };
                push(e.dst.var(), p2, level, scope2, e.dst.edge(), across);
            }
        }

        // Address computation off the tainted value: the address `dst.dp` depends on the value
        // at `src.k`, so a taint on that value reaches it, where the direct assign step above
        // only carries taint that lies under the offset. A fresh derivation, so `All`.
        for e in self.addrs_by_src.of(v) {
            if e.key == p && self.paths.contains(&e.dp) && !cut(e.dst.var(), &e.dp, false) {
                push(
                    e.dst.var(),
                    e.dp,
                    level,
                    ObjectScope::All,
                    e.dst.edge(),
                    origin != 0 && (summary(e.dst) || global(e.dst)),
                );
            }
        }

        // Deep read `y.d <-* x.key`: a taint at `x.(key·rest)` reaches `y.d` when `rest` passes
        // the segment policy, `Path::under`. A summary step onto a value path of an argument is a
        // call's write to its whole value, as for an `assign` row; any other step is a fresh
        // derivation, `All`. The destination is `Plain`: carrying saturation across would let
        // the saturating rules below taint what lies under `y.d`, which the read gives nothing.
        for e in self.deep_by_src.of(v) {
            if let Some(rest) = p.strip_exact_prefix(&e.key)
                && rest.under()
                && self.paths.contains(&e.d)
                && !cut(e.dst.var(), &e.d, false)
            {
                let value = is_value_path(&e.d);
                let is_summary = (origin != 0 || value) && summary(e.dst);
                let across = is_summary || (origin != 0 && global(e.dst));
                let scope2 =
                    if is_summary && value && !is_call_return(&self.keys[e.dst.var() as usize].1) {
                        ObjectScope::Whole
                    } else {
                        ObjectScope::All
                    };
                push(
                    e.dst.var(),
                    e.d,
                    TaintLevel::Plain,
                    scope2,
                    e.dst.edge(),
                    across,
                );
            }
        }

        // Field-alias back-flow and object hop. Both carry a taint on `v` back to what `v` was
        // read from, so both move only a taint that may go back: `alias` is the successor's
        // scope, or `None` (see [`alias_scope`]).
        let alias = alias_scope(scope, &p);

        // Field-alias back-flow: a load `x = a.q` makes `x` an alias of `a.q`, so a taint on
        // `x.p` also lives at `a.(q·p)`, subject to the materialized-paths gate. A value taint
        // stays put, or a tainted call return would land on the fields its summary read
        // (tests/tnt/callsite_smear_field.tnt); a whole write goes back, the empty `p` included.
        // A field taint goes back as `All`, since `a` is read off whichever object it holds.
        if let Some(scope2) = alias {
            for e in self.loads_by_dst.of(v) {
                let qp = e.q.concat(&p);
                if self.paths.contains(&qp) {
                    push(e.other.var(), qp, level, scope2, e.other.edge(), false);
                }
            }
        }

        // Object hop: a taint on `v` that may go back is about whatever object `v` holds, so it
        // also holds at each copy source of `v`: `v = src` means `src` references that same
        // object. The alias is `All` or `Whole` again, so the hop chains up the copy graph and
        // the forward copy steps above fan it back out to every sibling copy.
        if let Some(scope2) = alias
            && (p.is_empty() || self.paths.contains(&p))
        {
            for t in self.copies_by_dst.of(v) {
                push(t.var(), p, level, scope2, t.edge(), false);
            }
        }

        // Saturating vertex-level read: a subfield/offset read off a saturating vertex within
        // `p`'s subtree (or of a pointer to it; see `saturating_read`) is tainted, whether or not
        // its path matches the tainted one, and without the materialized-paths gate. For every
        // load `x = v.q` off this vertex, taint `x` at the empty path and keep it `Saturating`, so saturation fills the whole path subtree. This
        // is what reconnects `@p1_0.[8].deref` to the saturating `@p1_0`. Plain nodes get no
        // such edges, so precise sources (e.g. `getenv`) keep their path-sensitive behavior.
        if level == TaintLevel::Saturating {
            for e in self.loads_by_src.of(v) {
                if saturating_read(&e.q, &p) && !cut(e.other.var(), &Path::empty(), false) {
                    push(
                        e.other.var(),
                        Path::empty(),
                        TaintLevel::Saturating,
                        ObjectScope::All,
                        e.other.edge(),
                        origin != 0 && (summary(e.other) || global(e.other)),
                    );
                }
            }
            // Saturating sink-side read: the sink reads a longer path `q` off this saturating
            // value (`system`'s `Argument(0).deref` reads `.deref` off the tainted pointer). That
            // read is external code, not a load edge, so step the same variable from `p` to `q`,
            // which matches the sink exactly. Same variable, same object: keep the scope.
            if let Some((t, qs)) = self.sink_ext_by_var.get(&v) {
                for q in qs {
                    if q.len() > p.len() && q.is_extension_of(&p) {
                        push(t.var(), *q, TaintLevel::Saturating, scope, t.edge(), false);
                    }
                }
            }
        }

        // Formal-to-actual (function exit): taint on an out-flowing formal continues at the call
        // vertex of every caller. The call-arg vertex holds the actual's object, and a write
        // through the formal is visible to every alias of that object in the caller, so the
        // taint re-enters at `All`. A `Shared` formal other than the return shares its root
        // with the caller too, so a taint at a value path of one is a write to the whole value
        // of the actual's object: `Whole`.
        let returns = self.returns.of(v);
        if !returns.is_empty()
            && let Some(fty) = self.formal_ty[v as usize]
            && let Some(formal) = self.keys[v as usize].1.as_formal()
            && isout(&formal, fty, &p)
        {
            let scope2 = if fty == FormalType::Shared
                && *formal != crate::codegen::RETURN_INDEX
                && is_value_path(&p)
            {
                ObjectScope::Whole
            } else {
                ObjectScope::All
            };
            for (site, to) in returns {
                if cut(*to, &p, true) {
                    continue;
                }
                push(*to, p, level, scope2, FlowEdge::Return(*site), true);
            }
        }

        // Actual-to-formal (call entry). A formal has no incoming copies the hop would follow, so
        // `All` is inert there and only keeps the node canonical.
        for (site, to) in self.calls.of(v) {
            push(*to, p, level, ObjectScope::All, FlowEdge::Call(*site), true);
        }
    }
}

impl LazySuccessors for CompactGraph {
    type Node = CompactNode;
    type Label = FlowEdge;

    fn labeled_successors(&self, node: &CompactNode) -> Vec<(CompactNode, FlowEdge)> {
        let mut out = Vec::new();
        CompactGraph::successors_into(self, node, &mut out);
        out
    }
}

impl BlockSuccessors for CompactGraph {
    fn num_blocks(&self) -> u32 {
        // The blocks are functions, and a `FunctionId` is a `u32`.
        CompactGraph::num_blocks(self) as u32
    }

    #[inline]
    fn block(&self, node: &CompactNode) -> u32 {
        self.block_of(node)
    }

    #[inline]
    fn successors_into(&self, node: &CompactNode, out: &mut Vec<(CompactNode, FlowEdge)>) {
        CompactGraph::successors_into(self, node, out);
    }
}

/// The visited key of a state annotated with a [`TaintState`]: its [`CompactState`].
#[inline]
pub(crate) fn taint_state_key(node: &CompactNode, state: &TaintState) -> CompactState {
    node.with_state(*state)
}

/// The call/return discipline of [`state_after`].
impl LazyAnnotation<CompactGraph> for TaintState {
    fn start() -> Self {
        TaintState::Free
    }

    #[inline]
    fn expand(
        &self,
        _graph: &CompactGraph,
        _from: &CompactNode,
        label: &FlowEdge,
        _to: &CompactNode,
    ) -> Option<Self> {
        state_after(*self, label)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{GlobalId, InsnId, RETURN_INDEX};
    use crate::query_engine::SanitizerSite;
    use crate::query_engine::search::tests::{
        call_arg, field_path, formal, sink, source, source_at,
    };

    /// Every id's block is its function's, functions ascend, the global frame is last, and a
    /// function's ids are contiguous.
    fn assert_layout(g: &CompactGraph) {
        assert_eq!(g.block_start.len(), g.num_blocks() + 1);
        assert_eq!(*g.block_start.last().unwrap() as usize, g.num_vars());
        for b in 0..g.num_blocks() as u32 {
            let f = g.block_function(b);
            if b > 0 {
                assert!(g.block_function(b - 1).id < f.id, "functions ascend");
            }
            if f == GLOBAL_FRAME {
                assert_eq!(b as usize, g.num_blocks() - 1, "the global frame is last");
            }
            let vars = g.block_vars(b);
            assert!(!vars.is_empty());
            for v in vars {
                assert_eq!(g.key_of(v).0, f);
                assert_eq!(g.block_of_var(v), b);
                let n = CompactNode::new(v, Path::empty(), TaintLevel::Plain, ObjectScope::All);
                assert_eq!(g.block_of(&n), b);
            }
        }
    }

    #[test]
    fn compact_layout_holds_on_flowy() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tnt");
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "tnt"))
            .collect();
        files.sort();
        let mut accepted = 0;
        for file in &files {
            let Ok(flowy) = crate::codegen::flowy::flowy_query_facts(
                file,
                crate::index_engine::IndexConfig::default(),
            ) else {
                continue;
            };
            accepted += 1;
            assert_layout(&CompactGraph::new(&flowy.facts));
        }
        assert!(
            accepted > files.len() / 2,
            "{accepted} of {} fixtures",
            files.len()
        );
    }

    #[test]
    fn a_state_key_round_trips() {
        let g = CompactGraph::new(&numbering_facts());
        let p = field_path("k");
        for origin in [None, Some(0), Some(ORIGINS - 1)] {
            for level in [
                TaintLevel::Bottom,
                TaintLevel::Saturating,
                TaintLevel::Plain,
            ] {
                for scope in [ObjectScope::All, ObjectScope::Fixed, ObjectScope::Whole] {
                    let bare = CompactNode::new(7, p, level, scope);
                    assert_eq!(bare.origin(), None);
                    let n = bare.with_origin(origin);
                    assert_eq!(
                        (n.var(), n.path(), n.level(), n.scope(), n.origin()),
                        (7, p, level, scope, origin)
                    );
                    assert_eq!(n.with_origin(None), bare);
                    for state in [TaintState::Free, TaintState::Restricted] {
                        let s = n.with_state(state);
                        assert_eq!((s.node(), s.state()), (n, state));
                        assert_eq!(s.node().origin(), origin);
                        if origin.is_some() {
                            assert_ne!(s, bare.with_state(state));
                        }
                    }
                    let on_graph = CompactNode::new(0, p, level, scope);
                    assert_eq!(
                        g.taint_node(&on_graph.with_origin(origin)),
                        g.taint_node(&on_graph)
                    );
                }
            }
        }
    }

    /// Facts that number keys by every route: `assign` rows, formals, endpoints and the return
    /// step of a call at instruction 10 of function 1 into function 3.
    fn numbering_facts() -> QueryFacts {
        let (caller, other, callee) = (FunctionId::new(1), FunctionId::new(2), FunctionId::new(3));
        let x = FlowVariable::local("x".into());
        let y = FlowVariable::local("y".into());
        let a = FlowVariable::local("a".into());
        let stored = FlowVariable::global(GlobalId::new("stored"));
        let loaded_into = FlowVariable::global(GlobalId::new("loaded_into"));
        let e = Path::empty();
        let k = field_path("k");
        let fld = field_path("fld");
        let fld_k = fld.concat(&k);
        let k_value = k.concat(&Path::from_accesses([ctadl_ir::cir::PathSegment::Value]));
        let site = PackedInsnSiteId::try_from_parts(caller, InsnId::new(10)).unwrap();
        let ret = call_arg(10, RETURN_INDEX);
        QueryFacts {
            assign: vec![
                // A global stored in one function and never loaded.
                (caller, stored, e, x, e),
                // A duplicate row is a duplicate edge.
                (caller, y, e, x, e),
                (caller, y, e, x, e),
                // A load into a global, in the function a source on that global names.
                (other, loaded_into, e, a, fld),
                // A flow from one global to another: an edge of the global frame.
                (GLOBAL_FRAME, stored, e, loaded_into, e),
                // Actuals of a call whose callee's formal 1 and 2 have no `assign` row.
                (caller, call_arg(10, 0), e, x, e),
                (caller, call_arg(10, 1), e, x, e),
                (caller, call_arg(10, 2), e, x, e),
                (callee, formal(RETURN_INDEX), e, formal(0), e),
            ],
            formal_param: vec![
                // The last row of a key wins: formal 1 is shared.
                (callee, formal(1), FormalType::Copied),
                (callee, formal(0), FormalType::Shared),
                (callee, formal(1), FormalType::Shared),
                (callee, formal(RETURN_INDEX), FormalType::Shared),
                (callee, formal(2), FormalType::Copied),
            ],
            call: vec![(site, callee)],
            paths: vec![(e,), (k,), (fld,), (fld_k,), (k_value,)],
            endpoints: vec![
                (source(caller.id, x, false),),
                (source_at(other.id, loaded_into, k),),
                (sink(caller.id, ret),),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn compact_numbers_every_key_a_search_reaches() {
        let (caller, other) = (FunctionId::new(1), FunctionId::new(2));
        let stored = FlowVariable::global(GlobalId::new("stored"));
        let loaded_into = FlowVariable::global(GlobalId::new("loaded_into"));
        let ret = call_arg(10, RETURN_INDEX);
        let facts = numbering_facts();
        let g = CompactGraph::new(&facts);
        assert_layout(&g);
        let numbered = |f: FunctionId, v: FlowVariable| {
            (0..g.num_vars() as VarId).any(|i| g.key_of(i) == (f, v))
        };
        // The return value's actual is numbered by the return step alone.
        assert!(numbered(caller, ret));
        // The source's own key, and the global frame's, which its `#value` step lands on.
        assert!(numbered(other, loaded_into));
        assert!(numbered(GLOBAL_FRAME, loaded_into));
        assert!(numbered(GLOBAL_FRAME, stored));
        assert!(!numbered(caller, stored));
        assert_eq!(g.block_function(g.num_blocks() as u32 - 1), GLOBAL_FRAME);
    }

    /// [`numbering_facts`] with a load `z = w.fld`, three summary rows of the call at 10 (one
    /// onto an argument's `#value`), a row between call-argument variables of two calls, a
    /// global passed as an argument of the call at 10, and a deep read `r <-* $stored`.
    fn summary_facts() -> QueryFacts {
        let caller = FunctionId::new(1);
        let (z, w) = (
            FlowVariable::local("z".into()),
            FlowVariable::local("w".into()),
        );
        let r = FlowVariable::local("r".into());
        let stored = FlowVariable::global(GlobalId::new("stored"));
        let e = Path::empty();
        let value = Path::from_accesses([ctadl_ir::cir::PathSegment::Value]);
        let fld = field_path("fld");
        let ret = call_arg(10, RETURN_INDEX);
        let mut facts = numbering_facts();
        facts.assign.extend([
            // A load `z = w.fld`, whose back-flow from `z.#value` lands on a materialized path.
            (caller, z, e, w, fld),
            // Three summary rows of the call at 10, one onto an argument's `#value`.
            (caller, ret, e, call_arg(10, 0), e),
            (caller, call_arg(10, 1), e, call_arg(10, 0), e),
            (caller, call_arg(10, 1), value, call_arg(10, 2), e),
            // A row between call-argument variables of two calls.
            (caller, call_arg(11, 0), e, call_arg(10, 0), e),
            // A global passed as an argument: a global step onto its value path.
            (caller, call_arg(10, 2), e, stored, e),
        ]);
        facts.deep_assign.push((caller, r, e, stored, e));
        facts.paths.extend([(value,), (fld.concat(&value),)]);
        facts
    }

    /// Every successor of every node of [`summary_facts`], checked against an oracle written
    /// apart from `successors_into`: its origin is cleared exactly across a call or by a global
    /// step, its scope is `Whole` exactly when it is a call's write to an argument's whole value
    /// or carries one on, and the back-flow along a load is taken exactly by a taint that may go
    /// back.
    #[test]
    fn a_step_keeps_the_origin_until_a_call_or_a_global_and_makes_a_whole_write() {
        let caller = FunctionId::new(1);
        let x = FlowVariable::local("x".into());
        let y = FlowVariable::local("y".into());
        let (z, w) = (
            FlowVariable::local("z".into()),
            FlowVariable::local("w".into()),
        );
        let stored = FlowVariable::global(GlobalId::new("stored"));
        let loaded_into = FlowVariable::global(GlobalId::new("loaded_into"));
        let value = Path::from_accesses([ctadl_ir::cir::PathSegment::Value]);
        let ret = call_arg(10, RETURN_INDEX);
        let facts = summary_facts();
        let g = CompactGraph::new(&facts);
        let insn = |v: FlowVariable| {
            v.as_call_arg()
                .map(|c| CallArgId::try_from(c).unwrap().insn_id)
        };
        // The `assign` and `deep_assign` rows, `(f, dst, dp, src, sp)` alike.
        let rows = || facts.assign.iter().chain(&facts.deep_assign);
        // Whether `from -> to` is a summary row taken forward.
        let summary_row = |from: VarId, to: VarId| {
            let ((f, src), (f2, dst)) = (g.key_of(from), g.key_of(to));
            f == f2
                && insn(src).is_some()
                && insn(src) == insn(dst)
                && rows().any(|(rf, rd, _, rs, _)| *rf == f && *rs == src && *rd == dst)
        };
        // Whether `from -> to` is a row with a global end taken forward: a function's read or
        // write of a global, or a flow between two globals, an edge of the global frame. A
        // global's key is the frame's, so an endpoint's own key on a global is no end of a row.
        let global_row = |from: VarId, to: VarId| {
            rows().any(|(rf, rd, _, rs, _)| {
                (rs.is_global() || rd.is_global())
                    && g.key_of(from) == (home(*rf, rs), *rs)
                    && g.key_of(to) == (home(*rf, rd), *rd)
            })
        };
        // Whether `from -> to` is the hop back along a copy `from = to`.
        let hop_row = |from: VarId, to: VarId| {
            let ((f, dst), (_, src)) = (g.key_of(from), g.key_of(to));
            facts.assign.iter().any(|(rf, rd, dp, rs, sp)| {
                *rf == f && *rd == dst && *rs == src && dp.is_empty() && sp.is_empty()
            })
        };
        let at_value = |p: Path| p.is_empty() || p == value;
        // Whether `id` is the key of `v` in `f`: its own, or, for a source, the global frame's
        // for a global. A row is listed under its destination's own key alone.
        let is_key = |id: VarId, f: FunctionId, v: FlowVariable, own: bool| {
            g.key_of(id) == (f, v) || (!own && g.key_of(id) == (home(f, &v), v))
        };
        // The loads `from = to.q` whose back-flow from `from.p` lands on a materialized path,
        // by the path it lands on.
        let loads_back = |from: VarId, to: VarId, p: Path| -> Vec<Path> {
            facts
                .assign
                .iter()
                .filter(|(rf, rd, dp, rs, sp)| {
                    dp.is_empty()
                        && !sp.is_empty()
                        && is_key(from, *rf, *rd, true)
                        && is_key(to, *rf, *rs, false)
                })
                .map(|(.., sp)| sp.concat(&p))
                .filter(|qp| facts.paths.iter().any(|(m,)| m == qp))
                .collect()
        };
        // Whether a taint of `scope` at `p` goes back along a load, and with what scope.
        let goes_back = |scope: ObjectScope, p: Path| match scope {
            ObjectScope::Fixed => None,
            ObjectScope::All if at_value(p) => None,
            ObjectScope::Whole if at_value(p) => Some(ObjectScope::Whole),
            ObjectScope::All | ObjectScope::Whole => Some(ObjectScope::All),
        };
        let mut load_steps = 0;

        // Each step taken from a node with an origin, by its two keys, its edge and whether it
        // kept the origin; and each step from a node without, by its two keys, the node's scope
        // and whether its successor is `Whole`.
        let mut steps: Vec<(Key, Key, FlowEdge, bool)> = Vec::new();
        let mut scopes: Vec<(Key, Key, ObjectScope, bool)> = Vec::new();
        let (mut bare_out, mut out) = (Vec::new(), Vec::new());
        for var in 0..g.num_vars() as VarId {
            for (p,) in &facts.paths {
                for level in [TaintLevel::Plain, TaintLevel::Saturating] {
                    for scope in [ObjectScope::All, ObjectScope::Fixed, ObjectScope::Whole] {
                        let bare = CompactNode::new(var, *p, level, scope);
                        bare_out.clear();
                        g.successors_into(&bare, &mut bare_out);
                        // The back-flow along each load into `var`: exactly by `goes_back`.
                        for to_var in 0..g.num_vars() as VarId {
                            let mut expected: Vec<(Path, ObjectScope)> = match goes_back(scope, *p)
                            {
                                Some(s) => loads_back(var, to_var, *p)
                                    .into_iter()
                                    .map(|qp| (qp, s))
                                    .collect(),
                                None => Vec::new(),
                            };
                            let mut taken: Vec<(Path, ObjectScope)> = bare_out
                                .iter()
                                .filter(|(to, _)| {
                                    to.var() == to_var
                                        && loads_back(var, to_var, *p).contains(&to.path())
                                })
                                .map(|(to, _)| (to.path(), to.scope()))
                                .collect();
                            taken.sort_by(|a, b| a.0.content_cmp(&b.0));
                            expected.sort_by(|a, b| a.0.content_cmp(&b.0));
                            assert_eq!(taken, expected, "{bare:?} back along a load to {to_var}");
                            load_steps += taken.len();
                        }
                        for &(to, edge) in &bare_out {
                            assert_eq!(to.origin(), None);
                            let (_, from_var) = g.key_of(var);
                            let (_, to_var) = g.key_of(to.var());
                            let makes = match edge {
                                FlowEdge::Return(_) => {
                                    g.formal_ty[var as usize] == Some(FormalType::Shared)
                                        && from_var.as_formal()
                                            != Some(FormalIndex::new(RETURN_INDEX))
                                }
                                FlowEdge::Call(_) => false,
                                _ => summary_row(var, to.var()),
                            };
                            let whole = (makes && at_value(to.path()) && !is_call_return(&to_var))
                                || (scope == ObjectScope::Whole
                                    && at_value(*p)
                                    && to.path() == *p
                                    && hop_row(var, to.var()))
                                || (scope == ObjectScope::Whole
                                    && at_value(*p)
                                    && loads_back(var, to.var(), *p).contains(&to.path()))
                                || (scope == ObjectScope::Whole
                                    && from_var == to_var
                                    && !matches!(edge, FlowEdge::Call(_) | FlowEdge::Return(_)));
                            assert_eq!(
                                to.scope() == ObjectScope::Whole,
                                whole,
                                "{bare:?} -> {to:?} by {edge:?}"
                            );
                            scopes.push((g.key_of(var), g.key_of(to.var()), scope, whole));
                        }
                        // No search gives a `Whole` node an origin.
                        let origins: &[Option<u32>] = if scope == ObjectScope::Whole {
                            &[]
                        } else {
                            &[Some(0), Some(ORIGINS - 1)]
                        };
                        for &origin in origins {
                            out.clear();
                            g.successors_into(&bare.with_origin(origin), &mut out);
                            assert_eq!(out.len(), bare_out.len());
                            for (&(to, edge), &(bare_to, bare_edge)) in out.iter().zip(&bare_out) {
                                assert_eq!((to.with_origin(None), edge), (bare_to, bare_edge));
                                let across =
                                    matches!(edge, FlowEdge::Call(_) | FlowEdge::Return(_))
                                        || summary_row(var, to.var())
                                        || global_row(var, to.var());
                                let expected = if across { None } else { origin };
                                assert_eq!(to.origin(), expected, "{bare:?} -> {to:?} by {edge:?}");
                                steps.push((g.key_of(var), g.key_of(to.var()), edge, !across));
                            }
                        }
                    }
                }
            }
        }

        let kept = |from: Key, to: Key| {
            let taken: Vec<bool> = steps
                .iter()
                .filter(|(a, b, ..)| (*a, *b) == (from, to))
                .map(|s| s.3)
                .collect();
            assert!(!taken.is_empty(), "no step {from:?} -> {to:?}");
            assert!(taken.iter().all(|k| *k == taken[0]));
            taken[0]
        };
        // Whether some step `from -> to` from a node of scope `scope` is `Whole`.
        let whole = |from: Key, to: Key, scope: ObjectScope| {
            let taken: Vec<bool> = scopes
                .iter()
                .filter(|(a, b, s, _)| (*a, *b, *s) == (from, to, scope))
                .map(|s| s.3)
                .collect();
            assert!(
                !taken.is_empty(),
                "no step {from:?} -> {to:?} from {scope:?}"
            );
            taken.contains(&true)
        };
        let at = |v| (caller, v);
        // Across a call: a call, a return, and the summary rows taken forward.
        assert!(
            steps
                .iter()
                .any(|s| matches!(s.2, FlowEdge::Call(_)) && !s.3)
        );
        assert!(
            steps
                .iter()
                .any(|s| matches!(s.2, FlowEdge::Return(_)) && !s.3)
        );
        assert!(!kept(at(call_arg(10, 0)), at(ret)));
        assert!(!kept(at(call_arg(10, 0)), at(call_arg(10, 1))));
        assert!(!kept(at(call_arg(10, 2)), at(call_arg(10, 1))));
        // Global steps: a store into a global, a flow between two globals, a global passed as
        // an argument, and a deep read off a global.
        let frame = |v| (GLOBAL_FRAME, v);
        let r = FlowVariable::local("r".into());
        assert!(!kept(at(x), frame(stored)));
        assert!(!kept(frame(loaded_into), frame(stored)));
        assert!(!kept(frame(stored), at(call_arg(10, 2))));
        assert!(!kept(frame(stored), at(r)));
        // Not across a call: the object hop back along a summary row, a copy, the wiring of an
        // actual, a row between two calls, and the `#value` step.
        assert!(kept(at(call_arg(10, 1)), at(call_arg(10, 0))));
        assert!(kept(at(x), at(y)));
        assert!(kept(at(y), at(x)));
        assert!(kept(at(x), at(call_arg(10, 0))));
        assert!(kept(at(call_arg(10, 0)), at(call_arg(11, 0))));
        let other = FunctionId::new(2);
        assert!(kept((other, loaded_into), frame(loaded_into)));
        // Nor back along a row with a global end: the object hop to a global, along a frame
        // row, and the back-flow from an endpoint's own key on a global along its load.
        assert!(kept(at(call_arg(10, 2)), frame(stored)));
        assert!(kept(frame(stored), frame(loaded_into)));
        assert!(kept(
            (other, loaded_into),
            (other, FlowVariable::local("a".into()))
        ));
        // A whole write: the summary rows onto an argument, and the return from a shared formal
        // into the argument. Not one: the summary row into the call's return, the return into
        // it, and a row between two calls.
        let (all, whole_scope) = (ObjectScope::All, ObjectScope::Whole);
        let callee = FunctionId::new(3);
        assert!(whole(at(call_arg(10, 0)), at(call_arg(10, 1)), all));
        assert!(whole(at(call_arg(10, 2)), at(call_arg(10, 1)), all));
        assert!(whole((callee, formal(0)), at(call_arg(10, 0)), all));
        assert!(!whole(at(call_arg(10, 0)), at(ret), all));
        assert!(!whole((callee, formal(RETURN_INDEX)), at(ret), all));
        assert!(!whole(at(call_arg(10, 0)), at(call_arg(11, 0)), all));
        // Nor is a global step onto an argument's value path, though it clears the origin.
        assert!(!whole(frame(stored), at(call_arg(10, 2)), all));
        // A whole write hops back along the wiring of the actual and up the copy `y = x`; a
        // field taint on it hops as an `All` one.
        assert!(whole(at(call_arg(10, 0)), at(x), whole_scope));
        assert!(whole(at(y), at(x), whole_scope));
        assert!(!whole(at(x), at(y), whole_scope));
        // A whole write goes back along the load `z = w.fld` as one; a field taint goes back as
        // an `All` one, and a value taint not at all.
        assert!(load_steps > 0);
        assert!(whole(at(z), at(w), whole_scope));
        assert!(!whole(at(z), at(w), all));
    }

    /// Every successor of every node of [`summary_facts`], with a row from a global into
    /// argument 1 of the call at 10, in a graph with one barrier on that argument: the
    /// successors without the barrier, in the same order, less exactly the crossings onto it at
    /// or below the barrier's access path. A crossing is a `Return` into it, or a step along an
    /// `assign` row onto it from another call-argument variable of the call or from a global
    /// other than the barrier's wired actual. The wiring `call_arg(10, 1) = x` is kept.
    #[test]
    fn a_barrier_removes_only_the_crossings() {
        let caller = FunctionId::new(1);
        let x = FlowVariable::local("x".into());
        let stored = FlowVariable::global(GlobalId::new("stored"));
        let e = Path::empty();
        let value = Path::from_accesses([ctadl_ir::cir::PathSegment::Value]);
        let port = call_arg(10, 1);
        let mut facts = summary_facts();
        facts.assign.push((caller, port, e, stored, e));
        let plain = CompactGraph::new(&facts);
        let insn = |v: FlowVariable| {
            v.as_call_arg()
                .map(|c| CallArgId::try_from(c).unwrap().insn_id)
        };
        // Whether an `assign` row is taken forward from `from` onto `to`.
        let forward_row = |from: VarId, to: VarId| {
            let (from, to) = (plain.key_of(from), plain.key_of(to));
            facts.assign.iter().any(|(rf, rd, _, rs, _)| {
                to == (home(*rf, rd), *rd) && from == (home(*rf, rs), *rs)
            })
        };
        let site = PackedInsnSiteId::try_from_parts(caller, InsnId::new(10)).unwrap();

        // At the empty access path, the summary rows and the global are cut; at `#value`, only
        // the landings at `#value`; with the global as the wired actual, the global is kept.
        for (path, actual) in [(e, x), (value, x), (e, stored)] {
            let crossing = |from: VarId, to: VarId, edge: FlowEdge| match edge {
                FlowEdge::Return(_) => true,
                FlowEdge::Call(_) => false,
                _ => {
                    let ((f, src), (f2, dst)) = (plain.key_of(from), plain.key_of(to));
                    forward_row(from, to)
                        && ((f == f2 && insn(src).is_some() && insn(src) == insn(dst))
                            || (src.is_global() && src != actual))
                }
            };
            let cut = |from: VarId, to: &CompactNode, edge: FlowEdge| {
                plain.key_of(to.var()) == (caller, port)
                    && to.path().is_extension_of(&path)
                    && crossing(from, to.var(), edge)
            };
            let mut barred = facts.clone();
            barred.sanitizers = vec![SanitizerSite {
                caller,
                site,
                formal: FormalIndex::new(1),
                path,
                actual: Some(actual),
            }];
            let g = CompactGraph::new(&barred);
            assert_eq!(g.num_vars(), plain.num_vars());
            for var in 0..g.num_vars() as VarId {
                assert_eq!(g.key_of(var), plain.key_of(var));
            }

            let (mut removed, mut from_global, mut kept_onto) = (0, 0, 0);
            let (mut out, mut expected) = (Vec::new(), Vec::new());
            for var in 0..g.num_vars() as VarId {
                for (p,) in &facts.paths {
                    for level in [TaintLevel::Plain, TaintLevel::Saturating] {
                        for scope in [ObjectScope::All, ObjectScope::Fixed, ObjectScope::Whole] {
                            let bare = CompactNode::new(var, *p, level, scope);
                            let origins: &[Option<u32>] = if scope == ObjectScope::Whole {
                                &[None]
                            } else {
                                &[None, Some(0)]
                            };
                            for &origin in origins {
                                let node = bare.with_origin(origin);
                                expected.clear();
                                plain.successors_into(&node, &mut expected);
                                let before = expected.len();
                                expected.retain(|(to, edge)| !cut(var, to, *edge));
                                removed += before - expected.len();
                                if before > expected.len() && plain.key_of(var).1.is_global() {
                                    from_global += 1;
                                }
                                kept_onto += expected
                                    .iter()
                                    .filter(|(to, _)| plain.key_of(to.var()) == (caller, port))
                                    .count();
                                out.clear();
                                g.successors_into(&node, &mut out);
                                assert_eq!(out, expected, "{node:?} under a barrier at {path:?}");
                            }
                        }
                    }
                }
            }
            assert!(removed > 0, "{path:?}: nothing to cut");
            assert!(kept_onto > 0, "{path:?}: nothing kept onto the port");
            assert_eq!(from_global > 0, actual == x, "{path:?}, wired {actual:?}");
        }
    }

    #[test]
    fn shared_vertices_number_the_vertices_on_both_sides() {
        let (e, k) = (Path::empty(), field_path("k"));
        let node = |var, path, level, scope| CompactNode::new(var, path, level, scope);
        let plain = node(3, e, TaintLevel::Plain, ObjectScope::All);
        let saturating = node(3, e, TaintLevel::Saturating, ObjectScope::All);
        let off_targets = node(4, e, TaintLevel::Plain, ObjectScope::All);
        let other = node(5, k, TaintLevel::Plain, ObjectScope::Fixed);
        let targets: HashSet<(VarId, Path)> = HashSet::from_iter([(3, e), (5, k), (6, e)]);
        let shared = SharedVertices::new(&[off_targets, plain, saturating, other], |v| {
            targets.contains(v)
        });
        assert_eq!(shared.len(), 2);

        let (plain, saturating) = (shared.start(plain), shared.start(saturating));
        assert!(plain.origin().is_some());
        assert_eq!(plain.origin(), saturating.origin());
        assert_eq!(shared.start(off_targets), off_targets);
        let other = shared.start(other);
        assert!(other.origin().is_some());
        assert_ne!(other.origin(), plain.origin());

        for level in [TaintLevel::Saturating, TaintLevel::Plain] {
            for scope in [ObjectScope::All, ObjectScope::Fixed] {
                let at_3 = node(3, e, level, scope);
                assert!(shared.is_home(&at_3.with_origin(plain.origin())));
                assert!(!shared.is_home(&at_3.with_origin(other.origin())));
                assert!(!shared.is_home(&at_3));
                assert!(!shared.is_home(&node(3, k, level, scope).with_origin(plain.origin())));
                assert!(shared.is_home(&node(5, k, level, scope).with_origin(other.origin())));
            }
        }

        let none = SharedVertices::new(&[off_targets], |v| targets.contains(v));
        assert_eq!(none.len(), 0);
        assert_eq!(none.start(off_targets), off_targets);

        // By variable, for an absorbing query: starts at two access paths of one absorbing
        // variable share one number, and a node is home on any vertex of that variable.
        let value = Path::from_accesses([ctadl_ir::cir::PathSegment::Value]);
        let whole = node(3, e, TaintLevel::Plain, ObjectScope::All);
        let field = node(3, k, TaintLevel::Saturating, ObjectScope::Fixed);
        let other = node(5, k, TaintLevel::Plain, ObjectScope::All);
        let absorbing: HashSet<VarId> = HashSet::from_iter([3, 5, 6]);
        let shared = SharedVertices::by_variable(&[off_targets, whole, field, other], |v| {
            absorbing.contains(&v)
        });
        assert_eq!(shared.len(), 2);

        let (whole, field) = (shared.start(whole), shared.start(field));
        assert!(whole.origin().is_some());
        assert_eq!(whole.origin(), field.origin());
        assert_eq!(shared.start(off_targets), off_targets);
        let other = shared.start(other);
        assert!(other.origin().is_some());
        assert_ne!(other.origin(), whole.origin());

        for level in [TaintLevel::Saturating, TaintLevel::Plain] {
            for scope in [ObjectScope::All, ObjectScope::Fixed] {
                for path in [e, k, value] {
                    let at_3 = node(3, path, level, scope);
                    assert!(shared.is_home(&at_3.with_origin(whole.origin())));
                    assert!(!shared.is_home(&at_3.with_origin(other.origin())));
                    assert!(!shared.is_home(&at_3));
                    assert!(
                        shared.is_home(&node(5, path, level, scope).with_origin(other.origin()))
                    );
                    assert!(
                        !shared.is_home(&node(5, path, level, scope).with_origin(whole.origin()))
                    );
                }
            }
        }

        let none = SharedVertices::by_variable(&[off_targets], |v| absorbing.contains(&v));
        assert_eq!(none.len(), 0);
        assert_eq!(none.start(off_targets), off_targets);
    }
}
