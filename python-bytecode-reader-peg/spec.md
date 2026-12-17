# Python bytecode reader on peg: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines the port of `readers/python-bytecode-reader`'s
parser from pest to peg, in the style of the repo's two peg parsers
(`frontends/ctadl-flowy/src/parse.rs`, `ctadl-ascent/src/models/portcullis/parse.rs`),
co-designed with the Python printer that writes the text
(`readers/python-bytecode-reader/python/bytecode_text/`). The text format
changes, with no compatibility between old and new; `FORMAT.md` is rewritten
to match. It must stay consistent with `docs/frontends.md`, which does not
describe the text format and does not change. It does not sequence the work;
that is `plan.md`'s job.

## Background

Paths are under `readers/python-bytecode-reader/` unless they say otherwise.

- The grammar is `src/grammar.pest` (96 lines). `src/parse.rs:3-5` derives
  `BytecodeParser` from it. `src/extract.rs` (305 lines) walks the pest `Pair`
  tree into the model (`src/model.rs`). `pest` and `pest_derive` 2.8 are in
  `Cargo.toml:7-8`; nothing else in the workspace uses pest (Cargo.lock has
  pest only under this crate).
- Entry point: `parse(&str) -> Result<BytecodeFile, ParseError>`
  (`src/extract.rs:20`), re-exported at the crate root with
  `SUPPORTED_FORMAT_VERSION` (`src/lib.rs:28`). Callers:
  `frontends/ctadl-python/src/lib.rs:112` and `:164`. `ctadl-import` wraps the
  error as `Error::PythonParse` and displays it as
  `python bytecode parse error: {0}` (`ctadl-import/src/error.rs:22-23`).
  Nothing outside the crate reads `BytecodeFile::format_version`.
- The only producer of the text is the Python printer. `run_serializer`
  (`src/serialize.rs:71`) stages the embedded package (`include_str!`,
  `src/serialize.rs:38-60`) into a temporary directory and runs it per file,
  so the text is never stored: every import writes and reads it fresh, with
  printer and reader from the same build. Hand-written texts exist only in
  tests: `tests/extraction.rs` (18), `tests/property.rs` (a test-only Rust
  printer), `tests/fixtures/stable/taint.pybc`, and five in
  `frontends/ctadl-python/src/lib.rs` (from `:3171`).
- The printer (`python/bytecode_text/serialize.py:29-120`) writes one module
  `code_object`; every field of every record, always in the same order
  (`:41-56`, `:62-73`); instructions before nested code objects; strings via
  `json.dumps(ensure_ascii=True)` (`:21-23`); no comments; `\n` line ends.
  Collection (`python/bytecode_text/collect.py:27-69`) and printing
  (`serialize.py:38-56`) recurse once per nesting level, so Python's
  recursion limit (default 1000) already stops a program nested about that
  deep: the printer fails with `RecursionError`, caught at
  `python/bytecode_text/__main__.py:90-92`, exit 1, and the import fails.
- The same normalized records feed both the text and the JSON oracle
  (`serialize.py:126-196`); the differential test
  (`tests/differential.rs:27-58`) asserts that parsing the text equals
  deserializing the oracle.
- Errors today (`src/error.rs:14-23`):
  - `ParseError::Pest(Box<pest::error::Error<Rule>>)` for syntax. It displays
    as the fixed text `bytecode text syntax error`, with no location.
  - `ParseError::Extract { message, line, col }` for an integer that does not
    fit `i64` or `u32` (`src/extract.rs:222-232`), a bad `\u` surrogate pair
    (`:235-244`, messages in `:248-305`), and an unsupported version, reported
    at 1:1 and only after the rest has parsed (`:43-53`).
- The pest grammar's quirks, which the new format drops: comments and
  whitespace between any two tokens, including inside `position`; literals
  with no word boundary (`flags1` is `flags 1`); fields in any order, any
  number of times, a repeated one keeping its last value
  (`src/extract.rs:63-79`, `:97-111`); raw control characters inside strings;
  a lone `\r` as whitespace and as a line end.
- peg runs a rule's action as soon as the rule matches. On failure it parses
  the input a second time to collect the expected set. Its `LineCol`
  (peg-runtime 0.8.6, `str.rs:38-46`) counts lines by `\n` and columns by
  characters, 1-based. peg has no stack check.
- Imports run on threads with a 16 MiB stack (`ctadl-frontends/src/budget.rs:60`,
  `:133`).

## Terms

