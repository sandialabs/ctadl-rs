/*! The taint graph with dense variable ids and array adjacency.

[`CompactGraph`] has the edges of [`TaintSearchGraph`](super::search::TaintSearchGraph), in the
same order, but a node names its variable by a dense [`VarId`] instead of a
`(FunctionId, FlowVariable)` key, and the successor function finds a variable's edges by
indexing arrays with that id: no hash lookup keyed by function or variable.

# Variable ids

Every variable key a search can reach is numbered when the graph is built:

- both ends of every `assign` row, each under [`home`]: a global is the global frame's;
- every `formal_param` key;
- for every call and every formal of its callee that can flow out, the caller's call-argument
  variable the return step lands on;
- every endpoint's own key, which is not homed, and its homed key, where the steps an endpoint
  adds (a source's or sink's `#value`, a saturating sink's longer path) land.

The ids of one function are contiguous, and functions are in ascending [`FunctionId`] order, so
the global frame, whose id is the largest, comes last. A function with ids is a *block*, and
blocks are numbered densely in that same order. Within a function, ids are in first-appearance
order; nothing may depend on it.

# Edges

One array of edges per kind, and per kind one offset per variable: a variable's list ends where
the next one's starts. Each list holds what [`TaintSearchGraph`](super::search::TaintSearchGraph)
holds under the same key, sorted the same way, with destinations as ids. Whether an `Intra` step
is a `Global` one is decided when the graph is built: it is when its two ends are in different
blocks.
*/

use std::cmp::Ordering;
use std::mem::size_of;

use crate::facts::{
    FlowEdge, FlowVariable, FormalIndex, FormalType, FunctionId, GLOBAL_FRAME, InsnSiteId,
    PackedInsnSiteId, Path, TaintDirection, TaintLevel, TaintState, isout,
};

use ctadl_ir::graph::sweep::{
    BlockSuccessors, SweepScratch, SweepSearch, sweep_annotated_paths_from_set,
};
use ctadl_ir::graph::{LazyAnnotation, LazySuccessors, Visit};

use super::QueryFacts;
use super::search::{
    HashMap, HashSet, ObjectScope, TaintNode, TaintVertex, home, is_call_return, saturating_read,
    state_after, value_path,
};

/// The dense number of a variable key `(function, variable)`.
pub(crate) type VarId = u32;

type Key = (FunctionId, FlowVariable);

const LEVEL_MASK: u8 = 0b11;
const FIXED_BIT: u8 = 0b100;
const RESTRICTED_BIT: u8 = 0b1000;

fn level_bits(level: TaintLevel) -> u8 {
    match level {
        TaintLevel::Bottom => 0,
        TaintLevel::Saturating => 1,
        TaintLevel::Plain => 2,
    }
}

/// A node of the compact graph: a variable, a path, a [`TaintLevel`] and an [`ObjectScope`],
/// the last two in one byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CompactNode {
    var: VarId,
    path: Path,
    bits: u8,
}

/// A [`CompactNode`] with the [`TaintState`] it is reached in, in the node's byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CompactState {
    var: VarId,
    path: Path,
    bits: u8,
}

const _: () = assert!(size_of::<CompactNode>() <= 12);
const _: () = assert!(size_of::<CompactState>() <= 12);

