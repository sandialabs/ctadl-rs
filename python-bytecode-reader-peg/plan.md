# Python bytecode reader on peg: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This plans the port of
`readers/python-bytecode-reader`'s parser from pest to peg, with the format
co-designed with the Python printer. R*/D* numbers are the spec's; where this
plan and the spec disagree, the spec wins unless the disagreement is listed
under "Corrections to the spec". Each phase builds, passes the gate named in
it, and is one commit.

Paths are under `readers/python-bytecode-reader/` unless they say otherwise.
Line citations are at the branch's base, `029f3efc5`.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree, on a quiet machine |
| 1 | 1 | red: every new and rewritten test, plus the two stubs they need |
| 2 | 2 | green for Phase 1's printer tests; owns `collect.py` before Phase 3 |
| 3 | 3, 4 | 3 is the format switch (green for Phase 1's reader tests); 4 is `FORMAT.md`; disjoint files |
| 4 | 5 | acceptance: everything measured against Phase 0 |

The format switch has to be one commit: the printer and the reader ship
together (`src/serialize.rs:38-60` embeds the printer), so a printer that
writes version 2 with a reader that reads version 1, or the reverse, fails
every import and the differential and frontend tests. So Phase 3 holds the
grammar, the error type, the version bump on both sides, the dependency
change, the regenerated golden pair and the header bump in the frontend's
texts. Everything that can come out of it does: the tests (Phase 1, red), the
printer's nesting bound (Phase 2, which changes no output a real program
produces), and `FORMAT.md` (Phase 4). Phase 2 runs before Phase 3 because
both edit `python/bytecode_text/collect.py`; Phase 2 owns the file in wave 2,
and Phase 3 changes only its `FORMAT_VERSION` line. Phase 4 touches only
`FORMAT.md`, so it runs beside Phase 3.

Phase 0 runs alone so that its timings are not taken under other builds.

Test commands used throughout (each under `direnv exec .`):

    cargo test -p python-bytecode-reader
    cargo test -p ctadl-python
    cargo clippy -p python-bytecode-reader -p ctadl-python -- -Dwarnings
    cargo fmt --all -- --check
    cargo xtask regression --frontend python

`cargo xtask regression` keeps every case's scratch directory under the run
root it prints (`Scratch root: ...`, `xtask/src/regression.rs:345`); each
Python case writes its SARIF to `<root>/<case>/<stem>_output.sarif` and its
store under `<root>/<case>/state` (`xtask/src/regression.rs:2123-2124`, `:2167`).
It runs every case once per Python interpreter on `PATH`
(`xtask/src/discovery.rs:512-557`), so Phase 0 and Phase 5 must run in the
same shell environment.

Measurements write only outside the repo, to a directory under `$TMPDIR` that
the phase names in its report.

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Record, on the branch's base commit in a separate worktree, every
output the spec requires to be unchanged (R1-R3, R17, R21), and check that
each is deterministic, so Phase 5 can compare. No commit to the branch; the
report lists where the outputs are.

**Inputs.**
- Regression: the Python cases under `nightly/tests/python/` (52 entries:
  `.py` files and the package directories `moduleglobal/`, `relimport/`,
  `staticmethodcall/`).
- ct-bench: the six entries of ct-bench's `bench/suites/python.json` (dsvw,
  vulpy-bad, vulpy-good, dvpwa, pygoat, ctfd), each imported from
  `<path>/<import>` with `PYTHON` set to CPython 3.12, as ct-bench's runner
  does (`bench/ctbench/suites.py:155-164` in ct-bench): `ctadl --store <s>
  import -l python -n python <path>/<import>`. Their source trees come from
  ct-bench's `suites/fetch_sources.py`.
- The file lists: every `.py`/`.pyc` under each regression case and under
  each ct-bench import path, found the way the frontend finds them
  (recursive, symlinks not followed; `frontends/ctadl-python/src/lib.rs:128-155`).

**Steps.**
1. Build `ctadl` (release) and `xtask` in the base worktree.
2. Oracle dumps (R3, R21): for every file in both lists, run the printer
   directly, `PYTHONPATH=<base>/readers/python-bytecode-reader/python
   <python> -m bytecode_text --format json <file>`, with the interpreter the
   import would use (each regression interpreter for the regression files;
   3.12 for ct-bench). Keep stdout, and the exit code and stderr of every file
   that fails (a file CPython cannot compile, or a nesting `RecursionError`).
