<!-- DO-NOT-MERGE: tracks work in this worktree; moves to the design branch before merging to main. -->

# Goal

Add multiple-return handling and variable/constant indexing to flowy.

The reference interpreter has a `path_set` bound (`semantics::Config`): when set, labels are kept
only at those paths, plus the always-allowed empty path and `#value`.
