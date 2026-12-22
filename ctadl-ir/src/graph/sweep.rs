/*!
A block-sweep search over a lazily expanded graph.

[`sweep_annotated_paths_from_set`] reaches the same states as
[`find_annotated_paths_from_set`](super::find_annotated_paths_from_set) and returns the same
kind of result, but in another order. Every node belongs to a *block*, a dense number in
`0..num_blocks`. The search keeps a FIFO of pending states per block and makes *sweeps*: one
pass over the blocks in ascending order, skipping those with nothing pending. A visit to a
block expands its pending states in discovery order, the states of that block discovered
during the visit included, until it has none. A successor in a higher block is expanded later
in the same sweep, one in a lower block in the next. Sweeps repeat until nothing is pending.

When most edges point to a higher block, the number of sweeps tracks how deeply the backward
edges nest, not how long the paths are. A path to a target is still its first discoverer's
chain, so it is a real walk but not necessarily a shortest one.

The order of discovery depends only on the order of the starts, the block numbers and the
order of each successor list: no hash container is iterated.
*/

use super::{AnnotatedSetSearch, LazyAnnotation, LazySuccessors, SearchState, Visit};

/// A [`LazySuccessors`] graph whose nodes are grouped into dense, numbered blocks, as
/// [`sweep_annotated_paths_from_set`] needs.
pub trait BlockSuccessors: LazySuccessors {
    /// The number of blocks; every node's block is below it.
    fn num_blocks(&self) -> u32;

    /// The block of `node`, in `0..num_blocks()`.
    fn block(&self, node: &Self::Node) -> u32;

    /// Appends the outgoing edges of `node` to `out`, in the order of
    /// [`labeled_successors`](LazySuccessors::labeled_successors). `out` is a buffer the search
    /// reuses, empty on every call; an implementation that fills it in place needs no
    /// allocation per node.
    fn successors_into(&self, node: &Self::Node, out: &mut Vec<(Self::Node, Self::Label)>) {
        out.extend(self.labeled_successors(node));
    }
}

/// The result of [`sweep_annotated_paths_from_set`].
pub struct SweepSearch<N, L, A> {
    /// The states and targets, in discovery order.
    pub search: AnnotatedSetSearch<N, L, A>,
    /// The number of sweeps that visited at least one block.
    pub sweeps: u32,
    /// The number of block visits over all sweeps. Each expands at least one state.
    pub block_visits: u64,
    /// The number of bitmap words the search read to find the next block with work. It is at
    /// most a small constant per block visit, whatever the number of blocks.
    pub block_steps: u64,
}

/// "No entry" in the pending lists.
const NONE: u32 = u32::MAX;

/// A pending list larger than this, in entries, is released when the search ends, so a large
/// search does not leave its memory in a scratch kept for later ones.
pub const RETAINED_PENDING: usize = 1 << 12;

/// The per-block storage of [`sweep_annotated_paths_from_set`], sized once to the number of
/// blocks and reused across searches. Every search leaves it empty, stopped or not, by clearing
/// only the blocks it gave work to.
pub struct SweepScratch {
    /// Per block, the first and last log index of its FIFO of pending states, or [`NONE`].
    queues: Vec<Queue>,
    /// The blocks whose FIFO is non-empty, or that are being visited.
    work: BlockSet,
    /// Per log index, the next log index in its block's FIFO. One entry per discovered state;
    /// the FIFOs of all blocks are linked lists through it.
    next: Vec<u32>,
}

#[derive(Clone, Copy)]
struct Queue {
    head: u32,
    tail: u32,
}

const EMPTY_QUEUE: Queue = Queue {
    head: NONE,
    tail: NONE,
};

impl SweepScratch {
    /// A scratch for graphs of `num_blocks` blocks.
    pub fn new(num_blocks: u32) -> Self {
        assert!(num_blocks < NONE, "too many blocks: {num_blocks}");
        SweepScratch {
            queues: vec![EMPTY_QUEUE; num_blocks as usize],
            work: BlockSet::new(num_blocks),
            next: Vec::new(),
        }
    }

    /// The number of blocks it was made for.
    pub fn num_blocks(&self) -> u32 {
        self.queues.len() as u32
    }

    /// The capacity, in entries, of the storage that grows with a search's size. Every other
    /// part of the scratch is sized by the number of blocks alone.
    pub fn retained_capacity(&self) -> usize {
        self.next.capacity()
    }

    /// Whether nothing is pending in any block. It reads every block, so it is for tests.
    pub fn is_clear(&self) -> bool {
        self.work.is_empty()
            && self.work.words().all(|w| w == 0)
            && self.next.is_empty()
            && self.queues.iter().all(|q| q.head == NONE && q.tail == NONE)
    }