| Term | Meaning |
|---|---|
| printer | The Python package `python/bytecode_text/`, which writes the text. |
| syntax error | The input is not in the format's grammar. |
| semantic error | The input is in the grammar, but a value does not convert: an integer overflow, a bad surrogate pair, or an unsupported version. |
| nesting depth | The number of `code_object` blocks open at a point in the text; the module's block is depth 1. |

## Requirements

### What is preserved

- R1. **Same model for every program.** For every `.py` or `.pyc` that
  imports today, the new printer and reader produce a `BytecodeFile` equal to
  the one the old printer and pest reader produce, except for
  `format_version`, which is 2 instead of 1 (R8). Every program that fails to
  import today still fails, with one exception: a program whose code objects
  nest from about 988 through `MAX_NESTING` (1000) levels deep, which today's
  printer refuses with a `RecursionError` (Background), now imports, because
  the printer raises Python's recursion limit (D2). The lower end is the
  interpreter's: today's printer reaches depth 987 on CPython 3.11 and 989 on
  3.12-3.14, give or take a frame or two under `python -m`. Only generated
  code nests that deep: nested `def`s and `class`es stop at 99 levels
  (CPython's indentation limit), and a `.pyc` holds at most 999 (`marshal`'s
  limit).
- R2. **Downstream output does not change.**
  - The IR `ctadl-python` builds is identical for every input.
  - The Python regression cases (`xtask/src/regression.rs:900`) produce
    identical SARIFs.
  - The ct-bench Python suite's IR is byte-identical before and after.
- R3. **The JSON oracle does not change.** The printer's collection,
  normalization and JSON output (`collect.py`, `normalize.py`,
  `serialize.py:126-196`) are unchanged apart from the version (R8) and the
  nesting check (R9), so the oracle is the same model before and after, but
  for `format_version`. The raised recursion limit (D2) lets the oracle print
  some deep programs it fails on today; no regression or ct-bench file nests
  near that deep.

### The format (printer and reader agree)

- R4. **The format is the co-designed one in D1.** `FORMAT.md` documents it in
  full, the printer writes only texts in it, and the reader accepts exactly
  it. The old format is not accepted.
- R5. **Keywords are whole words.** Every keyword (`bytecode_format`,
  `code_object`, each field name, each value tag, `none`, `true`, `false`)
  is matched with flowy's `kw()` (`frontends/ctadl-flowy/src/parse.rs:265-267`):
  `flags1` and `booltrue` are syntax errors.
- R6. **Fields are in a fixed order, each exactly once.** A missing,
  repeated or misplaced field is a syntax error, located at the offending
  token and naming the field expected. No field has a default.
- R7. **Strings are JSON strings.** A raw character U+0000 through U+001F in
  a string is a syntax error. Non-ASCII characters are accepted (as in JSON);
  the printer writes none.
- R8. **The version is 2, and it is checked first.** The header is
  `bytecode_format 2`; `SUPPORTED_FORMAT_VERSION` and the printer's
  `FORMAT_VERSION` are 2. A text whose header names any other version,
  including a version-1 text in the old format, is rejected with
  `ParseError::Extract` at the version number, with today's
  `unsupported bytecode_format version` message, whatever follows the
  header.

### Nesting

- R9. **The printer bounds nesting depth.** The printer never writes a text
  whose nesting depth exceeds `MAX_NESTING` (D4). For a program nested deeper,
  it writes nothing, prints `code objects nest deeper than <MAX_NESTING>` to
  stderr and exits 1, so `run_serializer` returns `SerializeError::Python`
  and the import fails, as it does today. This check, not a `RecursionError`,
  is what refuses such a program, on every supported interpreter (D2).
