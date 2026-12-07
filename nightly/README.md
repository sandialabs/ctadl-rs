# Nightly regression suite

Source-sink taint regression tests. Each case is a small program, a JSON config
holding its **known answer** (the source lines a flow is expected to reach), and
beside the config a [Portcullis](../docs/portcullis.md) model file (`.ctadl`)
that is the ctadl query. The orchestration lives in the `xtask` crate at the
repo root (`xtask/src/`), not in shell scripts.

## Running

Run the suite through the flake check. It is one hermetic derivation that does
**everything** — builds `ctadl` and the reader dumpers and supplies every other tool
(javac, dx, Ghidra, gcc/addr2line, the Android SDK) from Nix, then runs all the
cases. No dev shell, no PATH setup, no prebuilt binaries:

```sh
nix build .#checks.aarch64-darwin.regression    # macOS
nix build .#checks.x86_64-linux.regression       # Linux / CI
```

This is the supported way to run the suite, and it is what the nightly GitHub
workflow runs on a schedule. Add expensive tests here, not in YAML.

After the cases, the suite checks `ctadl diff-index` against DuckDB: it pairs each index
the cases wrote with the next, by path, and compares the per-table counts of the tables
whose rows name no instruction with a `GROUP BY` and full outer join over the same parquet
files, in both directions. A disagreement fails the run. Without `duckdb` on `PATH` (the
dev shell and the flake check provide it), or with fewer than two indexes, the check
reports `SKIP`.

The nightly workflow also builds `checks.<system>.verus`, the Verus proofs at the core of
`ctadl diff-index` and `ctadl diff-query`: the merge, the naming of instructions by their
facts, and the canonical form of SARIF results. A failed proof fails the night:

```sh
nix build .#checks.aarch64-darwin.verus
```

For iterating on individual cases, run the harness directly — the dev shell
already carries the full regression toolchain on `PATH`:

```sh
cargo xtask regression --frontend pcode        # only the pcode/C cases
cargo xtask regression --filter ArrayFlow      # only cases whose name contains this
```

`--frontend` takes `pcode`, `jvm`, `dex`, `c`, `lua`, `jni`, `android-icc`, or `cil` (comma-separated, or
repeated) and defaults to all of them. It selects *before* anything runs, so
`--frontend pcode` never invokes the Java toolchain, `--frontend jvm,dex` never
starts Ghidra, and `--frontend lua` needs no external toolchain at all. `jni` is
the odd one out: its cases build both halves of a JNI boundary, so they need the
Java toolchain *and* Ghidra. Use it with `--filter` to narrow further:
`--frontend pcode --filter funcptr`.

`android-icc` discovers external benchmark specs under `tests/android-icc/`. Their APKs
come from the flake (`CTADL_ANDROID_ICC_APKS`, set in the dev shell); without it they report `SKIP`.

> **Note:** the `lua` frontend lowers its `tests/lua/` cases end to end, including
> table field-sensitivity, varargs, `ipairs`/`pairs` and `table.insert`, and
> metatable-based OOP (method calls resolve through the recovered `__index` hierarchy;
> instance fields flow across calls). All of them are expected to pass — there are no Lua
> XFAILs. `closure-flow` (a closure returned out of one function and called in another)
> needs call-target objects to propagate in the return direction;
> `tests/c/funcptrfactory.c` is the language-neutral regression guard on that rule.

Under the hood both paths invoke the `xtask` task runner (`xtask/src/`) over the
cases. The flake check above remains the canonical path and the one used in CI.

### Comparing every query with a baseline build

`nightly/scripts/ctadl-vs-baseline.sh` stands in for `ctadl`, so a change that should not
change any answer can be checked against every query the suite runs. The harness runs
whatever `$CTADL_BIN` names, and does not build `ctadl` when it is set:

```sh
: > /path/to/disagreements.log
CTADL_NEW_BIN=/path/to/new/ctadl \
CTADL_BASELINE_BIN=/path/to/baseline/ctadl \
CTADL_VS_BASELINE_LOG=/path/to/disagreements.log \
CTADL_BIN="$PWD/nightly/scripts/ctadl-vs-baseline.sh" \
  cargo xtask regression
test ! -s /path/to/disagreements.log
```

Each `query` is also answered by the baseline on the same index, and the two reports are
compared with `ctadl diff-query`; the script's header says what it runs and writes. A
disagreement appends a line to `$CTADL_VS_BASELINE_LOG` and fails the case. Some cases
expect a query to fail, and an XFAIL case expects its case to fail, so the log, not the
case list, is the verdict: the run agrees with the baseline when the log is empty.

