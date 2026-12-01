//! Copy-cycle collapse: before the fixpoint, a cycle of whole-variable copies among locals
//! that only copies define (a loop's phis copying each other) is replaced by one variable, so
//! the fixpoint computes the cycle's rows once instead of once per member.
//!
//! A whole copy `v = w` (both paths empty) gives `v` exactly `w`'s `locals` rows: every
//! member path of `w` crosses the copy unchanged (its split `([], p)` exists and `[] · p = p`
//! is a member). So around a cycle of whole copies every member has the rows of every copy
//! into the cycle, and when only copies define its members, one variable stands for all of
//! them: the source of the one copy into the cycle, if there is one, or else a member, which
//! takes every copy into the cycle. Every edge reading a member reads that variable instead.
//!
//! "Only copies define" covers every rule that puts a row or a label at a vertex, not only
//! the program's assignments: a member is a local (not a formal, a global or a call-arg
//! vertex, which formal and global initialization, call-site write-backs and summary
//! instantiation write), no call passes it (`actual_param`: the call-site edges write it
//! back), no call target or string is stored at it (`call_target_assign`,
//! `const_str_assign`), every assignment into it is a whole copy from a local or a formal, and
//! no assignment reads it into a call-arg vertex (so a rewritten edge never coincides with a
//! derived one). The global frame is left alone.
//!
//! Only cycles are collapsed, not chains `a = b; b = c`: substituting a chain's member saves
//! only that member's rows, and finding and undoing it costs more than that on most programs.
//! A cycle multiplies its rows by its length.
//!
//! The output is what the fixpoint over the original edges derives. Only the members and the
//! edges that mention them differ, so [`CopyCycles::restore`] puts the original edges back into
//! `assign_like` and drops the rewritten ones, and gives each member the call targets and
//! strings its copy would have carried to it. The receiver of an indirect call is rewritten in
//! `callee_info` too: its `locals` rows and call targets are its representative's, so the call
//! resolves the same.

use hashbrown::{HashMap, HashSet};

use crate::facts::{
    CallTargetObject, FlowVariable, FunctionId, GLOBAL_FRAME, InsnSiteId, Path, Str,
};
use crate::index_engine::path_set::PathSet;
use crate::index_engine::{AssignLikeRow, IndexFacts, Without, tag_splits};
use packed_struct::PackedStructSlice;

type Var = (FunctionId, FlowVariable);

/// The substitution made before the fixpoint, and what [`CopyCycles::restore`] needs to undo
/// it in the output.
#[derive(Default)]
pub struct CopyCycles {
    /// The variables substituted away, each with the variable that replaces it, in its
    /// function.
    rep: HashMap<Var, FlowVariable>,
    /// The functions `rep` substitutes in: every other function's rows are untouched.
    funcs: IdSet,
    /// The original edges the rewrite removed or changed.
    removed: Vec<AssignLikeRow>,
    /// The rewritten edges that are not original edges.
    added: HashSet<AssignLikeRow>,
}

/// A whole copy `x = y` into a local from a local or a formal: an edge that can join a cycle.
fn is_copy(&(f, x, p1, y, p2): &AssignLikeRow) -> bool {
    f != GLOBAL_FRAME
        && x.is_local()
        && p1.is_empty()
        && p2.is_empty()
        && (y.is_local() || y.is_formal())
}