    /// Empties every block given work since the last clear, and releases a large pending list.
    fn clear(&mut self) {
        let mut steps = 0;
        while let Some(b) = self.work.next_at_or_after(0, &mut steps) {
            self.queues[b as usize] = EMPTY_QUEUE;
            self.work.remove(b);
        }
        if self.next.capacity() > RETAINED_PENDING {
            self.next = Vec::new();
        } else {
            self.next.clear();
        }
    }

    /// Appends log index `idx`, just discovered, to block `b`'s FIFO.
    #[inline]
    fn push(&mut self, b: u32, idx: u32) {
        debug_assert_eq!(self.next.len(), idx as usize);
        self.next.push(NONE);
        let q = &mut self.queues[b as usize];
        if q.head == NONE {
            q.head = idx;
            self.work.insert(b);
        } else {
            self.next[q.tail as usize] = idx;
        }
        q.tail = idx;
    }

    /// Takes the first log index off block `b`'s FIFO. It leaves `b` in the set of blocks with
    /// work, which the caller removes once the visit ends.
    #[inline]
    fn pop(&mut self, b: u32) -> Option<u32> {
        let q = &mut self.queues[b as usize];
        let idx = q.head;
        if idx == NONE {
            return None;
        }
        q.head = self.next[idx as usize];
        if q.head == NONE {
            q.tail = NONE;
        }
        Some(idx)
    }
}

/// A set of block numbers that finds the least member at or above a given number in time
/// bounded by its number of levels, not by the distance to that member. Level 0 has a bit per
/// block; bit `j` of level `i + 1` is set exactly when word `j` of level `i` is non-zero. The
/// last level is one word.
struct BlockSet {
    levels: Vec<Vec<u64>>,
}

impl BlockSet {
    fn new(num_blocks: u32) -> Self {
        let mut levels = Vec::new();
        let mut bits = num_blocks as usize;
        loop {
            let words = bits.div_ceil(64).max(1);
            levels.push(vec![0u64; words]);
            if words == 1 {
                break;
            }
            bits = words;
        }
        BlockSet { levels }
    }

    fn is_empty(&self) -> bool {
        self.levels.last().is_none_or(|top| top[0] == 0)
    }

    fn words(&self) -> impl Iterator<Item = u64> + '_ {
        self.levels.iter().flatten().copied()
    }

    #[inline]
    fn insert(&mut self, b: u32) {
        let mut i = b as usize;
        for level in &mut self.levels {
            let word = &mut level[i / 64];
            let was = *word;
            *word = was | (1 << (i % 64));
            if was != 0 {
                return;
            }
            i /= 64;
        }
    }

    #[inline]
    fn remove(&mut self, b: u32) {
        let mut i = b as usize;
        for level in &mut self.levels {
            let word = &mut level[i / 64];
            *word &= !(1 << (i % 64));
            if *word != 0 {
                return;
            }
            i /= 64;
        }
    }

    /// The least member at or above `k`, adding to `steps` the number of words read.
    #[inline]
    fn next_at_or_after(&self, k: u32, steps: &mut u64) -> Option<u32> {
        // Up: the first level whose word at or after the position has a set bit.
        let mut level = 0;
        let mut i = k as usize;
        loop {
            let words = self.levels.get(level)?;
            let w = i / 64;
            let word = *words.get(w)? & (!0u64 << (i % 64));
            *steps += 1;
            if word != 0 {
                i = w * 64 + word.trailing_zeros() as usize;
                break;
            }
            // Nothing left in this word: continue from the next word, one level up.
            i = w + 1;
            level += 1;
        }
        // Down: the least set bit under each word found.
        while level > 0 {
            level -= 1;
            *steps += 1;
            i = i * 64 + self.levels[level][i].trailing_zeros() as usize;
        }
        Some(i as u32)
    }
}

/// Finds annotated paths from a set of start nodes to every reachable target, as
/// [`find_annotated_paths_from_set`](super::find_annotated_paths_from_set) does, but in sweep
/// order (see the [module](self) documentation).
///
/// The start nodes, all with [`LazyAnnotation::start`], are discovered in the order given,
/// duplicates skipped, before the first sweep. An edge leads to one state per annotation
/// [`LazyAnnotation::expand_into`] yields for it, discovered in the order yielded. `key` maps a
/// state to its key in the visited set, so a caller can pack a state more tightly than the
/// `(node, annotation)` pair; two states are the same exactly when their keys are equal.
/// `visit` is called once on each state as it is discovered, in discovery order; on a stop the
/// search returns at once, the stopping state recorded. Each state is expanded at most once,
/// and its parent is its first discoverer.
///
/// `scratch` must be made for `graph.num_blocks()` blocks. It is empty again when the search
/// returns, and the search's cost does not depend on the number of blocks or on earlier
/// searches made with it.
///
/// # Panics
///
/// If a node's block is not below `graph.num_blocks()`.
pub fn sweep_annotated_paths_from_set<G, A, K>(
    graph: &G,
    scratch: &mut SweepScratch,
    starts: impl IntoIterator<Item = G::Node>,
    key: impl Fn(&G::Node, &A) -> K,
    visit: impl FnMut(&G::Node, &A) -> Visit,
) -> SweepSearch<G::Node, G::Label, A>
where
    G: BlockSuccessors,
    G::Label: Clone,
    A: LazyAnnotation<G>,
    K: Eq + std::hash::Hash,
{
    assert_eq!(
        scratch.num_blocks(),
        graph.num_blocks(),
        "the scratch was made for another number of blocks"
    );
    // A no-op on a clear scratch; after a search that panicked, it costs what that search left.
    scratch.clear();
    let found = sweep(graph, scratch, starts, key, visit);
    scratch.clear();
    found
}

