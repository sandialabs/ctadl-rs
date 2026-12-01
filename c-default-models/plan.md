# C imports get the native default models: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This orders the work of the spec, names the files each step
changes and the tests that prove it. R* and D* numbers are the spec's, and the spec wins where
the two disagree. Each phase builds, passes the gate named in it, and is one commit.

Code, comments and user-facing docs must not cite the spec's or this plan's numbers.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1 | the whole behavior change: selection, allocator gate, their tests |
| 2 | 2 | enforces the regression case, which passes only after 1 |
| 3 | 3 | docs and comments describe what 1 and 2 built |
| 4 | 4 | C finds allocators by name only (spec R2, D2 revised after 3) |

Phase 1 holds D1 and D2 together. With D1 alone a C import would load the `realloc` and
allocator rules over an empty `allocator` relation, which breaks R7 between two commits. The
predicate has one definition and both users land with it. Phase 2 is separate so the
regression delta (one XFAIL becomes a pass) is its own commit. Phases 2 and 3 edit disjoint
files and neither needs the other's code, but both gates rebuild and run the same `ctadl`
binary, so they run one after the other, not at once.

Test commands used throughout:

    cargo test -p ctadl-ascent
    cargo xtask regression --frontend c

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Record the outcomes R8 and the golden are measured against.

- `cargo xtask regression --frontend c`: capture the output to a file outside the repo. Keep
  the outcome of every `C:` case. Expected: `C:defaultmodels` and `C:example` are XFAIL, every
  other case passes.
- `cargo test -p ctadl-ascent`: capture the output to a file outside the repo. Expected: all
  pass.

**Gate.** Both commands exit 0. Nothing to commit.

## Phase 1: select by language, and gate the allocator relation the same way (R1 to R7, R10; D1, D2, D4)

Depends on: 0.

**What.** Adds the one predicate for a native-code import and uses it in the two places that
decide. Changes behavior: a C import now loads `native-index.ctadl` and gets `allocator` rows.
No frontend, IR or stored-import change (D3).

**Files.**
- `ctadl-ascent/src/models/mod.rs:159` — `default_portcullis_index` takes
  `Option<ArtifactLanguage>` beside the table. A native-code import selects index 1.
  Otherwise the existing match on `vmt.dispatch` decides, unchanged.
- `ctadl-ascent/src/models/mod.rs` — new `pub(crate) fn native_code(language:
  Option<ArtifactLanguage>, vmt: &VirtualMethodTable) -> bool`, the predicate of D1. New
  because nothing existing pairs language with dispatch. Its doc comment says why the language
  is consulted (C and flowy share a table) and that C stays `Dispatch::Unknown`.
- `ctadl-ascent/src/models/mod.rs:131`, `:150` — `default_portcullis_models` and
  `default_portcullis_model_file` take the language as their first parameter and pass it on.
- `ctadl-ascent/src/models/mod.rs:81` — `try_load_default_models` passes
  `index.scope.language` (`ctadl-ascent/src/models/match_index.rs:30`) with `index.vmt()`.
- `ctadl-ascent/src/models/mod.rs:63`–`:73` — rewrite the doc comment as D1 says: the table
  decides for every language but C; the language is consulted because C and flowy share a
  table. Fix the doc comments at `:128` and `:148` to match.
- `ctadl-ascent/src/cli/mod.rs:512` — pass `Some(import.language)`. The `no_default_models`
  branch above it is untouched (R6).
- `ctadl-ascent/src/models/portcullis/relations.rs:408` — the gate becomes
  `needs.allocator && native_code(index.scope.language, index.vmt())`. `allocator::find` is
  called as before. Drop the `Dispatch` import at `:31` if nothing else uses it.
- `ctadl-ascent/src/report/mod.rs:196` — not edited; it goes through
  `try_load_default_models`.

**Tests.** All in existing files. Reused helpers: `program`
(`ctadl-ascent/tests/integration/default_models.rs:114`), `function` (`:32`),
`unknown_program` (`:269`), `ImportScope::new` (`ctadl-ascent/src/models/spec.rs:257`),
`VirtualMethodTable::named_by_ir` (`ctadl-ir/src/cir/call.rs:674`), and in
`ctadl-ascent/tests/portcullis.rs` `native_program` (`:118`), `stripped_allocator` (`:2043`),
`skipped` (`:1875`).