## How discovery works
A test case = a source file paired with its config and the config's model file.
Drop the files in and they are picked up automatically; no list to edit.

The model file is the config's name with its extension replaced by `.ctadl`
(`foo.json` or `foo.json5` → `foo.ctadl`, `foo-query.json` → `foo-query.ctadl`),
and it is what the case passes to `ctadl query -m`. A config with no model file
beside it stops discovery with an error rather than being skipped.

Each case's model states its query, `query(each source -> each sink);`: one path
for each source and sink with a flow between them. A run answers one query, so
the files one `ctadl query` loads together hold exactly one `query` between
them (the discovery tests in `xtask/src/discovery.rs` check this for every
case). A `.bridge.ctadl`, which only `ctadl index` loads, holds none.

- **Java / DEX** — `tests/java/Foo.java` pairs with `tests/java/foo.json`, where
  the config name is the kebab-case of the class (`ArrayListIteratorFlow` →
  `array-list-iterator-flow.json`). A `.java` with no matching config is ignored.
- **Pcode / C** — `tests/c/foo.c` pairs with `tests/c/foo-query.json`, or falls
  back to a shared `tests/c/query.json` (and `query.ctadl`). The pair registers
  under *both* C frontends: a `pcode` case named `foo` and a tree-sitter `c` case
  named `C:foo`.

- **Lua** — `tests/lua/foo.lua` pairs with `tests/lua/foo-query.json`. A `.lua`
  with no matching config is ignored. Cases report as `Lua:foo`. Because Lua is a
  source-level frontend, SARIF regions carry source lines directly, so
  `expected_lines` are checked against the code-flow `startLine`s with no
  compilation, linemap, or disassembler in the loop.
- **JNI** — `tests/jni/Foo.java` pairs with its sibling `tests/jni/Foo.c` and the
  kebab-cased `tests/jni/foo.json`. All three are required. Cases report as
  `Jni:Foo`. This is the only two-import case kind: the `.java` is imported as a
  DEX, the `.c` as a pcode shared library, and the two are co-indexed as one
  project so the JNI bridge has both halves to join.

  Each pair also yields two packaging variants, which make exactly the same
  claims — so the set is a direct A/B on the importer alone:

  - `Jni:Foo+apk` packages both halves into one APK and imports it once, the way
    an ordinary Android app ships. It passes only if the APK importer finds,
    extracts, and disassembles `lib/<abi>` for itself.
  - `Jni:Foo+split-apks` packages each half into an APK of its own and imports
    both, the way an app bundle (or an XAPK download) ships. The native APK has
    no `classes*.dex` in it at all.

  A sibling `foo.bridge.ctadl` adds a third variant, `Jni:Foo+bridge`, which
  joins the boundary with a declarative `bridge` rule (loaded by `ctadl index -m`)
  under `--no-jni-bridge` instead of the built-in pass.
- **CIL** — `tests/cil/foo.cs`, or a directory `tests/cil/foo/` of `.cs` files
  built as separate assemblies, pairs with `tests/cil/foo-query.json5`. Cases
  report as `Cil:foo`. The query model is generated from the config's
  `expected_sinks` and `unexpected_sinks` (`Source()`/`SourceInt()` return the
  source, each named sink takes it in argument 0, and the query is
  `each source -> each sink`); an optional `tests/cil/foo-query.ctadl` adds
  rules of the case's own, and holds no `query`. See
  `xtask/src/cil/cases.rs`.

## Checks that are not taint cases

Not everything the suite reports comes from `tests/`. These families are written in Rust in the
`xtask` crate and folded into the same report, because they are expensive, or need a toolchain, or
both — the same reasons the taint cases are nightly:

- **`dex:*`** — `dex-reader` over the compiled samples (parse, line map, UTF-8 constants) and
  against `baksmali` as ground truth, plus `dex:apk`, which parses every `classes*.dex` in the
  real-world APK. Needs `javac`/`dx` for the sample-derived checks; `dex:apk` does not.
  `dex:opcodes-replay` judges dex-reader's `data_flow()` and `can_throw()` against ART's
  saved observations of every opcode (`xtask/tests/dex/opcodes-art.txt`); it needs `smali`.
- **`jvm:*`** — `jvm-reader` over the same samples compiled to `.class`/`.jar`. Needs `javac`.
  `jvm:asm-flow` compares jvm-reader's dataflow for every instruction with ASM's analyzer, over
  the samples, the Java cases in `tests/java` and a generated class that holds every opcode
  (`xtask/src/asm_flow/`). `jvm:opcodes` runs each opcode on the JVM, changing one input at
  a time, and checks that every input that changes an output is one jvm-reader lists as a source.
  Both need ASM (`asm-classpath`, from the flake).
