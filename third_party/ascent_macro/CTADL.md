# ascent_macro 0.8.0, patched for ctadl

This is `ascent_macro` 0.8.0 from crates.io (upstream commit
`0855bbf703bbe1c43c6445f7557ab072c6abce5b`), used through `[patch.crates-io]` in the
workspace `Cargo.toml`. It differs from the release only in `src/ascent_codegen.rs`, by the
change of https://github.com/s-arash/ascent/pull/88 ("Keep partial results on timeout"),
each hunk marked `// ctadl patch:`. `LICENSE` is upstream's (the crate ships none).
It lives outside `vendor/` because that is where `cargo vendor` writes, and a crate there
without `.cargo-checksum.json` breaks the build from vendored sources.

Stock 0.8.0's `run_timeout` returns from inside the running SCC when the time is up. Each SCC
first moves its relations out of the program struct into locals and moves them back only after
its loop, so that early return drops everything the running SCC derived. ctadl's fixpoint is
one looping SCC, so under the release a timed-out index holds none of `locals`, `assign_like`,
`edge_split` or the other stores of that SCC. With the change, a timeout folds the last delta
into the totals, moves every relation back into the struct and adds the SCC's time before it
returns `false`. A run with no timeout (`run()`, or `run_timeout(Duration::MAX)`) never takes
that branch.

Drop this directory and the `[patch.crates-io]` entry once an ascent release includes that
change.
