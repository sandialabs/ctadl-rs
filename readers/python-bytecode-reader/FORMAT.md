# Stable Python-bytecode text format

This is the version-independent boundary between Python and CTADL. The Python
tool `bytecode_text` (embedded in this crate, staged at run time) compiles source
(or reads `.pyc`), normalizes each `dis.Instruction` into a version-independent
record, and emits **this** text. The peg grammar in `src/parse.rs` parses it into
the typed records in `src/model.rs`.

The printer and the reader are designed together and ship together: every
import writes the text and reads it back in the same build. The format is
brace-delimited, so indentation is cosmetic.

## Shape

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

## Structure

- A file is the header, then one or more `code_object` blocks. The printer
  writes one, the module.
- A `code_object` is its ten fields in the order above, then zero or more
  `instruction` blocks, then zero or more nested `code_object` blocks.
- An `instruction` is its ten fields in the order above.
- **Every field appears exactly once, in that order.** None has a default. A
  missing, repeated or misplaced field is a syntax error, located at the
  offending token and naming the field expected there.
- An absent scalar is the keyword `none`: `first_line`, `arg`, `argrepr`,
  `starts_line` and `position` may be `none`.

## Tokens

- **Keywords** (`bytecode_format`, `code_object`, `instruction`, each field
  name, each value tag, `none`, `true`, `false`) are whole words: a keyword
  followed by a letter, digit or `_` is a different word, so `flags1` is a
  syntax error, not `flags 1`.
- **`opname` values** are a whole word, `[A-Za-z0-9_]+`.
- **Integers** are `-?[0-9]+`. They must fit an `i64`, or a `u32` for the
  header's version and a `code N` reference.
- **Strings** are JSON strings (below).
- **Positions** are one token, `L:C-L:C` (start line, start column, end line,
  end column), with no space or comment inside.
- **Punctuation**: `{ } [ ] ,`.
- **Between any two tokens**: any mix of space, tab, `\n`, `\r\n`, and `#`
  comments that run to the end of the line. A lone `\r` is not whitespace.
  The printer writes no comments; they exist for hand-written texts.

## Strings

Strings are JSON strings. Between the quotes: any character but `"`, `\` and
U+0000 through U+001F, or an escape `\" \\ \/ \b \f \n \r \t`, or `\u` plus four
hex digits. Characters outside the Basic Multilingual Plane are written as a
surrogate pair of `\u` escapes, and a pair must be well formed. A raw control
character in a string is a syntax error. Non-ASCII characters are accepted; the
printer writes none, since it emits every string via `json.dumps`
(`ensure_ascii`).

## Values and lists

- **Values** (`consts` entries and `argval`) are tagged:
  `none`, `bool true|false`, `int <i64>`, `float "<repr>"`, `str "<s>"`,
  `bytes "<latin-1>"`, `code <id>`, `other "<repr>"`. Integers outside `i64`,
  and any other object, normalize to `other`. A `frozenset`'s `repr` (here and
  in `argrepr`) lists its elements sorted by their own `repr`, so the text does
  not depend on the interpreter's string-hash seed.
- **Lists** are `[` items separated by `,` `]`, possibly empty, with no
  trailing comma.
- **Dataflow enrichments** beyond raw `dis` (the frontend rebuilds the CFG and
  stack effects):
  - `argval` is the *resolved* operand: a jump-target offset (`int`), a const
    value, or a local/global/attr name (`str`), version-normalized. `arg` and
    `argrepr` alone don't identify operands; `argval` is `none` when there is
    no operand.
  - `jump_targets` lists the successor offset(s) of a branch or jump op (empty
    otherwise), so the frontend needn't re-parse `argrepr` strings like
    `"to 34"`.
  - Per-code-object symbol tables `names`, `varnames` and `consts`, plus
    `arg_count` and `kwonly_count`, so the frontend knows which `varnames` are
    parameters.
- **Code-object ids** are assigned pre-order over the code-const tree: the
  module is id 0, then each code object found in `co_consts` (in order) gets the
  next id, recursively. A const that is itself a code object is `code N`, linking
  to the nested `code_object` with id `N`. Nested `code_object` blocks are
  emitted in that same order, so the reader reconstructs identical ids without
  them being written out.

## Nesting

`code_object` blocks nest at most `MAX_NESTING` = 1000 deep, the module's block
being depth 1. The printer refuses a program nested deeper: it writes nothing,
prints `code objects nest deeper than 1000` to stderr and exits 1, so the import
fails. Only generated code nests that deep.

The reader checks the bound too: a text nested deeper is outside the format,
and the reader rejects it with `code objects nest deeper than 1000` at the
first block too deep, without reading past it. It recurses once per level;
within the bound it fits in the 16 MiB stack imports run on.

## Errors

- A text that is not in the grammar is a syntax error, located at the furthest
  point the parser reached and naming the tokens it expected there.
- A text in the grammar with a value that does not convert (an integer that
  does not fit, a bad surrogate pair) is an error at the integer's first
  character or the string's opening quote. If there are several, the first in
  the text is reported. A syntax error anywhere wins over them.
- Lines and columns are 1-based; lines end at `\n`, and columns count
  characters.

## Versioning

The header is `bytecode_format 2`. This reader supports version 2 only, and the
printer writes only version 2; there is no compatibility with version 1 in
either direction. The version is checked before anything else: a header naming
any other version is an error at the version number, whatever follows it.

Version robustness across Python interpreters comes from the **normalizer**, not
the parser: one grammar parses every supported interpreter's output. Never
assert identical instruction sequences across Python versions, only that each
version's output parses and matches *that version's* JSON oracle.