- `default_models.rs:279`, *extends* `summarized`: add `summarized_in(program_info, scope)`;
  `summarized` calls it with `ImportScope::unknown()`. The other callers do not change.
- `default_models.rs`, *new* fixture `c_program()` beside `unknown_program`: a `named_by_ir`
  table over `strcpy`, `format`, the Java probe, `realloc`, `memcpy` and `__strcpy_chk`. New
  because `unknown_program` has no allocator and no underscore-prefixed name, and the golden
  pins what matches on it.
- `default_models.rs`, *new* test `c_import_loads_only_the_native_defaults`, the C sibling of
  the four per-language tests at `:291`–`:334`, which are one function per language. Under
  `ImportScope::new(ArtifactLanguage::C, "c")` it asserts:
  - `strcpy` is summarized; `format` and the Java probe are not (R1);
  - `realloc` has a propagation and is in `skip_analysis` (R2);
  - `memcpy` is in `skip_analysis` and has a propagation (R1);
  - `__strcpy_chk` is not summarized (R10).
- `default_models.rs:397`, *extends* `unknown_vmt_loads_no_defaults`: loop over
  `ImportScope::unknown()` and a flowy-language scope; both load nothing (R3).
- `default_models.rs:829`, *extends* `the_java_defaults_ask_for_the_dispatch_universe`: the
  closure takes the language; the existing rows pass `None`; add
  `(Some(ArtifactLanguage::C), c_program())`, which must not open the gate (D4).
- `portcullis.rs:1964`, *extends* `a_user_analyze_overrides_a_default_skip`: run its body for
  the native program under no scope, and for the same names under a `named_by_ir` table with
  a C scope. Same expected skips before and after the user's `analyze` (R1).
- `portcullis.rs:2157`, *extends* `the_defaults_skip_an_allocator_found_by_shape`: also run
  with `stripped_allocator()`'s table replaced by `named_by_ir` and a C scope. Same three
  by-shape skips (R2). `push_allocator_notes` (`ctadl-ascent/src/cli/mod.rs:351`) reports
  from the same rows, so CTADL0109 needs no test of its own.
- Existing, unchanged: `default_models.golden` (its fixtures are matched under no scope, so
  no section moves; do not bless it), the native, Lua, Java and CIL selection tests (R4),
  `json_error_handling.rs:326` and `languages/jni/tests.rs` (R5).
- R6 gets no new test: the flag is checked before selection at `cli/mod.rs:509` and that
  code is not edited.
- Regression: not run as a gate here. `C:defaultmodels` now passes but is still listed as a
  known failure until Phase 2.

**Cost.** For a C import that loads the defaults, `allocator::find` adds one linear pass over
the function bodies, as for pcode, and only when a loaded rule reads `allocator`. No new
relation is copied or kept.

**Gate.**

    cargo test -p ctadl-ascent

All pass, with `default_models.golden` unmodified (`git diff --stat` shows no golden).

**As built.**
- `default_models.rs` also gains `defaults_in(program_info, scope)`, which returns the whole
  match set; `summarized_in` is built on it. The C test needs it to read `skip_analysis`.
- `unknown_vmt_loads_no_defaults` also asserts `skip_analysis` is empty for both scopes.
- In `portcullis.rs` the C case of `a_user_analyze_overrides_a_default_skip` builds a fresh
  program with the names as written (`malloc`, `free`, `realloc`) under a `named_by_ir` table,
  via new fixtures `c_program(names)` and `c_scope()`. Swapping only the table on
  `native_program` would match nothing, since its IR names are pcode's
  (`<EXTERNAL>::malloc@…`). The by-shape test keeps its program and swaps only the table,
  since its `FUN_*` names are already plain. The analyze test also checks the skips before the
  user's `analyze`, so the C case proves the defaults loaded.
- The `try_load_default_models` doc names `native_code` in plain backticks, not as a link:
  `cargo doc` warns when a public item links to a private one.
- Mutation-checked: dropping the C clause from `native_code`, or reverting only the allocator
  gate to the table, fails the C test and both widened `portcullis.rs` tests; making flowy
  native code fails `unknown_vmt_loads_no_defaults`.