impl CompactNode {
    pub(crate) fn new(var: VarId, path: Path, level: TaintLevel, scope: ObjectScope) -> Self {
        let scope = match scope {
            ObjectScope::All => 0,
            ObjectScope::Fixed => FIXED_BIT,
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
        if self.bits & FIXED_BIT == 0 {
            ObjectScope::All
        } else {
            ObjectScope::Fixed
        }
    }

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

    assign_by_src: Adjacency<AssignEdge>,
    addrs_by_src: Adjacency<AddrEdge>,
    loads_by_dst: Adjacency<LoadEdge>,
    loads_by_src: Adjacency<LoadEdge>,
    copies_by_dst: Adjacency<Target>,
    /// The `formal_param` type of each id; the last row of a key wins.
    formal_ty: Vec<Option<FormalType>>,
    /// Per formal that can flow out, a return step to each caller's call-argument variable, in
    /// call-site order.
    returns: Adjacency<CallEdge>,
    /// Per call-argument variable, a call step to the formal of each callee that has one, in
    /// callee order.
    calls: Adjacency<CallEdge>,

    paths: HashSet<Path>,
    sink_ext_by_var: HashMap<VarId, (Target, Vec<Path>)>,
    value_of_source: HashMap<(VarId, Path), (Target, Path)>,
    sink_of_value: HashMap<(VarId, Path), (Target, Path)>,
}

/// The sorted `(key, value)` rows whose key is `k`.
fn rows_of<K: Ord + Copy, V>(rows: &[(K, V)], k: K) -> &[(K, V)] {
    let lo = rows.partition_point(|(r, _)| *r < k);
    let hi = lo + rows[lo..].partition_point(|(r, _)| *r <= k);
    &rows[lo..hi]
}

impl CompactGraph {
    pub(crate) fn new(facts: &QueryFacts) -> Self {
        // Number the keys, recording each `assign` row's two ends.
        // Half the `assign` rows: below the number of keys on large programs, so the table
        // skips its early rehashes, and not so far above it on small ones that it wastes memory.
        let mut num = Numbering {
            ids: HashMap::with_capacity_and_hasher(facts.assign.len() / 2, Default::default()),
            keys: Vec::with_capacity(facts.assign.len() / 2),
        };
        let mut src_id: Vec<u32> = Vec::with_capacity(facts.assign.len());
        let mut dst_id: Vec<u32> = Vec::with_capacity(facts.assign.len());
        // The index hands rows over grouped by function and source, so a row's source is most
        // often the previous row's.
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

        // Give the final ids, function by function.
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
        for i in src_id.iter_mut().chain(dst_id.iter_mut()) {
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

        // The edge kinds, one at a time, each list in the order the reference sorts it in.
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

        // A formal's return steps in call-site order; a call-argument variable's call steps in
        // callee order.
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
        drop(num);

        let graph = CompactGraph {
            keys,
            block_of,
            block_start,
            block_function,
            endpoint_ids,
            assign_by_src,
            addrs_by_src,
            loads_by_dst,
            loads_by_src,
            copies_by_dst,
            formal_ty,
            returns,
            calls,
            paths,
            sink_ext_by_var,
            value_of_source,
            sink_of_value,
        };
        graph.log_sizes(facts.call.len());
        graph
    }

    fn log_sizes(&self, call_edges: usize) {
        if !log::log_enabled!(log::Level::Debug) {
            return;
        }
        fn table<K, V>(m: &HashMap<K, V>) -> usize {
            m.capacity() * (size_of::<(K, V)>() + 1)
        }
        let sink_ext_paths: usize = self
            .sink_ext_by_var
            .values()
            .map(|(_, ps)| ps.capacity() * size_of::<Path>())
            .sum();
        log::debug!(
            "COMPACT_GRAPH vars={} blocks={} return_steps={} call_steps={} call_edges={} \
             bytes: keys={} block_of={} blocks={} endpoint_ids={} assign_by_src={} \
             addrs_by_src={} loads_by_dst={} loads_by_src={} copies_by_dst={} formal_ty={} \
             returns={} calls={} paths={} sink_ext_by_var={} value_of_source={} sink_of_value={}",
            self.keys.len(),
            self.num_blocks(),
            self.returns.edges.len(),
            self.calls.edges.len(),
            call_edges,
            self.keys.capacity() * size_of::<Key>(),
            self.block_of.capacity() * size_of::<u32>(),
            self.block_start.capacity() * size_of::<VarId>()
                + self.block_function.capacity() * size_of::<FunctionId>(),
            table(&self.endpoint_ids),
            self.assign_by_src.bytes(),
            self.addrs_by_src.bytes(),
            self.loads_by_dst.bytes(),
            self.loads_by_src.bytes(),
            self.copies_by_dst.bytes(),
            self.formal_ty.capacity() * size_of::<Option<FormalType>>(),
            self.returns.bytes(),
            self.calls.bytes(),
            self.paths.capacity() * (size_of::<Path>() + 1),
            table(&self.sink_ext_by_var) + sink_ext_paths,
            table(&self.value_of_source),
            table(&self.sink_of_value),
        );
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
    /// [`sweep_annotated_paths_from_set`]). A state's visited key is its [`CompactState`].
    pub(crate) fn sweep(
        &self,
        scratch: &mut SweepScratch,
        starts: impl IntoIterator<Item = CompactNode>,
        visit: impl FnMut(&CompactNode, &TaintState) -> Visit,
    ) -> SweepSearch<CompactNode, FlowEdge, TaintState> {
        sweep_annotated_paths_from_set(
            self,
            scratch,
            starts,
            |n: &CompactNode, s: &TaintState| n.with_state(*s),
            visit,
        )
    }

    /// The [`TaintNode`] of `node`.
    pub(crate) fn taint_node(&self, node: &CompactNode) -> TaintNode {
        let (f, v) = self.key_of(node.var);
        (f, v, node.path, node.level(), node.scope())
    }

    /// The number of return steps and of call steps listed, one per `(call, callee formal)`
    /// pair that has one.
    #[cfg(test)]
    pub(crate) fn call_step_counts(&self) -> (usize, usize) {
        (self.returns.edges.len(), self.calls.edges.len())
    }

    /// Appends the successors of `node` to `out`, with their edge labels: those of the
    /// reference's `labeled_successors` on the same node, in the same order.
    pub(crate) fn successors_into(
        &self,
        node: &CompactNode,
        out: &mut Vec<(CompactNode, FlowEdge)>,
    ) {
        let (v, p, level, scope) = (node.var, node.path, node.level(), node.scope());
        let mut push = |to: VarId, path: Path, level, scope, edge| {
            out.push((CompactNode::new(to, path, level, scope), edge));
        };

        if let Some((t, vp)) = self.value_of_source.get(&(v, p)) {
            push(t.var(), *vp, level, scope, t.edge());
        }
        if let Some((t, sp)) = self.sink_of_value.get(&(v, p)) {
            push(t.var(), *sp, level, scope, t.edge());
        }

        for e in self.assign_by_src.of(v) {
            if let Some(p2) = p.substitute_prefix(&e.sp, &e.dp)
                && self.paths.contains(&p2)
            {
                let scope2 = if e.dp.is_empty() && e.sp.is_empty() {
                    ObjectScope::Fixed
                } else {
                    ObjectScope::All
                };
                push(e.dst.var(), p2, level, scope2, e.dst.edge());
            }
        }

        for e in self.addrs_by_src.of(v) {
            if e.key == p && self.paths.contains(&e.dp) {
                push(e.dst.var(), e.dp, level, ObjectScope::All, e.dst.edge());
            }
        }

        if !p.is_empty() {
            for e in self.loads_by_dst.of(v) {
                let qp = e.q.concat(&p);
                if self.paths.contains(&qp) {
                    push(e.other.var(), qp, level, ObjectScope::All, e.other.edge());
                }
            }
        }

        if scope == ObjectScope::All && (p.is_empty() || self.paths.contains(&p)) {
            for t in self.copies_by_dst.of(v) {
                push(t.var(), p, level, ObjectScope::All, t.edge());
            }
        }

        if level == TaintLevel::Saturating {
            for e in self.loads_by_src.of(v) {
                if saturating_read(&e.q, &p) {
                    push(
                        e.other.var(),
                        Path::empty(),
                        TaintLevel::Saturating,
                        ObjectScope::All,
                        e.other.edge(),
                    );
                }
            }
            if let Some((t, qs)) = self.sink_ext_by_var.get(&v) {
                for q in qs {
                    if q.len() > p.len() && q.is_extension_of(&p) {
                        push(t.var(), *q, TaintLevel::Saturating, scope, t.edge());
                    }
                }
            }
        }

        let returns = self.returns.of(v);
        if !returns.is_empty()
            && let Some(fty) = self.formal_ty[v as usize]
            && let Some(formal) = self.keys[v as usize].1.as_formal()
            && isout(&formal, fty, &p)
        {
            for (site, to) in returns {
                push(*to, p, level, ObjectScope::All, FlowEdge::Return(*site));
            }
        }

        for (site, to) in self.calls.of(v) {
            push(*to, p, level, ObjectScope::All, FlowEdge::Call(*site));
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

/// The call/return discipline: an `Intra` step keeps the state, a `Call` step enters
/// `Restricted`, a `Return` step is taken only while `Free`, and a `Global` step resets it to
/// `Free`.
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
    use crate::facts::{FlowVertex, GlobalId, InsnId, PackedCallArg, RETURN_INDEX};
    use crate::query_engine::QueryEndpoint;
    use crate::query_engine::search::TaintSearchGraph;
    use crate::query_engine::search::tests::{field_path, sink, source};
    use ctadl_ir::graph::{LazySuccessors, Visit, find_annotated_paths_from_set};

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

    /// Searches the reference from every source start node, at both levels, to its end, and
    /// checks the compact successors of every node reached against the reference's. Returns the
    /// number of nodes checked.
    fn assert_same_successors(facts: &QueryFacts) -> usize {
        let reference = TaintSearchGraph::new(facts);
        let g = CompactGraph::new(facts);
        assert_layout(&g);
        let ids: HashMap<Key, VarId> = (0..g.num_vars() as VarId)
            .map(|v| (g.key_of(v), v))
            .collect();
        assert_eq!(ids.len(), g.num_vars(), "a key has one id");
        let compact = |n: &TaintNode| {
            let var = *ids
                .get(&(n.0, n.1))
                .unwrap_or_else(|| panic!("no id for the key of {n:?}"));
            CompactNode::new(var, n.2, n.3, n.4)
        };
        let starts: Vec<TaintNode> = facts
            .endpoints
            .iter()
            .filter(|(ep,)| ep.direction == TaintDirection::Forward)
            .flat_map(|(ep,)| {
                [TaintLevel::Plain, TaintLevel::Saturating]
                    .map(|level| (ep.infunc, ep.vertex.0, ep.vertex.1, level, ObjectScope::All))
            })
            .collect();
        let compact_starts: Vec<CompactNode> = starts
            .iter()
            .map(|start| {
                let c = g.endpoint_node(start).expect("a start node translates");
                assert_eq!(g.taint_node(&c), *start);
                assert_eq!(g.endpoint_start(start), c);
                c
            })
            .collect();
        let search = find_annotated_paths_from_set(&reference, starts, |_, _: &TaintState| {
            Visit::target_if(false)
        });

        // The sweep search over the compact graph, run to its end, reaches the states the
        // breadth-first search over the reference reaches.
        let swept = g.sweep(&mut g.scratch(), compact_starts, |_, _| {
            Visit::target_if(false)
        });
        let swept_states: HashSet<(TaintNode, TaintState)> = swept
            .search
            .states
            .iter()
            .map(|st| (g.taint_node(&st.node), st.annot))
            .collect();
        assert_eq!(
            swept_states.len(),
            swept.search.states.len(),
            "one state each"
        );
        let reached: HashSet<(TaintNode, TaintState)> =
            search.states.iter().map(|st| (st.node, st.annot)).collect();
        assert_eq!(
            swept_states, reached,
            "the sweep reaches what breadth-first reaches"
        );
        let mut seen: HashSet<TaintNode> = HashSet::default();
        let mut buf = Vec::new();
        for st in &search.states {
            if !seen.insert(st.node) {
                continue;
            }
            let c = compact(&st.node);
            assert_eq!(g.taint_node(&c), st.node);
            buf.clear();
            g.successors_into(&c, &mut buf);
            let got: Vec<(TaintNode, FlowEdge)> =
                buf.iter().map(|(n, e)| (g.taint_node(n), *e)).collect();
            assert_eq!(
                got,
                reference.labeled_successors(&st.node),
                "successors of {:?}",
                st.node
            );
        }
        seen.len()
    }

    #[test]
    fn compact_successors_match_the_reference_on_flowy() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tnt");
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "tnt"))
            .collect();
        files.sort();
        let (mut accepted, mut nodes) = (0, 0);
        for file in &files {
            let Ok(flowy) = crate::codegen::flowy::flowy_query_facts(
                file,
                crate::index_engine::IndexConfig::default(),
            ) else {
                continue;
            };
            accepted += 1;
            nodes += assert_same_successors(&flowy.facts);
        }
        assert!(
            accepted > files.len() / 2,
            "{accepted} of {} fixtures",
            files.len()
        );
        println!(
            "{accepted} of {} fixtures, {nodes} nodes checked",
            files.len()
        );
        assert!(nodes > 0);
    }

    #[test]
    fn a_state_key_round_trips() {
        let p = field_path("k");
        for level in [
            TaintLevel::Bottom,
            TaintLevel::Saturating,
            TaintLevel::Plain,
        ] {
            for scope in [ObjectScope::All, ObjectScope::Fixed] {
                for state in [TaintState::Free, TaintState::Restricted] {
                    let n = CompactNode::new(7, p, level, scope);
                    assert_eq!(
                        (n.var(), n.path(), n.level(), n.scope()),
                        (7, p, level, scope)
                    );
                    let s = n.with_state(state);
                    assert_eq!((s.node(), s.state()), (n, state));
                }
            }
        }
    }

    fn call_arg(insn: u64, formal: i16) -> FlowVariable {
        FlowVariable::call_arg_packed(
            PackedCallArg::try_from_parts(InsnId::new(insn), FormalIndex::new(formal)).unwrap(),
        )
    }

    fn formal(i: i16) -> FlowVariable {
        FlowVariable::formal_index(FormalIndex::new(i))
    }

    /// A source on `var.path` in `func`.
    fn source_at(func: u32, var: FlowVariable, path: Path) -> QueryEndpoint {
        let mut ep = source(func, var, false);
        ep.vertex = FlowVertex::new(var, path);
        ep
    }

    #[test]
    fn compact_numbers_every_key_a_search_reaches() {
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
        let facts = QueryFacts {
            assign: vec![
                // A global stored in one function and never loaded.
                (caller, stored, e, x, e),
                // A duplicate row is a duplicate edge.
                (caller, y, e, x, e),
                (caller, y, e, x, e),
                // A load into a global, in the function a source on that global names.
                (other, loaded_into, e, a, fld),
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
        };
        let nodes = assert_same_successors(&facts);
        assert!(nodes >= 10, "{nodes} nodes reached");

        let g = CompactGraph::new(&facts);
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

    /// The figures of the commit that added the graph, on a saved index: build both graphs and
    /// report each one's build time, drop time and footprint. Run with
    /// `CTADL_COMPACT_STORE=<store> CTADL_COMPACT_PROJECT=<project> CTADL_COMPACT_MODELS=<file>`
    /// and `--ignored --nocapture`; `CTADL_COMPACT_ORDER=compact` builds the compact graph first.
    #[test]
    #[ignore]
    fn compact_graph_cost_on_a_saved_index() {
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
        let facts = load_query_facts(
            &var("CTADL_COMPACT_STORE"),
            &var("CTADL_COMPACT_PROJECT"),
            &var("CTADL_COMPACT_MODELS"),
        );
        println!(
            "facts: assign={} formal_param={} call={} paths={} endpoints={}  footprint {:.1} MB",
            facts.assign.len(),
            facts.formal_param.len(),
            facts.call.len(),
            facts.paths.len(),
            facts.endpoints.len(),
            crate::index_engine::phys_footprint_mb()
        );
        let compact_first = std::env::var("CTADL_COMPACT_ORDER").is_ok_and(|o| o == "compact");
        for round in 0..2 {
            if (round == 0) == compact_first {
                let g = measure_build("compact", || CompactGraph::new(&facts));
                let (returns, calls) = g.call_step_counts();
                println!(
                    "compact: vars={} blocks={} return_steps={returns} call_steps={calls} \
                     call_edges={}",
                    g.num_vars(),
                    g.num_blocks(),
                    facts.call.len()
                );
                g.print_sizes();
                measure_drop("compact", g);
            } else {
                let g = measure_build("reference", || TaintSearchGraph::new(&facts));
                measure_drop("reference", g);
            }
        }
    }

    impl CompactGraph {
        fn print_sizes(&self) {
            let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
            let table = |cap: usize, entry: usize| mb(cap * (entry + 1));
            println!(
                "compact MB: keys={:.1} block_of={:.1} endpoint_ids={:.1} assign_by_src={:.1} \
                 addrs_by_src={:.1} loads_by_dst={:.1} loads_by_src={:.1} copies_by_dst={:.1} \
                 formal_ty={:.1} returns={:.1} calls={:.1} paths={:.1} sink_ext_by_var={:.1} \
                 value_of_source={:.1} sink_of_value={:.1}",
                mb(self.keys.capacity() * size_of::<Key>()),
                mb(self.block_of.capacity() * size_of::<u32>()),
                table(self.endpoint_ids.capacity(), size_of::<(Key, VarId)>()),
                mb(self.assign_by_src.bytes()),
                mb(self.addrs_by_src.bytes()),
                mb(self.loads_by_dst.bytes()),
                mb(self.loads_by_src.bytes()),
                mb(self.copies_by_dst.bytes()),
                mb(self.formal_ty.capacity() * size_of::<Option<FormalType>>()),
                mb(self.returns.bytes()),
                mb(self.calls.bytes()),
                table(self.paths.capacity(), size_of::<Path>()),
                table(
                    self.sink_ext_by_var.capacity(),
                    size_of::<(VarId, (Target, Vec<Path>))>()
                ),
                table(
                    self.value_of_source.capacity(),
                    size_of::<((VarId, Path), (Target, Path))>()
                ),
                table(
                    self.sink_of_value.capacity(),
                    size_of::<((VarId, Path), (Target, Path))>()
                ),
            );
        }
    }

    /// The CPU time, user and system, of the calling thread.
    fn thread_cpu() -> std::time::Duration {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `clock_gettime` writes a `timespec` the caller owns.
        let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
        assert_eq!(rc, 0, "clock_gettime");
        std::time::Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
    }

    /// Builds with `build`, printing the wall and CPU time, the footprint before and after, and the highest
    /// footprint sampled during the build.
    fn measure_build<G>(name: &str, build: impl FnOnce() -> G) -> G {
        use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
        let footprint = crate::index_engine::phys_footprint_mb;
        let before = footprint();
        let done = AtomicBool::new(false);
        let (g, build_time, peak) = std::thread::scope(|s| {
            let sampler = s.spawn(|| {
                let mut peak = footprint();
                while !done.load(Relaxed) {
                    peak = peak.max(footprint());
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                peak
            });
            let (t, cpu) = (std::time::Instant::now(), thread_cpu());
            let g = build();
            let build_time = (t.elapsed(), thread_cpu() - cpu);
            done.store(true, Relaxed);
            let peak = sampler.join().unwrap().max(footprint());
            (g, build_time, peak)
        });
        let built = footprint();
        println!(
            "{name}: build_ms={} build_cpu_ms={} footprint_mb before={before:.1} \
             built={built:.1} (+{:.1}) peak={peak:.1} (+{:.1})",
            build_time.0.as_millis(),
            build_time.1.as_millis(),
            built - before,
            peak - before,
        );
        g
    }

    /// Drops `g`, printing the wall and CPU time and the footprint after.
    fn measure_drop<G>(name: &str, g: G) {
        let (t, cpu) = (std::time::Instant::now(), thread_cpu());
        drop(g);
        println!(
            "{name}: drop_ms={} drop_cpu_ms={} footprint_mb dropped={:.1}",
            t.elapsed().as_millis(),
            (thread_cpu() - cpu).as_millis(),
            crate::index_engine::phys_footprint_mb()
        );
    }

    /// The query facts `ctadl query` builds for `project` in `store` with the model file
    /// `models`, without the flowy endpoints and the diagnostics.
    fn load_query_facts(store: &str, project: &str, models: &str) -> QueryFacts {
        use crate::index_engine::{IndexFacts, IndexResult};
        ctadl_import::project::init_store_path(Some(store)).unwrap();
        let project = crate::project::AnalysisProject::try_load_name(project).unwrap();
        let index_path = project.index_path().unwrap();
        let ids = crate::facts::IdMap::try_load(&index_path).unwrap();
        let index_facts = IndexFacts::try_load(&index_path).unwrap();
        let index_result = IndexResult::try_load(&index_path).unwrap();
        let final_call = index_result.final_call(&index_facts.call);
        let mut model_matches = crate::models::ProgramModelMatches::default();
        let models = [std::path::PathBuf::from(models)];
        let portcullis_models = crate::models::PortcullisModelSet::scan(&models).unwrap();
        let query = portcullis_models.query_spec().unwrap();
        let mut matcher = crate::models::PortcullisMatcher::new(
            &portcullis_models,
            crate::models::PortcullisPhase::Query,
        );
        for import in project.iter_imports() {
            let import = import.unwrap();
            let program_info =
                ctadl_import::load_import(&import, ctadl_import::SourceInfoMode::Skip).unwrap();
            let match_index = crate::models::ProgramMatchIndex::new(
                &program_info,
                crate::models::ImportScope::new(import.language, &import.name),
            );
            matcher.observe_import(&match_index, &mut model_matches);
        }
        matcher.finish(&mut model_matches).unwrap();
        let mut formal_param = index_facts.formal_param.clone();
        let built = crate::query_engine::build_query_endpoints(
            &model_matches.endpoints,
            &index_facts,
            &ids,
            &index_result.assign_like,
            &final_call,
        );
        let mut endpoints = built.endpoints;
        formal_param.extend(built.formals);
        crate::query_engine::merge_endpoints(&mut endpoints);
        QueryFacts {
            formal_param,
            actual_param: index_facts.actual_param,
            call: final_call,
            assign: index_result.assign_like,
            paths: index_result.paths,
            endpoints,
            query,
        }
    }
}