impl CopyCycles {
    /// Collapses the cycles of whole copies, rewriting `assign_like` and the receivers in
    /// `facts.callee_info`. Does nothing when the empty path is not admissible: then no row
    /// crosses a whole copy.
    pub fn apply(
        assign_like: &mut Vec<AssignLikeRow>,
        facts: &mut IndexFacts,
        ps: &PathSet,
    ) -> Self {
        if !ps.contains(&Path::EMPTY) {
            return CopyCycles::default();
        }
        let unpack = |site: &crate::facts::PackedInsnSiteId| {
            InsnSiteId::unpack_from_slice(&**site).unwrap().func_id
        };
        // The cycles among all copies, first: a cycle among the locals only copies define is
        // one of these, and most programs have few, so everything below looks only at the
        // functions that have one. A cycle is within a function, and codegen emits a
        // function's assignments together, so each run of one function's edges is searched on
        // its own; a function whose edges are split loses only the cycles that cross the
        // split.
        let mut in_cycle: HashSet<Var> = HashSet::new();
        let mut local: Vec<(FlowVariable, FlowVariable)> = Vec::new();
        for run in assign_like.chunk_by(|a, b| a.0 == b.0) {
            local.clear();
            local.extend(
                run.iter()
                    .filter(|e| is_copy(e))
                    .map(|&(_, x, _, y, _)| (x, y)),
            );
            // A cycle needs two copies between destinations. Most functions have few copies,
            // and none between destinations: look before sorting.
            let small_acyclic = local.len() <= 8
                && local
                    .iter()
                    .filter(|&&(_, y)| local.iter().any(|&(x, _)| x == y))
                    .nth(1)
                    .is_none();
            if local.len() < 2 || small_acyclic {
                continue;
            }
            local.sort_unstable();
            local.dedup();
            let f = run[0].0;
            in_cycle.extend(cycle_members(&local).into_iter().map(|v| (f, v)));
        }
        if in_cycle.is_empty() {
            return CopyCycles::default();
        }
        let funcs = IdSet::new(in_cycle.iter().map(|&(f, _)| f.id));
        // The edges of the functions with a cycle: all the rest of the work is on these.
        let at: Vec<usize> = (0..assign_like.len())
            .filter(|&i| funcs.contains(assign_like[i].0.id))
            .collect();
        // The cycles' members that only copies define: less those that something else writes,
        // or that a call-arg vertex reads.
        let mut candidate = in_cycle;
        for &i in &at {
            let e @ (f, x, _, y, _) = assign_like[i];
            if x.is_call_arg() {
                if y.is_local() {
                    candidate.remove(&(f, y));
                }
            } else if x.is_local() && !is_copy(&e) {
                candidate.remove(&(f, x));
            }
        }
        let vertices = facts
            .actual_param
            .iter()
            .map(|(s, _, vx)| (s, vx.0))
            .chain(facts.call_target_assign.iter().map(|(s, vx, _)| (s, vx.0)))
            .chain(facts.const_str_assign.iter().map(|(s, vx, _)| (s, vx.0)));
        // Unpacking a site's function costs more than probing by the variable first.
        let names = IdSet::new(candidate.iter().map(|&(_, v)| var_bits(v)));
        for (s, v) in vertices {
            if names.contains(var_bits(v)) {
                let f = unpack(s);
                if funcs.contains(f.id) {
                    candidate.remove(&(f, v));
                }
            }
        }
        let mut copies: Vec<(FunctionId, FlowVariable, FlowVariable)> = at
            .iter()
            .map(|&i| assign_like[i])
            .filter(|e| is_copy(e) && candidate.contains(&(e.0, e.1)))
            .map(|(f, x, _, y, _)| (f, x, y))
            .collect();
        drop(candidate);
        copies.sort_unstable();
        copies.dedup();
        let CopyGraph { var, start, succ } = CopyGraph::new(&copies);
        drop(copies);

        // Each cycle's representative. Components come out after the components they copy,
        // so a source's representative is final when its copies are reached.
        let (comp_start, members) = sccs(var.len(), &start, &succ);
        let mut comp_of = vec![0u32; var.len()];
        for c in 0..comp_start.len() - 1 {
            for &u in &members[comp_start[c] as usize..comp_start[c + 1] as usize] {
                comp_of[u as usize] = c as u32;
            }
        }
        let mut rep: Vec<u32> = (0..var.len() as u32).collect();
        let mut sources: Vec<u32> = Vec::new();
        // The copies into the cycles from outside, given to the member that stands for each:
        // the other members' copies are dropped with them.
        let mut entries: Vec<AssignLikeRow> = Vec::new();
        for c in 0..comp_start.len() - 1 {
            let comp = &members[comp_start[c] as usize..comp_start[c + 1] as usize];
            if comp.len() < 2 {
                continue;
            }
            // The copies into the cycle from outside it. Inside, every member copies the
            // others around the cycle, so every member has the rows of all of these.
            sources.clear();
            for &u in comp {
                sources.extend(
                    succ[start[u as usize] as usize..start[u as usize + 1] as usize]
                        .iter()
                        .filter(|&&w| comp_of[w as usize] != c as u32)
                        .map(|&w| rep[w as usize]),
                );
            }
            sources.sort_unstable();
            sources.dedup();
            // One source replaces every member. Otherwise one member stands for the cycle and
            // takes every copy into it.
            let to = match sources[..] {
                [w] => w,
                _ => comp[0],
            };
            for &u in comp {
                rep[u as usize] = to;
            }
            if to == comp[0] {
                let (f, r) = var[to as usize];
                entries.extend(
                    sources
                        .iter()
                        .map(|&w| (f, r, Path::EMPTY, var[w as usize].1, Path::EMPTY)),
                );
            }
        }
        let subst: HashMap<Var, FlowVariable> = (0..var.len())
            .filter(|&u| rep[u] != u as u32)
            .map(|u| (var[u], var[rep[u] as usize].1))
            .collect();
        drop((var, start, succ, members, comp_of, rep));
        if subst.is_empty() {
            return CopyCycles::default();
        }
        let subst_funcs = IdSet::new(subst.keys().map(|&(f, _)| f.id));

        // Rewrite the edges: drop the members' definitions, and read each member's
        // representative instead. Only the functions with a cycle change.
        let before = assign_like.len();
        // The cycle functions' edges, and what becomes of each that changes: dropped (`None`),
        // or read from the representative.
        let mut change: Vec<(usize, Option<AssignLikeRow>)> = Vec::new();
        for &i in &at {
            let (f, x, p1, y, p2) = assign_like[i];
            if subst.contains_key(&(f, x)) {
                change.push((i, None));
            } else if let Some(&w) = subst.get(&(f, y)) {
                let whole_self = x == w && p1.is_empty() && p2.is_empty();
                change.push((i, (!whole_self).then_some((f, x, p1, w, p2))));
            }
        }
        // The rewritten edges, less those that are original edges too, which stay.
        let mut fresh: HashSet<AssignLikeRow> = change
            .iter()
            .filter_map(|&(_, e)| e)
            .chain(entries.iter().copied())
            .collect();
        for &i in &at {
            fresh.remove(&assign_like[i]);
        }
        let mut removed = Vec::with_capacity(change.len());
        let mut gone = Vec::new();
        for &(i, e) in &change {
            removed.push(assign_like[i]);
            match e {
                Some(e) => assign_like[i] = e,
                None => gone.push(i),
            }
        }
        let (dropped, rewritten) = (gone.len(), change.len() - gone.len());
        // Descending, so the last row, which takes a dropped row's place, is never dropped.
        for i in gone.into_iter().rev() {
            assign_like.swap_remove(i);
        }
        assign_like.extend_from_slice(&entries);
        removed.sort_unstable();
        removed.dedup();
        let mut receivers = 0usize;
        for (site, vx, _) in facts.callee_info.iter_mut() {
            let f = unpack(site);
            if !subst_funcs.contains(f.id) {
                continue;
            }
            if let Some(&w) = subst.get(&(f, vx.0)) {
                vx.0 = w;
                receivers += 1;
            }
        }
        log::info!(
            "copy cycles: {} variable(s) substituted; {} edge(s) removed, {} rewritten, \
             {} receiver(s); assign_like {} -> {} edges",
            subst.len(),
            dropped,
            rewritten,
            receivers,
            before,
            assign_like.len()
        );
        CopyCycles {
            rep: subst,
            funcs: subst_funcs,
            removed,
            added: fresh,
        }
    }