fn sweep<G, A, K>(
    graph: &G,
    scratch: &mut SweepScratch,
    starts: impl IntoIterator<Item = G::Node>,
    key: impl Fn(&G::Node, &A) -> K,
    mut visit: impl FnMut(&G::Node, &A) -> Visit,
) -> SweepSearch<G::Node, G::Label, A>
where
    G: BlockSuccessors,
    G::Label: Clone,
    A: LazyAnnotation<G>,
    K: Eq + std::hash::Hash,
{
    let num_blocks = graph.num_blocks();
    let mut visited: hashbrown::HashSet<K> = hashbrown::HashSet::new();
    let mut states: Vec<SearchState<G::Node, G::Label, A>> = Vec::new();
    let mut targets: Vec<u32> = Vec::new();
    let result = |states, targets, sweeps, block_visits, block_steps| SweepSearch {
        search: AnnotatedSetSearch { states, targets },
        sweeps,
        block_visits,
        block_steps,
    };

    // Records a state not yet visited; evaluates to whether the search stops.
    macro_rules! discover {
        ($node:expr, $annot:expr, $parent:expr, $edge:expr) => {{
            let node = $node;
            let annot = $annot;
            let idx = u32::try_from(states.len())
                .ok()
                .filter(|&i| i != NONE)
                .expect("more states than a u32 numbers");
            let v = visit(&node, &annot);
            if v.target {
                targets.push(idx);
            }
            let b = graph.block(&node);
            assert!(
                b < num_blocks,
                "block {b} is not below the number of blocks, {num_blocks}"
            );
            states.push(SearchState {
                node,
                annot,
                parent: $parent,
                edge: $edge,
            });
            if !v.stop {
                scratch.push(b, idx);
            }
            v.stop
        }};
    }

    for node in starts {
        let annot = A::start();
        if !visited.insert(key(&node, &annot)) {
            continue;
        }
        if discover!(node, annot, None, None) {
            return result(states, targets, 0, 0, 0);
        }
    }

    let mut succs: Vec<(G::Node, G::Label)> = Vec::new();
    // The annotations of one edge's successor states, from `expand_into`.
    let mut annots: Vec<A> = Vec::new();
    let mut sweeps = 0;
    let mut block_visits = 0;
    let mut block_steps = 0;
    // The block a sweep continues from; 0 when a sweep is about to start.
    let mut pos = 0;
    loop {
        let b = match scratch.work.next_at_or_after(pos, &mut block_steps) {
            Some(b) => b,
            None if pos == 0 => break,
            None => {
                pos = 0;
                continue;
            }
        };
        if pos == 0 {
            sweeps += 1;
        }
        block_visits += 1;
        while let Some(cur) = scratch.pop(b) {
            debug_assert!(succs.is_empty());
            graph.successors_into(&states[cur as usize].node, &mut succs);
            for (next, label) in succs.drain(..) {
                debug_assert!(annots.is_empty());
                let state = &states[cur as usize];
                state
                    .annot
                    .expand_into(graph, &state.node, &label, &next, &mut annots);
                // The last annotation takes the edge, the others a copy: an edge with one
                // annotation, the usual case, copies nothing.
                let last = annots.len().wrapping_sub(1);
                let mut edge = Some((next, label));
                for (i, annot) in annots.drain(..).enumerate() {
                    let (next, _) = edge.as_ref().expect("the edge is taken only by the last");
                    if !visited.insert(key(next, &annot)) {
                        continue;
                    }
                    let (next, label) = if i == last { edge.take() } else { edge.clone() }
                        .expect("the edge is taken only by the last");
                    if discover!(next, annot, Some(cur), Some(label)) {
                        return result(states, targets, sweeps, block_visits, block_steps);
                    }
                }
            }
        }
        scratch.work.remove(b);
        pos = b + 1;
    }
    result(states, targets, sweeps, block_visits, block_steps)
}
