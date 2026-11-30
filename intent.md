# Improve query search speed

The search

Keep two bitmaps, visited and pending (125 MB together), and treat each function or row group as a block.

1. Set the source's bit in both.
1. Sweep blocks in ascending ID order, skipping any block with no pending bits.
1. Within a block, expand pending nodes in ID order until the block has none left. A newly discovered neighbour gets its visited and pending bits set and a (child, parent) record appended to the log.
1. Repeat sweeps until no pending bits remain, or stop the moment the last destination is discovered.

A neighbour with a higher ID is picked up later in the same sweep; one with a lower ID in another block waits for the next sweep. This is the same reason dataflow iteration in reverse postorder converges quickly: with the function-contiguous layout most edges point forward, so the number of sweeps tracks how deeply the backward edges (loops, returns to earlier callers) nest, not the path length. Each sweep is a monotone pass over only the blocks that have work.

It is deterministic by construction: visit order depends only on IDs and sorted adjacency lists, and each node's parent is its first discoverer in that order. It stays deterministic as long as it is single-threaded. If you parallelize across blocks, you need a tie-break rule for parents, such as lowest parent ID within a sweep.

## Oracle of acceptance

The output of `ctadl diff-query` must stay IDENTICAL.

## Pruning (not part of the intent, recorded for later)

Pruning will save more than any tuning of the search itself.

- Fixed sink set across queries: compute once the bitmap of nodes that can reach any sink (one backward search on the reverse graph, 62.5 MB to keep). The forward search then refuses to expand anything outside it. In taint graphs this usually discards most of the graph, and it makes "no path exists" cheap to establish.
- One-off queries: search from both ends, alternating by a fixed rule such as "expand the side with fewer pending nodes, forward on ties", and stop when the two visited sets meet. It needs the reverse graph and more bookkeeping, so I'd only do it if you can't amortize the backward bitmap.

## Paths and storage

- Paths: scan the log backwards once with a wanted set, exactly as in the DFS case, since a parent's record always precedes its child's. The paths are valid but not shortest.
- Storage: either format works, with a block being a row group in Parquet or an ID range in the memory-mapped Arrow file. Arrow is faster if the edges fit in page cache; Parquet is smaller if they don't.