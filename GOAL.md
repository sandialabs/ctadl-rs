<!-- DO-NOT-MERGE: tracks work in this worktree; moves to the design branch before merging to main. -->

# Goal

- [x] Multiple-return handling in flowy: `x.f, _, y = f(a);`, `return a, b;`, and `return(j)` in
      summaries.
- [ ] Variable/constant indexing in flowy.
- [x] A `path_set` bound for the reference interpreter (`semantics::Config`): when set, labels
      are kept only at those paths, plus the always-allowed empty path and `#value`.
- [x] A `ctadl-flowy` example, `semantics`, that runs the reference interpreter on a flowy file
      and prints what it observes.
- [x] Check `summaries` clauses on the reference interpreter: a `Formal` label seeded at each
      flow's source formal path, in the function's root instance, flows into and out of callees
      as normal; the flow holds when it reaches the destination path. Deep flows and globals
      are not checked.
  - [ ] Globals: check every `summaries` clause with a global at either end (global <-> param,
        and `return <- global`), seeding or reading the global's one shared cell. Today 8 are
        skipped, all in `ctadl-ascent/tests/tnt/`: `engine_globals_*` (7) and `globals1` (1).
- [x] A VS Code extension for Flowy (`frontends/ctadl-flowy/vscode-flowy`), tested in a real
      VS Code in the Linux VM; the tree-sitter grammar and Zed extension are deleted.