    /// How many variables were substituted away.
    pub fn len(&self) -> usize {
        self.rep.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rep.is_empty()
    }

    /// Turns the output of the fixpoint over the rewritten edges into the output of the
    /// fixpoint over the original ones: `assign_like`, taken out of the store without the
    /// rewritten edges (this is its [`Without`]), gets the original edges back, and each
    /// substituted variable gets the call targets and strings its copy carries to it, which
    /// are its representative's, at the paths a whole copy carries.
    pub fn restore(
        &self,
        ps: &PathSet,
        assign_like: &mut Vec<AssignLikeRow>,
        call_target_assign_like: &mut Vec<(FunctionId, FlowVariable, Path, CallTargetObject)>,
        const_reaches: &mut Vec<(FunctionId, FlowVariable, Path, Str)>,
    ) {
        if self.is_empty() {
            return;
        }
        assign_like.extend_from_slice(&self.removed);
        let mut copies_of: HashMap<Var, Vec<FlowVariable>> = HashMap::new();
        for (&(f, v), &w) in &self.rep {
            copies_of.entry((f, w)).or_default().push(v);
        }
        // Apply `call_target_edge` and the `const_reaches` step across each `v = w`.
        let mut tags = Vec::new();
        for &(f, w, p, t) in call_target_assign_like.iter() {
            if !self.funcs.contains(f.id) {
                continue;
            }
            let Some(vs) = copies_of.get(&(f, w)) else {
                continue;
            };
            for (key, rest) in tag_splits(ps, &p) {
                if !key.is_empty() {
                    continue;
                }
                if let Some(p2) = ps.concat(&Path::EMPTY, None, rest) {
                    tags.extend(vs.iter().map(|&v| (f, v, p2, t)));
                }
            }
        }
        call_target_assign_like.extend(tags);
        let mut strs = Vec::new();
        for &(f, w, p, s) in const_reaches.iter() {
            if !self.funcs.contains(f.id) {
                continue;
            }
            let Some(vs) = copies_of.get(&(f, w)) else {
                continue;
            };
            if let Some(p2) = ps.substitute_prefix(&p, &Path::EMPTY, &Path::EMPTY) {
                strs.extend(vs.iter().map(|&v| (f, v, p2, s)));
            }
        }
        const_reaches.extend(strs);
    }
}