3. Regression: `cargo xtask regression --frontend python`, twice. Keep both
   run roots. Record pass/fail/skip counts, each case's SARIF and each case's
   `ir-program.bitcode` (`find <root> -name ir-program.bitcode`).
4. ct-bench: import each of the six benches into its own store, twice. Keep
   each `<store>/imports/python/ir-program.bitcode` and its byte size.
5. Determinism: compare run 1 with run 2 for steps 3 and 4. SARIFs are
   compared after replacing each run's scratch root with a fixed string. Any
   difference that remains is recorded, with its cause, as noise Phase 5 must
   allow for; nothing else may differ in Phase 5.
6. Performance (R17), on the ct-bench input with the largest total stable
   text (expected: ctfd):
   - Import: `ctadl import` of it, at least twice, wall time and peak
     physical footprint, measured with the `measure-process-memory` skill and
     run under the `memory-guard` skill.
   - Parse alone: dump the stable text of each of its files (the printer with
     `--format stable`) and run a throwaway release example,
     `examples/parse_files.rs`, that reads each file named on its command line
     and times `python_bytecode_reader::parse` alone, printing the total. It
     uses only `parse`, so the same source builds on both trees. It is never
     committed; keep its source with the outputs for Phase 5. At least two
     runs; peak footprint measured the same way.
   - Report the 100x memory budget for each peak: IR bytes (the bench's
     `ir-program.bitcode`), budget, peak, peak / budget.

**Gate.** Every output above exists; the determinism check is reported.

## Phase 1: tests for the new format and the nesting bound (R5-R13, R18-R20)

Depends on: nothing.
Kind: red for Phase 2 (printer tests) and Phase 3 (reader tests).

**What.** Write every test the spec pins down, in the new format, and the two
stubs they need to compile. No behavior changes: the stubs are never
constructed or read by the current code. Each new or rewritten test that
cannot pass on the pest reader or today's printer is marked
`#[ignore = "red: phase 2"]` or `#[ignore = "red: phase 3"]`. Rewriting the
existing reader tests to the new format makes them red too, so they are
ignored for one wave; the golden, differential and frontend tests keep the
reader covered meanwhile.

**Files.**
- `src/error.rs:14-23` — stub: add `ParseError::Syntax { expected: String,
  line: usize, col: usize }`, displayed `{line}:{col}: expected {expected}`
  (R11). Nothing constructs it yet.
- `src/extract.rs:14` — stub: add `pub const MAX_NESTING: usize = 1000;`
  beside `SUPPORTED_FORMAT_VERSION`, with a doc comment saying the printer
  never writes a text nested deeper. `src/lib.rs:28` re-exports it (R15).
  Phase 3 moves it to `src/parse.rs`.
- `tests/extraction.rs` — the reader tests (below). Adds one helper, `fn
  code_object(fields: &[(&str, &str)], children: &str) -> String`, with a
  sibling `fn instruction(fields: &[(&str, &str)]) -> String`: each writes
  its ten fields in D1's order, taking a field's value from `fields` when it
  is named there and otherwise the value matching `CodeObject::default()`
  (`src/model.rs:22`) or an all-`none`/zero instruction. New, because R6
  makes every text carry every field, and no helper writes texts from field
  values; `tests/property.rs`'s printer writes from a model, in another test
  crate, and these tests are about fixed texts.
- `tests/property.rs` — the test-only printer to the new format (below).
- `tests/differential.rs` — the printer's nesting tests and an opt-in
  whole-directory comparison (below).

