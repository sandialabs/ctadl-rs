# Changes made by the port of the simple design

The index engine is being replaced by a port of the simple Hybrid Inlining design (S). ctadl's
own docs (`spec.md`, `ir.md`, `limitations.md`, `debugging.md`, `portcullis.md`) are left as
they are, except for the passages that define the condition domain. This file records instead
every place where the port's behaviour departs from what those docs say.

Each step of the port writes only under its own heading. Each entry:

- names the section of ctadl's docs, or the `limitations.md` row, it concerns;
- quotes what that doc says;
- states what the port does instead;
- cites the evidence: the test, `diff-index` row or `.tnt` expectation that shows it.

Which entries become changes to ctadl's docs is decided later.

## Baseline

Baseline at ctadl-rs `7aeb4b51d` (legacy engine) and S `simple-design` `76fc1d5`. ctadl's
`cargo test --workspace` passes (2381 passed, 4 ignored) and `cargo xtask regression` passes
(614 passed, 3 xfail, 7 skipped of 624). S's `cargo test` passes (45 unit tests, 246 integration
tests of which 3 are ignored).

The corpus is the 84 `tests/tnt` programs, the 10 `tests/c` programs (the directory's other 9
files are their query models), five TaintBench APKs that converge in S within 120 s (`roidsec`,
`death_ring_materialflow`, `fakebank_android_samp`, `beita_com_beita_contact`, `cajino_baidu`;
S 0.03–56 s, dex only) and five firmware7 binaries. Indexed by the release `ctadl` at the
defaults (no models), every input reaches its fixpoint, `AC15-bin-dhttpd` included (3.8 s).
Index wall time is under 0.03 s and 12 MiB peak footprint for every tnt and C program; the
largest are `AC15-bin-dhttpd` (3.9 s, 205 MiB), `cajino_baidu` (2.1 s, 780 MiB) and
`XR300-usr-sbin-upnpd` (1.4 s, 399 MiB). The machine was shared during the runs, so the times
are a rough baseline only. The indexes and the per-input table are kept outside the repository
for phase 27's comparison.

## Phase 0

No code change. The firmware binaries were indexed without models, so their numbers are
not comparable with the spec's firmware table, which used the command-injection models.

## Phase 1

## Phase 2

## Phase 3

## Phase 3b

**Index segments in paths (spec §7.16).** `cir::PathSegment` gains `Index(Symbol)` (`[c]`) and
`IndexUnknown` (`[π]`), S's `lv[c]` keys (`src/access_path.rs:163-176`). They are memory
accesses like a field: no equation relates them to an offset, so normal form never merges them
with one. After `#value` an index is void, as a field or `deref` is: `#value.[c]` and
`#value.[π]` denote nothing. (S treated an index after `#value` as a location; S was corrected
to match, so parity holds.) They are spelled `.[c]`
and `.[π]`; bracket contents that are decimal are an offset, as before, and a constant that
would read as decimal, start with a sign, or read as `π` escapes its first character (`.[\8]`).
`facts::Path::parse` reads them through `cir::parse_segments_with_index`; `cir::parse_segments`,
which the front ends and model loaders use, still rejects every non-decimal bracket, so models
and front ends cannot write them. No front end emits them.

**Saved format change (for phase 29's version bump).** Parquet path columns are canonical path
strings, so a saved path may now hold `.[c]` or `.[π]`. A reader from before this change rejects
such a column ("corrupt access path ... re-run `ctadl index`"), and saved paths whose bracket
held a non-decimal constant could not exist before. No format version was bumped here.

**Grammar note.** Through `Path::parse`, `.[foo]` used to be an `InvalidOffset` error and is
now the index `foo`. Through `parse_segments` (models, front ends) it is still the error.

## Phase 4

## Phase 5

## Phase 6

## Phase 7

## Phase 8

## Phase 9

## Phase 10

## Phase 11a

## Phase 11b

## Phase 11c

## Phase 12

## Phase 13

## Phase 14

## Phase 15

## Phase 16

## Phase 17

## Phase 18

## Phase 19

## Phase 20

## Phase 21

## Phase 22

## Phase 23

## Phase 24

## Phase 25

## Phase 26

## Phase 27

## Phase 28

## Phase 29
