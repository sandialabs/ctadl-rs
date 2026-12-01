# Improve query search speed

The search

Keep two sets, visited and pending, and treat each function or row group as a block.

The first idea was two bitmaps over node IDs (125 MB together). The graph is implicit and a node has no ID before the search discovers it, so instead: number every (function, variable) densely when the graph is built, a function's numbers contiguous and functions in ID order. A node is (variable number, path, level, scope). Visited is a hash set of nodes; pending is a queue per block. Adjacency is arrays indexed by variable number.

1. Put the source in both.
1. Sweep blocks in ascending ID order, skipping any block with nothing pending.
1. Within a block, expand pending nodes in the order they were discovered until the block has none left. A newly discovered neighbour is added to visited and pending and a (child, parent) record appended to the log.
1. Repeat sweeps until nothing is pending, or stop the moment the last destination is discovered.

A neighbour with a higher ID is picked up later in the same sweep; one with a lower ID in another block waits for the next sweep. This is the same reason dataflow iteration in reverse postorder converges quickly: with the function-contiguous layout most edges point forward, so the number of sweeps tracks how deeply the backward edges (loops, returns to earlier callers) nest, not the path length. Each sweep is a monotone pass over only the blocks that have work.

It is deterministic by construction: visit order depends only on IDs and sorted adjacency lists, and each node's parent is its first discoverer in that order. It stays deterministic as long as it is single-threaded. If you parallelize across blocks, you need a tie-break rule for parents, such as lowest parent ID within a sweep.

## Oracle of acceptance

The output of `ctadl diff-query` must stay IDENTICAL. Compare two queries of one index, by the old build and the new.

Measure before and after on the large apps; time and memory must not get worse. Target: `taint_search` time, graph build included, at least 30% lower on AccuWeather and org-wikipedia v0. If it misses, report it with a profile; it does not block the work.

## Pruning (not part of the intent, recorded for later)

Pruning will save more than any tuning of the search itself.

- Fixed sink set across queries: compute once the bitmap of nodes that can reach any sink (one backward search on the reverse graph, 62.5 MB to keep). The forward search then refuses to expand anything outside it. In taint graphs this usually discards most of the graph, and it makes "no path exists" cheap to establish.
- One-off queries: search from both ends, alternating by a fixed rule such as "expand the side with fewer pending nodes, forward on ties", and stop when the two visited sets meet. It needs the reverse graph and more bookkeeping, so I'd only do it if you can't amortize the backward bitmap.

## Paths and storage

- Paths: scan the log backwards once with a wanted set, exactly as in the DFS case, since a parent's record always precedes its child's. The paths are valid but not shortest. `diff-query --strict` may differ from before. A test that fails only because another valid path was chosen is restated; if a nightly `unexpected_lines` check changes, ask me first.
- Storage: either format works, with a block being a row group in Parquet or an ID range in the memory-mapped Arrow file. Arrow is faster if the edges fit in page cache; Parquet is smaller if they don't. For now: the index writes `assign` grouped by function, with no format version bump since nothing relies on the order yet, so a later reader can load by block. The query still loads the whole index into memory, and a block is a function of the in-memory graph.