## Phase 2: enforce `C:defaultmodels` (R8, part of R9; D4, D5)

Depends on: 1.

**What.** Takes the case off the known-failure list and corrects the three texts that
explain why it was there. No engine change.

**Files.**
- `xtask/src/regression.rs:73`–`:83` — delete the `"C:defaultmodels"` entry and its comment.
  `"C:example"` stays.
- `nightly/README.md:295`–`:301` — remove the `C:defaultmodels` bullet. One case is still
  quarantined, `C:example`; put its bullet there, with the reason from the comment at
  `xtask/src/regression.rs:84`. The README never listed it.
- `nightly/tests/c/defaultmodels.c:1`–`:8` — the header says the chain exists only "for a
  Native import". Say a pcode or C import. The pcode twin reads this same file and both
  configs name lines 35, 37 and 38 (`nightly/tests/c/defaultmodels-query.json`), so the edit
  must keep the file at 45 lines and move no code line.

**Tests.**
- Regression: `C:defaultmodels` passes and is enforced. Every other `C:` case has its Phase 0
  outcome; `C:example` is still XFAIL.

**Gate.**

    cargo xtask regression --frontend c
    wc -l nightly/tests/c/defaultmodels.c    # 45
    cargo test -p xtask

Diff the per-case outcomes against Phase 0: the only change is `C:defaultmodels`.

## Phase 3: docs and comments (R9, R10; D3, D5)

Depends on: 1. Runs after 2 only so the two gates do not rebuild the binary under each other.

**What.** Text only. No rule is added to `native-index.ctadl` and no code changes.

**Files.**
- `docs/portcullis.md:191` — the defaults table row reads `pcode, c`. At `:412`, say that
  "native code" is a pcode or C import.
- `docs/deprecated-json-model-generators.md:87` — same row. At `:82`, "chosen by the
  frontend's method table" becomes "chosen by the frontend".
- `ctadl-ascent/src/models/defaults/native-index.ctadl:1` — the header names C imports beside
  `VirtualMethodTable::Native`.
- `ctadl-ascent/src/models/defaults/native-index.ctadl:13`–`:28` — the SYMBOL ALIASES note
  gains the sentence of D5: the stripped spellings are pcode's, a C import matches by the
  name in its source, and the allocator finder strips underscores for both.
- `ctadl-ascent/src/codegen/flowy.rs:302` — the comment says a flowy import gets no defaults
  because of its table. Say it is the language that keeps flowy from the defaults a C import
  with the same table gets.
- `ctadl-ascent/src/models/portcullis/relations.rs:207`, `:258` and
  `ctadl-ascent/src/models/portcullis/allocator.rs:8`, `:167` — "native programs only"
  becomes pcode and C imports.
- `ctadl-ascent/tests/integration/default_models.rs:1`–`:2`, `:268` — the module doc says the
  VMT dispatch picks the file; add the language. `unknown_program`'s comment says "Flowy";
  say it is a table with no dispatch and no language.

**Tests.**
- Existing, unchanged: `the_defaults_match_their_golden` and
  `every_shipped_default_file_parses` prove the edited `.ctadl` still parses and matches the
  same rows.

**Gate.**

    cargo test -p ctadl-ascent
    grep -rn "pcode today\|only a Native" ctadl-ascent/src/models docs nightly/README.md

The grep finds nothing. Read the diff for any citation of the spec's or this plan's numbers.

**As built.**
- Two more comments in `allocator.rs` were stale and are fixed. The doc on `NAMED` now says
  `find` strips leading underscores from every name it looks up, not only that the pcode
  frontend strips them. The comment on own stores in `measure` said, for a while, that in a C
  import a leading offset is a constant index into a global it does not identify; that
  finding led to Phase 4, which dropped the sentence again.
- The `allocator` bullet in `docs/portcullis.md` was reflowed after its edit.

## Phase 4: C finds allocators by name only (R2; D2)

Depends on: 3.

**What.** The by-shape search keys a global store by its leading offset. In pcode that is an
address in the one memory global; in C it is a constant index into a global the key does not
name, so unrelated arrays merge. C source names its allocator, so a C import is searched by
name only. A pcode import is searched by name and by shape, as before.