**Tests.**
- Rewritten, red for Phase 3, `tests/extraction.rs`; assertions unchanged
  except `format_version`, which is 2 (R18):
  - `parses_minimal` (`EMPTY`, `:9-12`): `code_object { }` becomes a full
    record of defaults via the helper; still asserts
    `CodeObject::default()`.
  - `parses_all_code_object_fields` (`:23`): header 2 only; its record is
    already complete and in order.
  - `parses_full_instruction` (`:63`), `optional_none_values` (`:103`),
    `nested_code_objects` (`:172`), `comments_are_ignored` (`:196`),
    `escaped_strings_and_unicode` (`:135`): records completed with the
    helper.
  - `negative_offsets_and_bytes_other_consts` (`:150`): records completed;
    the raw NUL (`:163`) is written `\u0000`; still asserts
    `Bytes("\u{0}\u{ff}")` (R7, R18).
  - `rejects_opcode_overflow` (`:219`), `rejects_code_ref_overflow`
    (`:233`): full records; the first also asserts the location, the
    integer's first character (R12).
  - `rejects_unsupported_version` (`:210`) *extends*: parses a version-1 text
    in the old format (`bytecode_format 1\ncode_object { }`) and asserts
    `Extract` with `unsupported bytecode_format version` at 1:17, the version
    number (R8); a second case, `bytecode_format 3` followed by a malformed
    body, asserts the same error (R19).
  - `syntax_errors_are_pest` (`:263`) becomes `syntax_errors_are_located`,
    *extends* into a table of `(text, line, col, expected-substring)` rows,
    each asserting `ParseError::Syntax` at that place (R11, R19):
    `flags1` and `bool booltrue` (R5); a missing, a repeated and a misplaced
    field, each naming the field expected (R6); a raw U+0001 and a raw
    newline inside a string (R7); a lone `\r` between tokens (R13); and
    today's `code_object { name }`.
- Changed, not red: `malformed_inputs_never_panic` (`:241`): headers become
  2. It passes on either reader, since every case is an error.
- New, red for Phase 3, `tests/extraction.rs`:
  - `first_error_in_text_wins` (R12): one text with a bad surrogate pair in
    a string on line 4 and an `i64` overflow on line 9 reports the
    surrogate error at its opening quote; the same text with a syntax error
    added after both reports `Syntax`; the same text with header
    `bytecode_format 7` reports the version error. New: no existing test
    has two errors in one text.
  - `parses_at_max_nesting` (R10, R20): builds with the helper a text nested
    exactly `MAX_NESTING` deep, parses it on a thread spawned with a 16 MiB
    stack, and asserts the model's depth is `MAX_NESTING`. New: no existing
    test runs on a sized stack; `nested_code_objects` stays the small
    fixed case.
- Rewritten, red for Phase 3, `tests/property.rs`: `esc` (`:14-26`) writes
  `\n`, `\t` and the other U+0000-U+001F characters as escapes (R7);
  `ser_file` writes what `bytecode_file()` (`:270-275`) now generates,
  `format_version: 2`. `round_trip` (`:281`) is marked red.
- New, red for Phase 2, `tests/differential.rs`:
  `printer_bounds_nesting` (R9, R20): writes `f = ` followed by
  `lambda: ` repeated `MAX_NESTING` times and `0` (the module is depth 1, so
  the deepest lambda is `MAX_NESTING + 1`) and asserts `run_serializer`
  returns `SerializeError::Python` whose stderr contains `code objects nest
  deeper than 1000` (built from `MAX_NESTING`, which ties the two sides).
  It also writes `MAX_NESTING - 1` lambdas and asserts the stable text
  prints and parses (on a 16 MiB thread) to a model `MAX_NESTING` deep, R1's
  exception and R20's boundary case (the text is about 70 MB; the test takes
  seconds). Self-skips on `SerializeError::NoInterpreter` like
  `check_source` (`:27-58`). New: no existing test drives the printer to a
  limit.
- New, not red, `tests/differential.rs`: `differential_files`, ignored unless
  run by name (`#[ignore = "opt-in: set PYBC_DIFFERENTIAL_FILES"]`): reads a
  file listing source paths from `PYBC_DIFFERENTIAL_FILES` and runs
  `check_source` on each, skipping and counting files that fail with
  `SerializeError::Compile` and printing the skipped list. It needs
  `check_source` to report a compile failure instead of panicking
  (`:31`); `differential_round_trip` keeps its behavior. New: the existing
  tests run fixed snippets only, and R21 asks for the comparison on every
  regression and ct-bench file; Phase 5 runs it.
- Existing, still passing: `tests/golden.rs`, the rest of
  `tests/differential.rs`, `frontends/ctadl-python`'s tests.

