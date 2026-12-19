<!-- DO-NOT-MERGE: tracks work in this worktree; moves to the design branch before merging to main. -->

# Goal

- [ ] Multiple-return handling in flowy.
- [ ] Variable/constant indexing in flowy.
- [x] A `path_set` bound for the reference interpreter (`semantics::Config`): when set, labels
      are kept only at those paths, plus the always-allowed empty path and `#value`.
- [x] A `ctadl-flowy` example, `semantics`, that runs the reference interpreter on a flowy file
      and prints what it observes.