**Files.**
- `ctadl-ascent/src/models/portcullis/allocator.rs:170` — `find` takes whether to search by
  shape; without it, it returns the by-name rows and does not measure bodies. The module doc
  says by shape is for pcode only. The comment in `measure` on own stores goes back to
  describing pcode alone.
- `ctadl-ascent/src/models/portcullis/relations.rs:409` — passes
  `matches!(index.vmt().dispatch, Dispatch::Native)`. If the lowered bodies are built only for
  the by-shape search, skip building them for a C import. Comments at `:207`, `:258` say the
  by-shape pass is pcode's.
- `docs/portcullis.md:412` — the `"shape"` bullet says it is for pcode imports.

**Tests.**
- `portcullis.rs`, *changes* the C case of `the_defaults_skip_an_allocator_found_by_shape`: the
  same stripped program under a `named_by_ir` table and a C scope gets no by-shape rows and no
  by-shape skips. The pcode case is unchanged.
- `default_models.rs`, the C test still sees `realloc` skipped and propagated (by name).
- `a_user_analyze_overrides_a_default_skip`, C case, unchanged (its allocators are named).

**Gate.**

    cargo test -p ctadl-ascent
    cargo xtask regression --frontend c

The regression outcomes equal Phase 2's.

**As built.**
- `find`'s switch is named `search_shape`; `by_shape` is the function it calls.
- The lowered bodies are still built for a C import: the `fun` table's arity and has-code,
  `scan_bodies` and the `local` table read them. Only the by-shape measuring is skipped.
- The C case is its own test, `a_c_import_finds_no_allocator_by_shape`, rather than a second
  iteration of `the_defaults_skip_an_allocator_found_by_shape`, which is pcode-only again. It
  uses a new helper `allocators_in(scope, …)`; `allocators` calls it with no scope.
- The `allocators` field doc in `relations.rs` ("pcode and C imports only") stays: it is true
  of the relation as a whole.
- Mutation-checked: forcing the shape search on for C fails the new test.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `ctadl-ascent/src/models/mod.rs` | predicate, language parameter, doc comments | 1 |
| `ctadl-ascent/src/cli/mod.rs` | pass the import's language | 1 |
| `ctadl-ascent/src/models/portcullis/relations.rs` | allocator gate; comments; shape gate | 1, 3, 4 |
| `ctadl-ascent/tests/integration/default_models.rs` | C fixture and test, widened tests; comments | 1, 3 |
| `ctadl-ascent/tests/portcullis.rs` | two tests widened to a C import; C gets no shape rows | 1, 4 |
| `xtask/src/regression.rs` | drop the known failure | 2 |
| `nightly/README.md` | quarantine list | 2 |
| `nightly/tests/c/defaultmodels.c` | header comment, line count kept | 2 |
| `docs/portcullis.md` | defaults table, `allocator`; shape is pcode's | 3, 4 |
| `docs/deprecated-json-model-generators.md` | defaults table | 3 |
| `ctadl-ascent/src/models/defaults/native-index.ctadl` | header and SYMBOL ALIASES comments | 3 |
| `ctadl-ascent/src/models/portcullis/allocator.rs` | comments; `find` takes the shape switch | 3, 4 |
| `ctadl-ascent/src/codegen/flowy.rs` | comment | 3 |

Not touched: `frontends/ctadl-c/src/lib.rs:1081` (still `named_by_ir`),
`ctadl-ascent/src/languages/jni.rs:711`, `ctadl-ascent/src/codegen/mod.rs:1405`,
`ctadl-ascent/src/report/mod.rs:196`, `ctadl-ascent/tests/integration/default_models.golden`,
`docs/spec.md`.

## Acceptance

- `cargo test` passes for the workspace.
- `cargo xtask regression --frontend c` passes; against Phase 0 the only changed outcome is
  `C:defaultmodels`, now a pass.
- `grep -n "C:defaultmodels" xtask/src/regression.rs nightly/README.md` finds nothing.
- `grep -rn "Dispatch::Native" --include='*.rs' .` lists the same code sites as before plus
  `native_code`; `relations.rs` keeps one, now gating only the by-shape search (R5).
- `git diff main -- frontends/ ctadl-ir/` is empty.

## Deferred

- A `c` fixture in `default_models.golden`. Its fixtures are matched under no scope today;
  giving them one is a change to a shared fixture.