- **`apk:*`** — `ctadl` itself, end to end, over that same real-world APK
  (`xtask/tests/dex/com.noto_54.apk`). Needs no toolchain at all: the APK is prebuilt and checked
  in, so all these need is the `ctadl` binary.
- **`cil:*`** — `cil-reader` held to Mono.Cecil (byte-identical dumps over Cecil's own test corpus
  and the compiled fixtures, against committed goldens and a live CecilDump), plus the flow layer,
  the `ctadl-cil` frontend and the default .NET models checked against .NET itself. Needs the Cecil
  checkout and the compiled fixtures (the dev shell and the flake check supply both); without them
  the checks skip. `xtask/src/cil.rs` lists each check.
- **`AndroidIcc:*`** — pinned external DroidBench/ICC-Bench APK specs under
  `tests/android-icc/`. Each spec names a flake-fetched APK, a model file, whether a flow is expected,
  and optional `intent_pair.parquet` counts.

The `apk:*` checks are where the analyzer meets a real app rather than a fixture: 6.4 MB, two
`classes*.dex`, some 50,000 functions. Importing it costs about 13 seconds, which is why they live
here rather than in `cargo test`. The import is done **once** and the checks below read the store
it wrote:

| Check | What it claims |
| --- | --- |
| `apk:import` | The app imports, the config records the language, format version, artifact path and content hash, and `ctadl inspect` decodes the stored program and reports functions in it. |
| `apk:no-native-libs` | This APK carries no `lib/<abi>` entries, so the native-library pass records no sub-imports and stages nothing — the path that must not need Ghidra. |
| `apk:model-check` | `ctadl query` against an import that was never indexed exits non-zero, reports which imports it checked and what the model's rule selected, and writes **nothing** into the store. |
| `apk:report` | `ctadl report` runs on the import, its first line names the static tier, the JSON carries every section a Java program has, four aggregate counts plus the site count of each dispatch kind are pinned to this APK, and nothing is written into the store. |
| `apk:report-invariants` | The report's numbers add up — the census sums to its total, the target split sums to the virtual sites, the dispatch kinds partition those sites and their per-kind edge, excess and RTA totals sum back to the pooled ones, every distribution is monotone, RTA never exceeds CHA, the edge shares are ordered, and removing the interface edges cannot grow the call graph — and two runs over one import are byte-identical. |
| `apk:reimport` | A re-import skips an unchanged artifact, and only an unchanged one: falsify the recorded hash and the same command re-imports; `--force` re-imports an unchanged one. |

They select with `--frontend dex` (the app is a Dex artifact) and, like `dex:apk`, self-skip when
no APK resolves. `cargo xtask regression --frontend dex --filter apk:` runs just these, and needs
nothing on `PATH` beyond a Rust toolchain to build `ctadl`.

`apk:report` is the only check in the suite that pins concrete analysis numbers rather than
properties. That is deliberate: it is what catches a silent change in what call resolution
resolves *to*, which no invariant can see. The per-dispatch counts are pinned for the sharper
version of the same reason: a frontend that stopped reading the invoke opcode would report
every virtual call under one kind, and every other assertion here would still pass. The constants live beside the check in
`xtask/src/apk.rs` with instructions for re-pinning them, and a commit that moves them should
say which frontend change did.

Because these drive the shipped binary rather than the library, they cover what a library-level
test cannot: argument wiring in `main.rs`, exit statuses, and the on-disk shape of the store. The
store paths they assert on are spelled out in `xtask/src/apk.rs` rather than imported from
`ctadl-ascent`, deliberately — a layout change should fail them loudly rather than follow along.

## Adding a Java/DEX test

1. Write `tests/java/Foo.java` with a `source()` and a `sink(...)` (see the
   existing cases). Keep it self-contained; co-located/inner classes are fine.
2. Write `tests/java/foo.json` (or `foo.json5`, which may carry comments), the
   known answer:

   ```json
   {
     "expected_lines": [20, 21, 22]
   }
   ```

3. Write `tests/java/foo.ctadl`, the query model passed to `ctadl query -m`, in
   Portcullis (`docs/portcullis.md`):

   ```
   source(F::return, kind = "UserInput") :-
     fun(F, name = "source", parent = "LFoo;");

   sink(F::arg(0), kind = "TaintedData") :-
     fun(F, name = "sink", parent = "LFoo;");

   query(each source -> each sink);
   ```

