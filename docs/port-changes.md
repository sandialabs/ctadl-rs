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

**The loader (spec §1.1, §2.9, §7.11, §7.12, §7.17, §10).** The simple engine reads
`IndexFacts` into S's program relations (`ctadl-index/engines/simple/src/load.rs`). Differences
from ctadl's engine:

- **Lua under the mixed strategy is critical only (§7.12).** ctadl's codegen says "the sound CHA
  set is always emitted, with `callee_info` on top" (`ctadl-ascent/src/codegen/mod.rs:1125-1131`).
  The loader drops the `call` rows of every site that has `callee_info`, so S's witnesses alone
  decide such a site. An undecided one has no callees, which loses flows ctadl finds through the
  CHA edges. Evidence: `simple_load_tests::a_lua_mixed_site_keeps_callee_info_and_loses_its_cha_calls`.
- **Bodiless resolvents are dropped (§7.11).** A `callee_resolvents` target with no
  `formal_param` row (an abstract method), or an external function with no model summary, is
  not a `lookup` row. ctadl lists abstract methods as resolvents. Evidence:
  `simple_load_tests::a_bodiless_resolvent_is_dropped`.
- **No CHA in the engine (§7.17).** `call` is taken as already resolved, and every
  `callee_info` site is critical.
- **Intents (§2.9).** `intent_send` becomes a critical statement at its bridge, with the intent
  on `INTENT_SLOT`. `intent_frame` and `android_call_site` are not read, and `const_reaches` is
  gone.
- **Address destinations (§10).** The loader panics on an `assign` destination that ends in an
  offset, as ctadl's verifier rejects one.
- **Tags and strings stored at a path.** S's `alloc` and `const_assign` name a local. A
  `call_target_assign` or `const_str_assign` row at `v.p` (with `p` not empty) or at a global
  goes into a temporary `<tmp:insn:n>` that the same statement stores into `v.p`, as S's apks
  front end lowers `y.d = new C`.
- **Corpus.** All 104 corpus inputs (84 tnt, 10 C, 5 APKs, 5 firmware) load and validate. 21
  of them need a loader temporary for a tag or string stored at a path, at most 21 rows
  (`cajino_baidu`).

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