/// The variables on a cycle of the copies `local` (sorted `(x, y)`, one function's).
fn cycle_members(local: &[(FlowVariable, FlowVariable)]) -> Vec<FlowVariable> {
    let mut dsts: Vec<FlowVariable> = local.iter().map(|&(x, _)| x).collect();
    dsts.dedup();
    // Only a destination can be on a cycle; a source that is none copies nothing.
    let mut start = Vec::with_capacity(dsts.len() + 1);
    let mut succ = Vec::new();
    let mut at = 0;
    for &x in &dsts {
        start.push(succ.len() as u32);
        while at < local.len() && local[at].0 == x {
            if let Ok(n) = dsts.binary_search(&local[at].1) {
                succ.push(n as u32);
            }
            at += 1;
        }
    }
    start.push(succ.len() as u32);
    if succ.len() < 2 {
        return Vec::new();
    }
    let (comp_start, members) = sccs(dsts.len(), &start, &succ);
    comp_start
        .windows(2)
        .filter(|w| w[1] - w[0] > 1)
        .flat_map(|w| &members[w[0] as usize..w[1] as usize])
        .map(|&u| dsts[u as usize])
        .collect()
}

/// The copy graph of `copies` (sorted `(f, x, y)`), from each destination to the variables it
/// copies, numbered: the destinations first, in `copies` order, then the sources that are no
/// destination. Node `u`'s successors are `succ[start[u]..start[u + 1]]`.
struct CopyGraph {
    var: Vec<Var>,
    start: Vec<u32>,
    succ: Vec<u32>,
}

impl CopyGraph {
    fn new(copies: &[(FunctionId, FlowVariable, FlowVariable)]) -> Self {
        let mut node: HashMap<Var, u32> = HashMap::new();
        let mut var: Vec<Var> = Vec::new();
        for &(f, x, _) in copies {
            if var.last() != Some(&(f, x)) {
                node.insert((f, x), var.len() as u32);
                var.push((f, x));
            }
        }
        let candidates = var.len();
        let mut start: Vec<u32> = Vec::with_capacity(candidates + 1);
        let mut succ: Vec<u32> = Vec::with_capacity(copies.len());
        let mut at = 0;
        for u in 0..candidates {
            start.push(succ.len() as u32);
            while at < copies.len() && (copies[at].0, copies[at].1) == var[u] {
                let w = (copies[at].0, copies[at].2);
                let n = *node.entry(w).or_insert_with(|| {
                    var.push(w);
                    (var.len() - 1) as u32
                });
                succ.push(n);
                at += 1;
            }
        }
        start.resize(var.len() + 1, succ.len() as u32);
        CopyGraph { var, start, succ }
    }
}

/// 20 bits of a hash of `v`, to probe an [`IdSet`] of variables: a filter that can only say
/// yes too often.
fn var_bits(v: FlowVariable) -> u32 {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    v.hash(&mut h);
    (h.finish() >> 44) as u32
}

/// A set of ids (of functions, or of the names of locals) as a bitset: probed once per edge
/// or per fact, so a probe is a load.
#[derive(Default)]
struct IdSet(Vec<u64>);

impl IdSet {
    fn new(ids: impl IntoIterator<Item = u32>) -> Self {
        let mut bits = Vec::new();
        for i in ids {
            let i = i as usize;
            if bits.len() <= i / 64 {
                bits.resize(i / 64 + 1, 0);
            }
            bits[i / 64] |= 1 << (i % 64);
        }
        IdSet(bits)
    }