- R10. **The reader relies on the bound and does not check it.** `parse`
  returns a model or an error for every text within `MAX_NESTING`, on a
  thread with the import stack (16 MiB). A deeper text is outside the
  contract: the reader may overflow the stack, which aborts the process
  (Rust's guard page; no memory unsafety). `parse`'s doc comment and
  `FORMAT.md` say so.

### Errors

- R11. **Syntax errors are crate-owned and located.** `ParseError::Pest` is
  gone. A syntax error is `ParseError::Syntax { expected, line, col }`,
  displayed as `{line}:{col}: expected {expected}`, where `expected` is peg's
  expected set, sorted and comma-separated. `ParseError` names no peg type.
- R12. **Semantic errors keep their messages.** An integer that does not fit
  `i64` (or `u32` for the header and `code N`) and a bad surrogate pair are
  `ParseError::Extract` with today's message text, located at the integer's
  first character or the string's opening quote. When a text has several,
  the first in the text wins. Any syntax error wins over them; the version
  error (R8) wins over both.
- R13. **Locations follow peg's `LineCol`.** `line` and `col` are 1-based,
  lines end at `\n`, columns count characters. A lone `\r` is not whitespace
  (R4), so the old rule that it ends a line goes.

### Code shape

- R14. **No pest, no extract module.** The crate depends on `peg = "0.8"`, as
  `ctadl-ascent` and `ctadl-flowy` do. `pest`, `pest_derive`,
  `src/grammar.pest`, `src/extract.rs` and the public
  `python_bytecode_reader::extract` module path are gone, and the pest crates
  leave `Cargo.lock`.
- R15. **Public API otherwise unchanged.** `parse`, `SUPPORTED_FORMAT_VERSION`,
  `ParseError::Extract`, `SerializeError`, `run_serializer`, `Format` and the
  model types keep their names, paths and shapes at the crate root.
  `MAX_NESTING` is added there.
- R16. **Docs describe the new format and parser.** `FORMAT.md` is rewritten
  (R4). The prose naming pest in `src/lib.rs:7` and `src/error.rs:9-12`
  names peg, and the printer's docstrings that write `code #N`
  (`python/bytecode_text/collect.py:5`, `:33`, `normalize.py:111`) say
  `code N`.

### Performance

- R17. **No slower and no bigger.** On the largest input in the ct-bench
  Python suite, printing plus parsing takes no more time and no more peak
  memory (physical footprint) than before.

### Tests

- R18. **The existing tests pass, on texts in the new format.** The texts in
  `tests/extraction.rs`, `tests/property.rs`'s test-only printer,
  `tests/fixtures/stable/taint.pybc` (regenerated by the printer), and
  `frontends/ctadl-python/src/lib.rs`'s tests are rewritten to the new format.
  What each test asserts about the model or the IR does not change, except
  `format_version`, which is 2. In particular:
  - Short texts in `tests/extraction.rs` grow to full records (R6):
    `EMPTY`'s `code_object { }` (`:9-12`), the partial records from `:26`
    on, and the one-line texts of the semantic-error tests (`:221`, `:234`),
    which would otherwise fail with a syntax error before the overflow is
    reached (R12).
  - A raw control character in a test string becomes its `\u` escape (R7):
    the raw NUL in `negative_offsets_and_bytes_other_consts`
    (`tests/extraction.rs:150-166`) is written `\u0000`, and the test still
    asserts `Bytes("\u{0}\u{ff}")`.
  - `rejects_unsupported_version` (`tests/extraction.rs:211`) parses a
    version-1 text in the old format and asserts the R8 error.
  - The golden oracle `tests/fixtures/expected/taint.json` changes only in
    `format_version`, 1 to 2.
  - Tests of pest-specific behaviour change to the new rules:
    `syntax_errors_are_pest` (`tests/extraction.rs:263`) asserts
    `ParseError::Syntax` with a location.
- R19. **Each format rule has a test.** Fixed cases cover: `kw()` boundaries
  (R5); a missing, repeated and misplaced field (R6); a raw control character
  in a string (R7); a version other than 2 with a malformed body (R8); a lone
  `\r` (R13); and several semantic errors in one text (R12).
- R20. **The nesting bound has tests on both sides.** A Rust test parses a
  text nested exactly `MAX_NESTING` deep on a thread with a 16 MiB stack. A
  printer test, through `run_serializer` and self-skipping without Python
  like `tests/differential.rs`, shows a code object nested `MAX_NESTING + 1`
  deep is refused (R9), and one nested exactly `MAX_NESTING` deep prints and
  parses (R1's exception). That text is about 70 MB, so the test takes
  seconds.
- R21. **Model equality is shown, not argued.** R1 follows from R3 plus the
  differential test (`tests/differential.rs`), which asserts that the parse of
  the new text equals the oracle. The plan runs that comparison on every file
  of the regression and ct-bench Python suites, not only the test's snippets,
  and also shows the oracle identical before and after on those files.

## Design

### D1. The format

```
bytecode_format 2

code_object {
  name "<module>"
  qualname "<module>"
  filename "example.py"
  first_line 1                    # or: first_line none
  flags 0
  arg_count 0
  kwonly_count 0
  names ["print", "x"]
  varnames ["x"]
  consts [none, int 1, str "hi", code 1]
  instruction {
    offset 2
    opname LOAD_FAST
    opcode 124
    arg 0                         # or: arg none
    argval str "x"
    argrepr "x"                   # or: argrepr none
    starts_line 2                 # or: starts_line none
    is_jump_target false
    jump_targets []
    position 2:11-2:12            # or: position none
  }
  code_object { ... }
}
```

- A file is the header, then one or more `code_object` blocks (the printer
  writes one). The model keeps `Vec<CodeObject>`.
- A `code_object` is its ten fields in the order above, then zero or more
  `instruction` blocks, then zero or more nested `code_object` blocks. An
  `instruction` is its ten fields in the order above. These are the orders the
  printer already writes (`serialize.py:41-56`, `:62-73`).
- Tokens: keywords and `opname` values (`[A-Za-z0-9_]+`, a whole word), integers
  (`-?[0-9]+`), strings, `position` values, and the punctuation
  `{ } [ ] ,`. A `position` value is one token, `L:C-L:C`, with no space or
  comment inside.
- Between any two tokens: any mix of space, tab, `\n`, `\r\n`, and `#`
  comments to the end of the line. Comments stay because hand-written test
  texts use them; the printer writes none.
- Strings: JSON strings. Between the quotes, any character but `"`, `\` and
  U+0000 through U+001F, or an escape `\" \\ \/ \b \f \n \r \t`, or `\u` plus
  four hex digits; surrogate pairs must be well formed (R12).
- Values: `none`, `bool true|false`, `int <i64>`, `float "<repr>"`,
  `str "<s>"`, `bytes "<latin-1>"`, `code <u32>`, `other "<repr>"`, as today.
- Lists: `[` items separated by `,` `]`, possibly empty, no trailing comma.
- Code-object ids stay implicit: pre-order over the code-const tree, as
  `FORMAT.md:77-80` says today.

### D2. The printer

- `serialize.py` keeps its structure; the only change in what it writes is
  the version, 1 to 2 (`collect.py:16`, `__init__.py:13`; R8), since it already writes D1's field order,
  every field, JSON strings and no comments.
- `MAX_NESTING = 1000`, a constant in `collect.py` beside `FORMAT_VERSION`
  (which `__init__.py:13` duplicates today; the plan keeps one definition).
  `_collect_code` takes the depth of the code object it collects and raises
  a dedicated error before recursing past `MAX_NESTING`; `__main__.py`
  reports it as in R9. Printing recurses no deeper than collection did, so
  the check in collection bounds both.
- `__main__.main` first raises Python's recursion limit to at least
  `MAX_NESTING + 100` (`sys.setrecursionlimit(max(sys.getrecursionlimit(),
  MAX_NESTING + 100))`). At the default limit of 1000 the printer hits
  `RecursionError` near depth 988 (Background), before the check could fire.
  The stable printer needs about depth + 13 frames on CPython 3.11-3.14, so
  with the margin it reaches depth 1000 on each of them, and the check is the
  exact bound, the same on every interpreter.
- Why 1000: it is above anything a real program produces (R1), and the check
  makes the bound part of the format, rather than an accident of
  `sys.getrecursionlimit()`. The cost is R1's exception: programs nested
  about 988-1000 deep, which fail today, import.
- The Rust crate exports the same `MAX_NESTING`; R20's tests tie the two.

### D3. The grammar

- `src/parse.rs` holds the grammar (`peg::parser!`), `pub fn parse`,
  `SUPPORTED_FORMAT_VERSION`, `MAX_NESTING` and the JSON unescaper
  (`decode_json_escapes` and `read_hex4`, moved unchanged from
  `src/extract.rs:248-305`). It stays a private module; `src/lib.rs`
  re-exports its public items. `src/extract.rs`, `src/grammar.pest` and
  `ParseError::extract` (`src/error.rs:25-38`) are deleted.
- The module doc says what flowy's does
  (`frontends/ctadl-flowy/src/parse.rs:1-5`): the grammar is a PEG, the first
  alternative that matches wins, keywords are whole words.
- `grammar bytecode(errors: &RefCell<Vec<(usize, String)>>) for str`, like
  portcullis's `overflows` argument
  (`ctadl-ascent/src/models/portcullis/parse.rs:187-191`).
- `rule _ = quiet!{ ([' ' | '\t' | '\n'] / "\r\n" / "#" (!"\n" [_])*)* }`,
  between tokens and nowhere inside one.
- `rule kw(k)` as flowy's. Field rules read `kw("flags") _ i:integer()`.
- `code_object` is a plain sequence: `kw("code_object") _ "{" _`, the ten
  fields in order, `(instruction() ** _)`, `(code_object() ** _)`, `"}"`.
  Its action builds the `CodeObject` from the bound values; there is no
  per-field enum and no fold. `instruction` is the same.
- `value` is an ordered choice over the eight tags, each starting with its
  keyword.
- `integer` (`i64`), `u32_lit` and `string` convert in their actions. A
  conversion that fails pushes `(offset, message)` onto `errors`, with
  today's message text, and returns a placeholder (`0` or the empty string).
  The offset is the integer's first character or the string's opening quote.
- Lexical rules wrap their bodies in `quiet!` with `expected!("integer")`,
  `expected!("string")`, `expected!("opname")`, `expected!("position")`, as
  flowy's `ident` and `int` do (`frontends/ctadl-flowy/src/parse.rs:269-280`),
  so a syntax error names tokens.
- The header is its own public rule, `header() -> &str` returning the
  version's text and offset. `parse` runs it first (D5).

### D4. Nesting

- The grammar does not count depth. `code_object` recurses once per nesting
  level; at `MAX_NESTING` levels the recursion must fit in the 16 MiB import
  stack, which R20's test shows. The plan measures the stack used per level
  and reports the margin.
- `parse`'s doc comment states the precondition (R10). It is a documented
  precondition, not a checked one, because the printer is the only producer
  of the text and the two ship together (Background).

### D5. Errors

```rust
pub enum ParseError {
    #[error("{line}:{col}: expected {expected}")]
    Syntax { expected: String, line: usize, col: usize },
    #[error("{line}:{col}: {message}")]
    Extract { message: String, line: usize, col: usize },
}
```

- `parse`:
  1. Runs `header`. A syntax error there is `Syntax`. A version that does not
     fit `u32` is `Extract` with today's `invalid u32` message. A version other
     than `SUPPORTED_FORMAT_VERSION` is `Extract` at the version, with today's
     message (`src/extract.rs:45-52`). (R8)
  2. Runs `file` with an empty `errors`. If it fails, `parse` returns
     `Syntax` from peg's error and drops `errors`, which also drops the
     duplicates from peg's second parse. (R12: syntax beats semantics.)
  3. If it succeeds and `errors` is not empty, returns `Extract` for the
     entry with the smallest offset. (R12: first in the text.)
- Locations come from peg's `LineCol` for syntax errors and from
  `str::position_repr(offset)` (`peg::Parse`) for semantic ones, so both use
  the same convention (R13). There is no crate-owned `line_col`.
- Invariant: when `file` succeeds, every entry in `errors` comes from the
  final parse, never from an abandoned branch. That holds because the only
  ordered choices are `value`, `integer / none`, `string / none` and
  `position / none`, and each of their alternatives fails on its first token
  (a keyword, a digit or `-`, a quote) before any converting action runs; a
  record or field that fails partway fails the whole parse, since the
  sequence after it cannot match. A test pins the invariant (R19). Keeping
  the smallest offset, rather than the first entry pushed, is what portcullis
  does (`ctadl-ascent/src/models/portcullis/parse.rs:36-41`), and keeps R12
  true if a later change breaks the invariant.

### D6. Performance

- The peg parser builds the model in one pass, with no token queue and no
  `Pair` tree, and with fixed-order fields there is no per-field enum vector.
  R17 is expected to hold with room to spare.
- Strings are decoded once, in the action, from a slice of the input.

## Concerns

- C1. **The syntax error's shape and text.** Resolved (review-1): a
  crate-owned `Syntax { expected, line, col }`, displayed with its location
  (R11, D5).
- C2. **Keyword word boundaries.** Resolved (review-1): `kw()`; the pest
  quirks are not kept, and the format is co-designed with the printer (R4,
  R5).
- C3. **Nesting depth and the stack.** Resolved (review-1): the printer
  bounds nesting, and the parser has no stack guard (R9, R10, D2, D4).
- C4. **Dropping the `extract` module path.** Resolved (review-1): deleted
  (R14).
- C5. **Bump the format version to 2?** Resolved (review-2): yes; the
  header is `bytecode_format 2`, and a version-1 text gets the "unsupported
  version" error (R1, R3, R8, R18).
- C6. **Fixed field order, every field required?** Resolved (review-2): yes;
  a dropped, repeated or misplaced field is a located syntax error, and
  hand-written test texts grow to full records (R6, R18, D1, D3).
- C7. **The nesting check never fired at Python's default recursion limit**
  (found in planning, the plan's P1). Resolved (review-5): keep
  `MAX_NESTING` = 1000 and have the printer raise its recursion limit to at
  least `MAX_NESTING + 100`; R1 gains an exception for programs nested about
  988-1000 deep (R1, R3, R9, R20, D2).

No concerns are open.