**Gate.**
- `cargo test -p python-bytecode-reader`, `cargo test -p ctadl-python`,
  clippy and fmt pass.
- Each red test, run alone (`cargo test -p python-bytecode-reader --
  --ignored <name>`), fails for its stated reason, and the phase reports
  each failure: the reader tests fail because the pest reader rejects
  version 2 or the new rules (an `unwrap` on `ParseError::Pest` or
  `Extract`, or an assertion expecting `Syntax`); `printer_bounds_nesting`
  fails on its stderr assertion (today's printer stops with a
  `RecursionError` at about depth 988, so the depth-`MAX_NESTING + 1` case
  gets the wrong message); `round_trip` fails on the version.
  None fails to compile, and none passes.

## Phase 2: the printer bounds nesting (R1, R9, R16, D2)

Depends on: 1.
Kind: green for Phase 1 (`printer_bounds_nesting`).

**What.** The printer raises Python's recursion limit and refuses a program
nested deeper than `MAX_NESTING`, with R9's message (D2). No program that
prints today prints differently: the JSON oracle and the stable text of every
program that prints today are unchanged. Programs nested about 988-1000 deep,
which fail with `RecursionError` today, now print (R1's exception). The
version stays 1 (Phase 3 bumps it).

**Files.**
- `python/bytecode_text/collect.py:16` — add `MAX_NESTING = 1000` beside
  `FORMAT_VERSION`.
- `python/bytecode_text/collect.py:19-37` — `collect_file` calls
  `_collect_code(top_code, counter, code_ids, 1)`; `_collect_code` takes the
  depth of the code object it collects and raises `NestingTooDeep` (a new
  exception class in `collect.py`) before recursing into a code object that
  would be deeper than `MAX_NESTING`.
- `python/bytecode_text/__main__.py:84-92` — catch `NestingTooDeep` and
  print `error: <path>: code objects nest deeper than 1000` to stderr, exit
  1. Before collecting, `main` raises the recursion limit with
  `sys.setrecursionlimit(max(sys.getrecursionlimit(), MAX_NESTING + 100))`
  (D2), so the check fires before a `RecursionError` on every supported
  interpreter (measured in planning: the stable printer needs depth + 13
  frames on CPython 3.11-3.14). It never lowers a higher limit.
- `python/bytecode_text/__init__.py:13` — import `FORMAT_VERSION` (and
  `MAX_NESTING`) from `collect` instead of defining it again (D2).
- `python/bytecode_text/collect.py:5`, `:33`,
  `python/bytecode_text/normalize.py:111` — `code #N` becomes `code N` (R16).
- The phase does not change any test. If `printer_bounds_nesting` is wrong,
  it stops and reports.

**Tests.**
- Red, from Phase 1: `printer_bounds_nesting` — remove the marker; must
  pass unchanged.
- Existing, still passing: all of `tests/differential.rs` (the oracle
  matches the text on every snippet).
- Regression: the JSON oracle of every regression file, dumped as in Phase
  0 step 2 with this tree's printer, is byte-identical to Phase 0's.
- Cost of the raised limit (checked in planning): it changes no asymptotics;
  a text is still bounded by `MAX_NESTING` (about 70 MB at the bound, from
  generated code only). Downstream, the frontend's recursion over nested
  code objects (`frontends/ctadl-python/src/lib.rs:520`, `:2891`) already
  sees depth 987 today, so depth 1000 on the 16 MiB import stack
  (`ctadl-frontends/src/budget.rs:60`) adds nothing to measure.

**Gate.** `cargo test -p python-bytecode-reader` (with the marker gone),
clippy and fmt; the oracle comparison above; `grep -rn 'red: phase 2'
readers/` prints nothing.

## Phase 3: the peg reader and format version 2 (R1-R8, R10-R15, D1, D3-D6)

Depends on: 1, 2.
Kind: green for Phase 1 (every `red: phase 3` test).

**What.** Replace the pest grammar and the extraction pass with one peg
grammar whose actions build the model, switch the error type, and bump the
format version on both sides, in one commit. The model of every program is
unchanged except `format_version` (R1); IR and SARIFs are unchanged (R2).

**Files.**
- `Cargo.toml:7-8` — drop `pest` and `pest_derive`; add `peg = "0.8"`, as
  `ctadl-ascent/Cargo.toml:59` and `frontends/ctadl-flowy/Cargo.toml:13`
  have it. `Cargo.lock` loses `pest`, `pest_derive`, `pest_generator`,
  `pest_meta` and `pest_stack_guard` (`Cargo.lock:3548-3598`), and any crate only they pulled in (R14).
- `src/parse.rs` — rewritten (D3): the module doc as flowy's
  (`frontends/ctadl-flowy/src/parse.rs:1-5`); `peg::parser!` with `grammar
  bytecode(errors: &RefCell<Vec<(usize, String)>>) for str`, the side
  channel as portcullis passes `overflows`
  (`ctadl-ascent/src/models/portcullis/parse.rs:187-191`); `rule kw(k)` as
  flowy's (`frontends/ctadl-flowy/src/parse.rs:263-267`) and `quiet!` plus
  `expected!` on lexical rules as flowy's `ident` and `int` (`:269-279`);
  `pub fn parse` with D5's three steps; `SUPPORTED_FORMAT_VERSION = 2`
  (moved from `src/extract.rs:14`, R8); `MAX_NESTING` (moved from Phase 1's
  stub); `decode_json_escapes` and `read_hex4` moved unchanged from
  `src/extract.rs:246-305`. Error messages keep today's text:
  `invalid integer `{s}`: {e}` and `invalid u32 `{s}`: {e}`
  (`src/extract.rs:222-232`), the version message (`src/extract.rs:45-52`)
  and `decode_json_escapes`'s. `parse`'s doc comment states the nesting
  precondition (R10).
  - Keep the recursive path thin: `code_object` parses its ten fields
    through a non-recursive helper rule that returns them, so each nesting
    level costs one small frame of the rule that recurses (D4).
  - Convert an offset to a line and column only for the one error reported:
    peg's `position_repr` counts from the start of the input
    (peg-runtime 0.8.6 `str.rs:38-46`), so calling it per pushed error
    would be quadratic in a text with many.
  - `value` may read its tag word once and dispatch on it rather than try
    eight `kw()`s; either is linear.
- `src/extract.rs`, `src/grammar.pest` — deleted (R14).
- `src/error.rs:3-38` — drop `use crate::parse::Rule`, `ParseError::Pest`
  and `ParseError::extract`; the doc comment (`:7-12`) describes `Syntax` and
  `Extract` as D5 does and names peg (R16). `ParseError` names no peg type
  (R11).
- `src/lib.rs:7`, `:21-28` — the doc says a peg grammar (R16); drop `pub mod
  extract`; re-export `parse`, `SUPPORTED_FORMAT_VERSION` and `MAX_NESTING`
  from `parse`, which stays private (R15).
- `python/bytecode_text/collect.py:16` — `FORMAT_VERSION = 2` (R8). Nothing
  else in the printer changes.
- `tests/fixtures/stable/taint.pybc`, `tests/fixtures/expected/taint.json`
  — regenerated by the printer with CPython 3.13 (the version that wrote
  them: their opcodes include `TO_BOOL` and `RETURN_CONST`), run from
  `readers/` so the recorded filename stays
  `python-bytecode-reader/python/examples/taint.py`:
  `PYTHONPATH=python-bytecode-reader/python python3.13 -m bytecode_text
  [--format json] python-bytecode-reader/python/examples/taint.py`. The diff
  against the old files must be the header line and `format_version` alone
  (R18); if anything else changes, stop and report.
- `frontends/ctadl-python/src/lib.rs:3171`, `:3309`, `:3346`, `:3520`,
  `:3617` — `bytecode_format 1` becomes `bytecode_format 2`. These texts
  already write every field in order; nothing else in them changes.
- Code, doc comments and `FORMAT.md` never cite the spec's or this plan's
  numbers.
- Apart from removing the red markers, the fixture pair and the five headers
  above, the phase changes no test. If a red test is wrong, it stops and
  reports; the controller diffs `tests/` against Phase 1's commit.

**Tests.**
- Red, from Phase 1: every `red: phase 3` test in `tests/extraction.rs` and
  `round_trip` in `tests/property.rs` — remove the markers; must pass
  unchanged.
- Existing, still passing: `tests/golden.rs` (on the regenerated pair),
  `tests/differential.rs`, `malformed_inputs_never_panic`, `cargo test -p
  ctadl-python`.
- Stack per nesting level (D4): with a throwaway, uncommitted variant of
  `parses_at_max_nesting` that takes the stack size from the environment,
  find the smallest stack that parses a `MAX_NESTING`-deep text, in the dev
  and release profiles, and report bytes per level and the margin under
  16 MiB. If the dev profile does not fit in 16 MiB, stop and report.
- Regression: `cargo xtask regression --frontend python` passes with the
  same counts as Phase 0. Phase 5 does the byte comparisons.

**Gate.**
- `cargo test -p python-bytecode-reader`, `cargo test -p ctadl-python`,
  clippy and fmt pass; `cargo build -p ctadl-import --features python` and
  `cargo build --bin ctadl` build.
- `cargo xtask regression --frontend python` passes.
- `grep -rn 'red: phase 3' readers/ frontends/` and `grep -rn 'todo!'
  readers/python-bytecode-reader/src` print nothing.
- `grep -nw 'pest' Cargo.lock readers/python-bytecode-reader/Cargo.toml
  readers/python-bytecode-reader/src` prints nothing.

## Phase 4: FORMAT.md describes the new format (R4, R10, R16)

Depends on: 2 (the printer's bound and message, as built).

**What.** Rewrite `FORMAT.md` for format version 2. Docs only.

**Files.**
- `FORMAT.md` — rewritten from D1: the shape (D1's sketch, header
  `bytecode_format 2`); fields in a fixed order, each exactly once, no
  defaults (R6); keywords are whole words (R5); tokens, whitespace (space,
  tab, `\n`, `\r\n`) and `#` comments, which the printer never writes; JSON
  strings with no raw control characters (R7); values, lists and
  code-object ids as `FORMAT.md:68-80` says today; the nesting bound,
  `MAX_NESTING` = 1000, refused by the printer and assumed, not checked, by
  the reader (R9, R10); versioning: version 2 only, no compatibility with
  version 1 in either direction (R4, R8). The pest-specific sections
  (`:6-11`, `:82-86`) go. It cites no spec or plan numbers.

**Tests.** None.

**Gate.** `grep -nw 'pest' readers/python-bytecode-reader/FORMAT.md`
prints nothing; every rule in D1 appears.

## Phase 5: acceptance (R1-R3, R14, R17, R21)

Depends on: 0, 3, 4.

**What.** Show the whole spec holds, measured against Phase 0, in the same
environment Phase 0 used. No code change; the report lists the outputs.

**Steps.**
1. `scripts/check-all.sh` (or `nix run .#check-all`) passes.
2. Regression (R2): `cargo xtask regression --frontend python`; the same
   pass/fail/skip counts as Phase 0; every case's `ir-program.bitcode`
   byte-identical to Phase 0's; every SARIF identical after the same
   scratch-root substitution, allowing only the noise Phase 0 recorded.
3. ct-bench (R2): import the six benches as in Phase 0; every
   `ir-program.bitcode` byte-identical.
4. Oracle (R3): the JSON dumps of every file in both lists, as in Phase 0
   step 2, identical to Phase 0's once `format_version` is set aside; the
   same files fail, with the same exit codes.
5. Model equality (R1, R21): `differential_files` with
   `PYBC_DIFFERENTIAL_FILES` listing every regression file (once per
   regression interpreter, `PYTHON` set to it) and every ct-bench file
   (`PYTHON` 3.12) passes; its skipped list equals the files Phase 0 saw
   fail to compile.
6. Performance (R17): Phase 0 step 6 again on the same input, with the same
   throwaway `examples/parse_files.rs` on this tree's texts: parse time and
   import time no greater than Phase 0's beyond the spread of its runs; peak
   footprint no greater. Report each with the 100x budget line.
7. Greps (R14, R16): no `pest` in `Cargo.lock`; no `src/extract.rs`,
   `src/grammar.pest`, `python_bytecode_reader::extract` or
   `ParseError::Pest` anywhere; no `code #` in `python/bytecode_text/`;
   `bytecode_format 1` only in `rejects_unsupported_version`.

**Gate.** Every step passes; any difference is reported with its cause.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `readers/python-bytecode-reader/src/error.rs` | `Syntax` stub; then `Pest`, `extract` removed, docs | 1, 3 |
| `readers/python-bytecode-reader/src/extract.rs` | `MAX_NESTING` stub; then deleted | 1, 3 |
| `readers/python-bytecode-reader/src/lib.rs` | re-export `MAX_NESTING`; then module list, docs | 1, 3 |
| `readers/python-bytecode-reader/tests/extraction.rs` | rewritten and new tests, helper | 1 (3 removes markers) |
| `readers/python-bytecode-reader/tests/property.rs` | printer to the new format | 1 (3 removes marker) |
| `readers/python-bytecode-reader/tests/differential.rs` | `printer_bounds_nesting`, `differential_files` | 1 (2 removes marker) |
| `readers/python-bytecode-reader/python/bytecode_text/collect.py` | `MAX_NESTING`, depth check, docstrings; then version 2 | 2, 3 |
| `readers/python-bytecode-reader/python/bytecode_text/__main__.py` | nesting error report, recursion limit | 2 |
| `readers/python-bytecode-reader/python/bytecode_text/__init__.py` | one `FORMAT_VERSION` definition | 2 |
| `readers/python-bytecode-reader/python/bytecode_text/normalize.py` | docstring `code N` | 2 |
| `readers/python-bytecode-reader/Cargo.toml`, `Cargo.lock` | pest out, peg in | 3 |
| `readers/python-bytecode-reader/src/parse.rs` | the peg grammar and `parse` | 3 |
| `readers/python-bytecode-reader/src/grammar.pest` | deleted | 3 |
| `readers/python-bytecode-reader/tests/fixtures/stable/taint.pybc`, `tests/fixtures/expected/taint.json` | regenerated, version 2 | 3 |
| `frontends/ctadl-python/src/lib.rs` | five test headers to version 2 | 3 |
| `readers/python-bytecode-reader/FORMAT.md` | rewritten | 4 |

Not touched: `src/model.rs` (the model keeps its shape), `src/serialize.rs`
(it embeds the same six Python files), `python/bytecode_text/serialize.py`
and `model.py` (the printer already writes D1's order and every field), the
frontend's lowering code, `ctadl-import/src/error.rs` (its `{0}` now shows a
location), `docs/frontends.md`, `tests/golden.rs`.

## Acceptance

Phase 5. In short: `check-all` passes; the Python regression's IR and SARIFs
and the ct-bench Python suite's IR are byte-identical to Phase 0's; the JSON
oracle is identical but for `format_version` on every regression and
ct-bench file; the parse of every such file equals its oracle; parse and
import time and peak memory on the largest input are no worse; pest and the
extract module are gone.

## Open items

None. P1 (the printer's nesting check never fired at Python's default
recursion limit) was settled in review-5: `MAX_NESTING` stays 1000 and the
printer raises its recursion limit to at least `MAX_NESTING + 100`; the spec
now says so (R1's exception, R3, R9, R20, D2, C7), and Phases 1 and 2 follow
it.

## Implementation prompt

Read @intent.md @spec.md and @plan.md and implement the plan. Keep yourself
as the controller. Fan out an agent for each phase, wave by wave; the phases
in one wave run in parallel. After each, verify it did what the phase says
and its gate passes. A green phase goes to a fresh agent, not the one that
wrote its red phase; it must not change the red tests, and if it thinks one
is wrong, it stops and reports. Commit as you work, and add an "As built"
note to a phase wherever the implementation departs from it.

- Wave 0: Phase 0 (baseline on the base commit, in its own worktree, on a
  quiet machine; its outputs stay outside the repo for Phase 5).
- Wave 1: Phase 1 (red tests and the two stubs).
- Wave 2: Phase 2 (green for `printer_bounds_nesting`; owns `collect.py`).
- Wave 3: Phases 3 and 4 in parallel (3 is green for every `red: phase 3`
  test; 4 is `FORMAT.md` only).
- Wave 4: Phase 5 (acceptance against Phase 0, in Phase 0's environment).