**Pass criterion (DEX):** the runner compiles to DEX, runs one query, and maps
each byte offset on a code flow back to a source line via the dex linemap. A
positive test passes if a code flow connects a source to a sink and **every**
`expected_lines` entry is among the mapped lines. An **empty** `expected_lines` makes it a *negative* test: it passes only if **no**
flow is reported (see `Reassignment.java` / `reassignment.json`).

**Pure copies drop out of the code flow.** The query collapses each pure copy
(`local = obj.data`, `local = arr[1]`, the body of a getter, setter or other
callee that only passes its argument through) onto what it copies, through the
`copy_alias` union-find (`compute_copy_alias` in
`ctadl-ascent/src/query_engine/mod.rs`). The copy's line then does not appear in
the code flow, though the taint still reaches the sink, so it does not belong in
`expected_lines`. A spec that leaves
such a line out says which one and points here.

## Adding a pcode/C test

1. Write `tests/c/foo.c` with functions matching the query's `source`/`sink`
   signature patterns.
2. Write a dedicated `tests/c/foo-query.json` holding `expected_lines`, and its
   model `tests/c/foo-query.ctadl`. `tests/c/query.ctadl`, the shared model, is
   the usual shape; each head has a second rule matching the function itself
   (`F = …`) as well as its `name`, which is how `ctadl migrate-models` spells a
   JSON name match on pcode and C:

   ```
   source(F::return, kind = "UserInput") :-
     fun(F, name = "source");
   source(F::return, kind = "UserInput") :-
     fun(F),
     F = "source";

   sink(F::arg(0), kind = "Output") :-
     fun(F, name = "sink");
   sink(F::arg(0), kind = "Output") :-
     fun(F),
     F = "sink";

   query(each source -> each sink);
   ```

   A `.c` with no `foo-query.json` falls back to the shared `tests/c/query.json`
   and `tests/c/query.ctadl` instead.

The same files also drive the tree-sitter `c` case; nothing extra is needed to
add one.

