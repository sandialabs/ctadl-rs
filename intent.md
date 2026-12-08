# Intent: validate an LLM-generated native index

The user's words (2026-12-08):

> I want to add a, or check that there is, a way to validate a native index.
> The goal is for an LLM to generate an index on its own that we can then
> use. Specifically, I want it to generate an index for native code, in any
> way it chooses, so that it creates a project (index) for that native code,
> and ctadl can validate that the index is usable and provide specific
> things to fix in case the index is not usable. An error message of "bad
> index" is not good. It should say things like "oh there's a dangling
> reference here" or something specific. The goal isn't for the index to be
> perfect. Perhaps having warnings and hard errors about the index would be
> appropriate.

## Done when

- The spec starts from a survey of what exists today: how a native project
  or index is made and read, what an outside producer such as an LLM would
  have to write, and what ctadl says today when that input is malformed. If
  a validator already exists, it says how far it meets the intent and what
  is missing.
- The spec says what "usable" means (hard errors: ctadl can't index or query
  it; warnings: it works but loses precision or coverage), lists the
  concrete checks with the message each produces (what is wrong, where in
  the input, and how to fix it), and how a producer runs the check (command,
  exit status, machine-readable output if useful for an LLM loop).

"Index" and "project" are the user's words for what the LLM produces for
native code; which artifact that is (an import a frontend would write, an IR
file, a whole store) is part of the design.

## Decided after the first spec

The user's words (2026-12-08), answering C1 of the first spec:

> I specifically want it to write the parquet tables for a project (not the
> import). Is that an option?

So the artifact the producer (an LLM) writes is a project's index tables
(the `index/` parquet facts and summaries `ctadl index` writes), not an
import. The spec still has to be reworked around that artifact.
