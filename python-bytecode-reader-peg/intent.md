# Intent: port the Python bytecode reader's parser from pest to peg

Port the python bytecode parser, which is currently pest, to peg (like the
other parsers we have).

(The user's request, 2026-12-07.)

## Scope, as decided after the first spec (2026-12-07)

"The pest grammar and the python printer side should be co-designed. One
doesn't need to be backward compatible with the other. So keeping the pest
quirks is just technical debt. Bring the python part in scope into the design."

- The Python printer (`readers/python-bytecode-reader/python/bytecode_text/`)
  is in scope, co-designed with the peg grammar. The text format may change,
  and `FORMAT.md` with it. A new text need not be readable by the old reader,
  nor an old text by the new one.
- The pest quirks are not kept: keywords have word boundaries (flowy's
  `kw()`).
- Syntax errors are a crate-owned error type.
- The printer bounds how deep code objects nest, so the parser needs no
  stack guard.
- The public `extract` module goes.
- Still preserved: the model built from a given Python program, and
  everything downstream of it (IR, regression SARIFs, ct-bench Python IR).

## Decided after the second spec (2026-12-07)

The user: "C5a / C6a".

- The format version goes to 2 (`bytecode_format 2`); a version-1 text gets
  an "unsupported version" error. The model therefore differs from today's
  in `format_version` alone.
- Fields come in a fixed order, each exactly once, with no defaults; a
  dropped or repeated field is a located syntax error. Hand-written test
  texts grow to full records.

## Decided in planning (2026-12-08)

The user: "1" (review-5), after asking whether the nesting limit matters for
real programs ("Only a depth test, in practice": nested `def`s stop at 99
levels, a `.pyc` holds at most 999).

- `MAX_NESTING` stays 1000, and the printer raises Python's recursion limit
  to at least `MAX_NESTING + 100`, so its check, not a `RecursionError`, is
  the exact bound on every interpreter.
- The one exception to "the model is preserved": generated programs nested
  about 988-1000 deep, which fail to import today, now import.