**Pass criterion (pcode):** addresses are mapped to lines with `addr2line`
(after subtracting Ghidra's `0x100000` base). The test **passes only if every**
`expected_lines` entry is found. On macOS, if Ghidra reports no tainted
instructions the case is **skipped** (cross-platform decompiler differences);
the strict check runs on Linux/CI.

**Pass criterion (c):** the tree-sitter frontend parses the source directly and
emits real source spans, so the reached lines are read straight off the SARIF
code-flow regions — no compiler, no Ghidra, no `addr2line`, and no macOS skip
(it runs identically everywhere). Like pcode, the case **passes only if every**
`expected_lines` entry is among the reached lines, a code flow connects a source
to a sink, and no `unexpected_lines` entry is reached. The `c` frontend is still
maturing, so a short quarantine list in `xtask/src/regression.rs`
(`C_KNOWN_FAILURES`) reports its current gaps as **XFAIL** instead of failing the
suite; every other `C:` case is enforced. Remove an entry once its case passes so
a later regression is caught. One case is quarantined today:

- `C:example` — `transfer(&x.b, y)` with the callee writing `out->d`. The address
  of a struct member has no spelling without struct layout, so `&x.b` is a copy of
  `x.b`, and the callee's write to `x.b.deref.d` never reaches the caller's `x.b.d`.
  See the `&s.f` entry of `docs/limitations.md`.

## Adding a JNI test

1. Write `tests/jni/Foo.java` with a `source()`, a `sink(...)`, and one or more
   `native` methods, plus `tests/jni/Foo.c` implementing them under their mangled
   `Java_…` names. Declare the JNI types locally (`typedef void *jstring;` and
   friends) rather than including `<jni.h>`: the regression check's SDK has no NDK,
   and only the arity and the dataflow shape matter.
2. Write `tests/jni/foo.json` and `tests/jni/foo.ctadl` exactly as a Java/DEX
   config and model. `expected_lines` and `unexpected_lines` there refer to the
   **Java** source; the optional `expected_native_lines` refers to the **C**
   source (see below).

**Pass criterion (JNI):** the DEX criterion above — a code flow connecting a
source to a sink, plus `expected_lines` and `unexpected_lines` through the dex
linemap, both checked against the lines the code flows visit. For these cases the
connected flow *is* the assertion that the bridge fired, since the Java half alone cannot carry the taint from the source to the sink. There is
no macOS self-skip.

`expected_native_lines` is the same known-answer claim on the far side of the
boundary: the addresses reported in the shared library are mapped back with
`addr2line` (exactly as a pcode case's are) and must cover every line listed. It
says the taint is where it should be *in the artifact it should be in*, which the
Java-side claims cannot: those hold as soon as a flow exists at all.

A path crosses the call into the library on the callee's summary, so a flow that returns to
Java shows only the Java calls and no address in the library. So each case's model also makes
the argument of a native `keep()` call a sink, and `expected_native_lines` names that call: a
path reaches it only if the taint crossed into the library, and it ends at the call's address.

Only a native *call site* can be named this way. A body that writes the tainted value straight
into a global carries the flow just as well but has no call to put a sink on, which is why the
C halves pass the value through a small `keep()` helper: the call is the line the case asserts
on.

Shape the case so no per-function propagation model could fake it. `JniFlow` is
the worked example: the taint enters one native function, survives in a native
global, and leaves through a *different* one, so nothing short of a real link
across the boundary produces the answer. `JniArgShift` pins the argument shift
itself — the same instance native is called twice, once with the taint in the
argument the implementation returns and once with it in the argument the
implementation drops, so an off-by-one in the port map flips both assertions.

## Asserting that a line stays clean

Any case, in any frontend, may add an optional `unexpected_lines` array naming
source lines that must carry **no** flow:

```json
{
  "expected_lines": [26, 31],
  "unexpected_lines": [30]
}
```

The case fails if a flow reaches any line listed there, and the key may be
omitted entirely by cases that make no such claim.

Use it whenever the point of a case is precision rather than reachability --
that taint stopped where it should have. `expected_lines` alone cannot express
this: neither pass criterion above objects to *extra* lines being tainted, so a
case that merely leaves the clean line unlisted keeps passing if that line later
becomes tainted. `globalstruct.c` is the worked example: it writes `g_pair.a`
and sinks both fields, so the sink on the untouched `g_pair.b` is the whole
point of the test and is named in `unexpected_lines`.

An **empty** `expected_lines` (the DEX/JVM negative test) already asserts that
nothing flows at all, which subsumes any `unexpected_lines`.

## Asserting a step's message

A PHP, Lua or tree-sitter C case may add an optional `expected_steps` array:
code-flow step messages, each of which some step of the run must say exactly.

```json
{
  "expected_lines": [11, 12],
  "expected_steps": ["source $secret in get"]
}
```

Use it for a step with no line to assert, such as the `source` step where a
function reads a global source. The Pcode case of a `.c` file ignores the key,
since the binary names the global differently. The `global-source-step` cases
are the worked examples.

## SARIF validation

Every case also validates the SARIF it emitted with `checksarif`
(`nix/sarif-multitool/checksarif.nix`), which checks a file against the SARIF
2.1.0 schema and the SARIF Multitool's rule set. A file that draws any `error`
or `warning` diagnostic fails its case whatever the taint answer was: a log a
consumer cannot read is a defect on its own. The report lists every diagnostic
and the path to the validation log, which is left in the case's scratch
directory as `checksarif-log.sarif`.

This is the one check the known-failure lists (`JVM_KNOWN_FAILURES`,
`C_KNOWN_FAILURES`) cannot demote to XFAIL. Those lists exist for a frontend's
*taint results*, which the shape of the log says nothing about.

Rules are configured in `nix/sarif-multitool/sarif-validation.xml`. A rule that
cannot apply to a binary/bytecode analyzer belongs there, turned off with a
comment saying why -- `SARIF2017` is the worked example: it asks every result
location for a `region.startLine`, and results here point into a `.jar`/`.dex`
by byte offset or into an executable by address. Keeping the exceptions there
rather than in `xtask` keeps "checksarif says nothing" as the pass criterion,
whether it is the suite running it or a person.

`checksarif` is a .NET tool that only the Nix environments supply; both paths
under [Running](#running) have it. A suite run from a shell without it prints a
warning and skips the validation rather than failing every case.

## Notes

- Each case runs in its own scratch directory under `$TMPDIR`; nothing is
  written back into `tests/`.
- Cases are independent — one failure does not abort the rest; every case is run
  and the final line reports `N passed, M skipped, K failed`.
- The runner expects its tools (`ctadl`, `dex-reader`, `javac`, `dx`, `gcc`,
  `addr2line`, Ghidra, `checksarif`) on `PATH`. The flake check in [Running](#running) builds
  and supplies all of them; the dev shell carries the same toolchain for local
  iteration.
- `scripts/*.py` are unused by the current suite and kept only for reference.