    #[inline]
    fn contains(&self, i: u32) -> bool {
        let i = i as usize;
        self.0.get(i / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
    }
}

/// The rewritten edges that are not original edges, which the output leaves out.
impl Without<FunctionId, AssignLikeRow> for CopyCycles {
    #[inline]
    fn asks(&self, f: &FunctionId) -> bool {
        self.funcs.contains(f.id)
    }
    #[inline]
    fn drops(&self, row: &AssignLikeRow) -> bool {
        self.added.contains(row)
    }
}

/// The strongly connected components of the graph whose node `u` has the successors
/// `succ[start[u]..start[u + 1]]`, by Tarjan's algorithm without recursion. Component `c` is
/// `members[comp_start[c]..comp_start[c + 1]]`, and comes after every component it reaches.
fn sccs(n: usize, start: &[u32], succ: &[u32]) -> (Vec<u32>, Vec<u32>) {
    const UNSEEN: u32 = u32::MAX;
    let mut index = vec![UNSEEN; n];
    let mut low = vec![0u32; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<u32> = Vec::new();
    // The depth-first path: each node with the position of its next successor to visit.
    let mut path: Vec<(u32, u32)> = Vec::new();
    let mut comp_start = vec![0u32];
    let mut members = Vec::with_capacity(n);
    let mut next = 0u32;
    for root in 0..n as u32 {
        if index[root as usize] != UNSEEN {
            continue;
        }
        macro_rules! visit {
            ($u:expr) => {{
                let u: u32 = $u;
                index[u as usize] = next;
                low[u as usize] = next;
                next += 1;
                stack.push(u);
                on_stack[u as usize] = true;
                path.push((u, start[u as usize]));
            }};
        }
        visit!(root);
        while let Some(&(u, e)) = path.last() {
            let u_ = u as usize;
            if e < start[u_ + 1] {
                path.last_mut().unwrap().1 += 1;
                let w = succ[e as usize];
                if index[w as usize] == UNSEEN {
                    visit!(w);
                } else if on_stack[w as usize] {
                    low[u_] = low[u_].min(index[w as usize]);
                }
                continue;
            }
            path.pop();
            if let Some(&(p, _)) = path.last() {
                low[p as usize] = low[p as usize].min(low[u_]);
            }
            if low[u_] == index[u_] {
                loop {
                    let w = stack.pop().unwrap();
                    on_stack[w as usize] = false;
                    members.push(w);
                    if w == u {
                        break;
                    }
                }
                comp_start.push(members.len() as u32);
            }
        }
    }
    (comp_start, members)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `b` and `c` copy each other and only `a` enters the cycle, so both become `a`, and the
    /// edges reading them read `a`. `h` and `i` copy each other with two copies in: one of them
    /// stands for both and takes both copies. `d` and `e` are no cycle and stay.
    #[test]
    fn copy_cycles_collapse() {
        let f = FunctionId { id: 1 };
        let v = |s: &str| FlowVariable::local(Str::from(s));
        let e = Path::EMPTY;
        let copy = |x: &str, y: &str| (f, v(x), e, v(y), e);
        let mut edges = vec![
            copy("b", "a"),
            copy("c", "b"),
            copy("b", "c"),
            copy("d", "c"),
            copy("d", "x"),
            copy("e", "d"),
            copy("h", "i"),
            copy("i", "h"),
            copy("h", "y"),
            copy("i", "a"),
        ];
        let ps = PathSet::from_paths([Path::EMPTY]);
        let s = CopyCycles::apply(&mut edges, &mut IndexFacts::default(), &ps);
        let rep = |x: &str| s.rep.get(&(f, v(x))).copied();
        assert_eq!(rep("b"), Some(v("a")));
        assert_eq!(rep("c"), Some(v("a")));
        assert_eq!(rep("d"), None);
        assert_eq!(rep("e"), None);
        let (h, i) = (rep("h"), rep("i"));
        assert!(
            matches!((h, i), (None, Some(_)) | (Some(_), None)),
            "{h:?} {i:?}"
        );
        let r = if h.is_none() { "h" } else { "i" };
        edges.sort();
        edges.dedup();
        assert_eq!(edges, {
            let mut want = vec![
                copy("d", "a"),
                copy("d", "x"),
                copy("e", "d"),
                copy(r, "a"),
                copy(r, "y"),
            ];
            want.sort();
            want
        });
    }

    /// `0 -> 1 -> 2 -> 1`, `3 -> 0`: the cycle comes out first, then the nodes reaching it.
    #[test]
    fn sccs_in_reverse_topological_order() {
        let start = [0, 1, 2, 3, 4];
        let succ = [1, 2, 1, 0];
        let (comp_start, members) = sccs(4, &start, &succ);
        let comps: Vec<Vec<u32>> = comp_start
            .windows(2)
            .map(|w| {
                let mut c = members[w[0] as usize..w[1] as usize].to_vec();
                c.sort();
                c
            })
            .collect();
        assert_eq!(comps, vec![vec![1, 2], vec![0], vec![3]]);
    }
}
