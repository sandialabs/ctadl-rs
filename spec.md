# Validating a producer-made native import: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines the intent into requirements and a design for `ctadl check`, a
validator that tells an outside producer (an LLM) whether the native-code input it made is
usable, and what exactly to fix when it is not. It must stay consistent with `docs/spec.md`
(N3 "no silent loss", N7 "clear errors") and `docs/ir.md` (the IR and its verifier). It does
not sequence the work.

## Background: what exists today

Citations are against `origin/main` at `d61c9cfb7`. The probe runs below used a release
`ctadl` built from it, on inputs written for the purpose.

### What a native "index" or "project" is in ctadl

The user's "index" or "project" maps onto three things in the store (`docs/spec.md` §2, §4.6):

- An **import**: one artifact lowered to IR, in `<store>/imports/<name>/`
  (`ctadl-import/src/project.rs:1088`). It holds `import_config.json` (name, language,
  artifact file, content hash, format version `18`, status `done`; `project.rs:139`,
  `project.rs:332`), `ir-program.bitcode` (the `ctadl_ir::Program`: magic `ctadlPF1`, then
  length-prefixed frames of `bitcode`-encoded globals and functions;
  `ctadl-ir/src/cir/encode.rs:16`), `ir-vmt.bitcode` (the `VirtualMethodTable`: name table and
  dispatch kind; `ctadl-ir/src/cir/call.rs:335`), `source-info/` (five parquet tables mapping
  span ids to byte ranges or addresses in the artifact; `source-info/src/parquet_io.rs:251`),
  and, depending on the frontend, `notifications.sarif`, `jni-registry.json` and a pcode
  `facts/` directory.
- A **project**: `<store>/projects/<name>/project_config.json`, a list of import names
  (`project.rs:805`). `ctadl index NAME` with no imports indexes the import of that name and
  its sub-imports (`ctadl-ascent/src/main.rs:1246`, `project.rs:843`).
- An **index**: the project's `index/` directory, parquet facts and summaries written by
  `ctadl index` (`ctadl-ascent/src/cli/mod.rs:1016`), read by `ctadl query`.

Nothing outside a frontend writes an import: `save_program_info`
(`ctadl-import/src/store.rs:45`) is the one writer, so a producer makes an import by writing an
artifact some frontend reads and running `ctadl import`.

### How a native import is produced

`ctadl import` picks a frontend by `--language` or by detection (`main.rs:1470`). Of the routes
open to a producer for native code:

| Route | What the producer writes | Native default models | JNI linking | Locations | Fit for a producer |
| --- | --- | --- | --- | --- | --- |
| Pcode | nothing: `ctadl import` runs Ghidra on a binary (`frontends/ctadl-pcode/src/lib.rs:103`) and lowers its `facts/` tables (`lib.rs:133`) | yes | yes: `Dispatch::Native` | binary addresses | only by imitating Ghidra's tab-separated fact tables in the store and setting `CTADL_REUSE_FACTS` (`frontends/ctadl-pcode/src/ghidra.rs:192`), a developer escape hatch |
| C | a directory of preprocessed `.c`/`.h` files (`frontends/ctadl-c/src/lib.rs:1476`) | yes, by language (`ctadl-ascent/src/models/mod.rs:194`) | no: table is `Dispatch::Unknown` (`call.rs:808`, `ctadl-ascent/src/languages/jni.rs:711`) | file, line, column | good: C is easy to write; the frontend's lowering conventions stand between the text and the IR |
| Flowy | a `.tnt` file in the IR's own test language (`docs/flowy.md`; detected at `main.rs:1511`) | no (`models/mod.rs:194`) | no | file, line, column of the `.tnt` | good: the text is the IR one-to-one, with a documented grammar (`frontends/ctadl-flowy/src/parse.rs:174`); framed as a test language, with sources and sinks written inline |

`ctadl inspect --dump-ir` prints IR (`main.rs:355`), but nothing reads that text back; the
only text parsers are Flowy's and Portcullis's. There is no JSON or text form of an import.

JNI links a Java `native` method to a native function named `Java_<mangled class>_<mangled
method>[__<mangled descriptor>]` (`jni.rs:43`), or by a `RegisterNatives` table, and only in an
import whose method table is `Dispatch::Native`, which only pcode builds. A C or Flowy import
links only through a hand-written bridge model (`docs/jni.md`).

### What checks exist

- **IR verifier.** `CirVerify` (`ctadl-ir/src/cir/verify.rs:217`) is the executable definition of
  a well-formed program (`docs/ir.md` "Well-formedness"). It collects every error
  (`ctadl-ir/src/cir/mod.rs:1767`) of 21 kinds (`verify.rs:18`): unnamed or duplicate function,
  parameter, local or global index out of range, goto to a block that does not exist, empty
  goto, missing terminator, return arity, access path not normal, void access path, address
  destination, misplaced `value(..)`, versioned global, copy, call result or phi into a global,
  `#value` as a field, empty field name, store defining its base in SSA.
- **Where it runs.** Only at import, in `save_program_info` (`store.rs:51`), followed by
  `VirtualMethodTable::check_names` (`store.rs:52`, `call.rs:866`), which stops at the first
  problem. `ctadl index` does not verify what it loads (`store.rs:136`): it checks the import's
  format version and `done` status (`project.rs:464`, `store.rs:119`), decodes, and trusts the
  IR. After SSA it calls `FunctionData::verify().unwrap()` (`ctadl-ir/src/ssa/mod.rs:484`), a
  panic on failure.
- **What the verifier does not check.** A direct call names its callees as strings
  (`CallEdges`, `call.rs:227`); a name no function has is interned as a new, body-less function
  (`ctadl-index/src/facts.rs:2253`). Argument count against the callee's parameters, result
  count against its return arity, span ids against the source info, and anything across the
  imports of a project are unchecked. Two imports that define one function name merge into one
  function silently (`facts.rs:2253`); globals of one name are shared and only logged
  (`cli/mod.rs:1981`).
- **Index notifications.** After the fixpoint, `ctadl index` writes `CTADL0110`
  (indirect call with no target, warning) and `CTADL0111` (call to a function with no body and
  no model, note) to `notifications.sarif` (`cli/mod.rs:291`). Notification levels are only
  `Note` and `Warning` (`ctadl-import/src/notifications.rs:330`), and the file always records
  success (`notifications.rs:557`): nothing in an import or index notification fails a run.
- **Frontend checks.** Flowy stops at its first parse or compile error, with `line:col`
  (`frontends/ctadl-flowy/src/lib.rs:272`, `lib.rs:943`); verifier errors after it are all
  listed but carry no line. C recovers from tree-sitter syntax errors with log warnings and no
  notification (`frontends/ctadl-c/src/lib.rs:1079`, `ctadl-frontends/src/lib.rs:242`);
  `CTADL_ERROR_ON_AST` makes them errors. Pcode facts are checked for version, row width and
  integers (`readers/pcode-reader/src/lib.rs:384`, `readers/pcode-reader/src/table.rs:173`),
  not for references: `FactConsistency` is never raised (`readers/pcode-reader/src/error.rs:22`),
  a block of an unknown function is dropped silently (`readers/pcode-reader/src/lib.rs:645`),
  and a varnode with no data panics (`frontends/ctadl-pcode/src/lib.rs:1848`).
- **Closest prior art.** `ctadl query` with `--models` and no index checks model files against
  imports and reports every problem, as SARIF notifications, rather than stopping at the first
  (`ctadl-ascent/src/cli/model_check.rs:1`, `ctadl-ascent/src/query_engine/formatter.rs:488`).
  `diff-index` and `diff-query` exit 0, 1 or 2 (`main.rs:81`). No `ctadl check`, `lint`, or
  `verify` subcommand exists (`main.rs:30`).

### What ctadl says today on malformed input

| Input | Command | Exit | What ctadl says |
| --- | --- | --- | --- |
| `.tnt`, missing `;` | import | 1 | `flowy error` / `parse error` / `error at 4:3: expected ";"` |
| `.tnt`, `goto nowhere;` and two `def f` | import | 1 | only the first: `4:3: goto refers to nonexistent block: 'nowhere'` |
| `.tnt`, two `def f` | import | 1 | `ir verification error` / `> multiply-defined function: 1` (an index, no name, no line) |
| `.tnt`, `return;` in a function of arity 1 | import | 1 | `inconsistent returns in function 'f': expected 1 got 0` (no line) |
| `.tnt`, `b = not_defined(a);` | import, index | 0 | import silent; index: `CTADL0110` warning `main: 1 indirect call(s) with no target, such as the call through %L5_0` (the typo's name does not appear) |
| `.tnt`, `f(a)` and `f(a, a, a)` for `def f(x, y)` | import, index | 0 | nothing |
| `.tnt`, `ptr<missing_fn>` | import, index | 0 | import log `warning: function 'missing_fn' is not defined`; index `CTADL0111` note |
| C, `return x + ;` | import | 0 | two log warnings: `function f: tree-sitter parse-recovery output in this body is not analyzed` and `tree-sitter reported syntax errors ... (is the input already preprocessed?)` |
| C, call to an undeclared function | import, index | 0 | index `CTADL0111` note `undeclared has no body and no model; 1 call(s) to it do nothing` |
| import, `ir-program.bitcode` truncated or random | index | 1 | `decoding program: <file>` / `bitcode error` / `bitcode error` |
| import, `ir-vmt.bitcode` missing | index | 1 | `reading vmt: <file>` / `i/o error` / `No such file or directory` |
| import, format `17` | index | 1 | `import 'badver' was created by an incompatible version of ctadl (import format 17, this build expects 18) ... re-import it` |
| import, `import_config.json` cut short | index | 1 | `deserializing import config: <file>` / `json serialization error` / `EOF while parsing a value at line 2 column 0` |

### How far this meets the intent, and what is missing

The verifier is a real validator for one class of hard error, and the format and status checks
give good messages. Missing:

1. **One command a producer runs** that answers "is this usable", with an exit status and
   machine-readable findings. Today the answer is spread over import errors, log lines and
   `notifications.sarif` notes, and a clean exit does not mean usable.
2. **Locations and fixes.** Verifier errors name a function (once by index) but not the line in
   the producer's input, and say nothing about how to fix them.
3. **All errors at once.** Flowy and `check_names` stop at the first.
4. **Opaque decode errors.** `bitcode error` is exactly the "bad index" the intent rejects.
5. **Unchecked references.** Dangling callee names, dangling `ptr<F>`, arity mismatches, a
   read of a variable nothing writes as a callee, span ids that resolve to nothing, and
   same-name functions merged across imports are silent or a note.
6. **No trust at load.** `ctadl index` does not verify what it decodes; a bad program panics
   (`ssa/mod.rs:484`, `ctadl-ascent/src/codegen/mod.rs:1323`) instead of reporting.
7. **Native fidelity of the producer routes.** The two text routes get no native default models
   (Flowy) and no JNI linking (both); see C2.

## Terms

| Term | Meaning |
| --- | --- |
| **Producer** | Whatever writes the input ctadl imports for native code: an LLM, its scripts, or a person. |
| **Producer input** | The file or directory the producer hands to `ctadl import`: a `.tnt` file, a C directory, or a binary (C1). |
| **Finding** | One problem `ctadl check` reports: an id, a level, a message, a fix, and a location. |
| **Hard error** | A finding that makes the input not usable: ctadl cannot import it, index it, or query the index. |
| **Warning** | A finding on a usable input that loses flows, coverage or traceability: ctadl runs, but the results miss or misplace something. |
| **Usable** | Imports, indexes and can be queried, with no hard error. Warnings are allowed. |

## Requirements

### The command

- R1. **One command.** `ctadl check TARGET` validates a producer input, an import, or a project,
  and reports every finding it can find in one run.
- R2. **Targets.** `TARGET` is a producer input (file or directory, frontend chosen as
  `ctadl import` chooses it, with `--language`), an import name, or a project name. A producer
  input is imported into a scratch store that the check removes, so a check never changes the
  user's store.
- R3. **Exit status.** 0 when usable, 1 when not usable (one or more hard errors), 2 when the
  check itself could not run (bad arguments, unreadable store). `--deny-warnings` makes any
  warning exit 1.
- R4. **Output.** Text on stdout by default, one finding per block; `--format json` writes one
  JSON document (D6). Both list hard errors first, then warnings, then notes, each group in a
  fixed order (input location, then id), so two checks of one input print the same output.
- R5. **Bounded output.** A check that fires at many sites reports one finding per check per
  function, with the count and at most `--limit` sites (default 5), and a project-wide total.
  No check is dropped to fit the limit.
- R6. **Trial index.** By default the check indexes the target under a time limit and a memory
  limit (`--index-timeout`, `--index-memory-limit`, defaults in D5), and reports what the index
  finds (D4). `--no-index` skips it. A trial index never writes into the user's store.

### Findings

- R7. **Every finding** has: a stable id `CTADL02xx.<kebab-name>` (or an existing `CTADL01xx`
  id where one already names the problem), a level (`error`, `warning`, `note`), a message that
  says what is wrong in the input's own names, a location, and a fix: one sentence saying what
  to change in the producer input.
- R8. **Locations.** A finding is located in the producer input when the IR element has a span:
  file, line and column for text, address for a binary. It is also located in the IR: import,
  function name, block, statement index. A finding with neither says why.
- R9. **No generic messages.** No finding's message is a type name or a library's bare error
  text (`bitcode error`, `flowy error`, `i/o error`, `ir verification error`). The library's
  text, where useful, is kept as detail after the message.
- R10. **Hard errors** are exactly the checks D3 lists as `error`; every one is something that
  today fails, panics in, or produces a meaningless `ctadl import`, `ctadl index` or
  `ctadl query`.
- R11. **Warnings** are exactly the checks D3 lists as `warning`; every one is something that
  today runs but loses flows, coverage or locations, silently or as a note.

### The rest of ctadl

- R12. **Same message everywhere.** `ctadl import` and `ctadl index` fail on a hard error with the
  message, location and fix `ctadl check` gives for it, not with a different or vaguer one.
- R13. **No panic on bad input.** `ctadl index` verifies every program it decodes before using it
  and fails with the findings instead of panicking. A panic that still escapes during
  `ctadl check` is caught and reported as a hard error naming the import and function, never as
  a bare backtrace.
- R14. **Flowy collects.** A `.tnt` input reports every compile error it can recover from in one
  run, not only the first, each with `line:col`.
- R15. **Unchanged.** For an input with no hard error, `ctadl import`, `ctadl index` and
  `ctadl query` produce the same imports, indexes, SARIF and exit status as before. Existing
  notification ids keep their meaning.
- R16. **Documented.** A producer guide in `docs/` says which input to write (C1), what makes it
  usable, how to run `ctadl check` in a loop, and lists every finding id with its fix;
  `docs/spec.md` gains `ctadl check` under Inspection, and N7 cites it.
- R17. **Cost.** Without the trial index, a check of an import takes time linear in the size of
  its IR and memory within that of loading it; the trial index is bounded by its limits.

## Design

### D1. The command and its stages

`ctadl check` is a new subcommand in `ctadl-ascent/src/main.rs` beside `inspect` and `report`,
with its logic in a new `ctadl-ascent/src/cli/check.rs`. It runs stages in order, each adding
findings to one list; a stage runs only if the stages it needs passed:

1. **Input** (producer input only): run the frontend into a scratch store under `$TMPDIR`.
   Frontend errors become findings (D3 `input-*`), collected where the frontend can recover.
2. **Store**: for each import of the target, load `import_config.json`, the method table, the
   program, and the source info (`SourceInfoMode::Read`, which `ctadl index` skips). Each load
   failure is one hard error (D3 `import-unreadable`); the other imports go on.
3. **IR**: run the verifier on each decoded program with `Program::verify`
   (`ctadl-ir/src/cir/mod.rs:1767`), and the name-table check, then the reference checks of D3
   over the project as a whole.
4. **Trial index** (R6): the ordinary `cli::index` code, writing into the scratch store, inside
   `catch_unwind`, with the limits of D5; its notifications become findings (D4).

Model checking stays where it is (`ctadl query --models` with no index); `ctadl check` does not
read model files, except that the trial index loads the default models as `ctadl index` does,
so `call-without-body` means what it means at index time.

### D2. Locations and messages

A `Finding { id, level, message, fix, location: Location, detail: Option<String>, count: u64,
sites: Vec<Location> }`, where `Location` has optional `file`, `line`, `column`, `address`,
`import`, `function` (by name), `block`, `statement`. The IR side comes from the verifier's
`cir::Location` (`ctadl-ir/src/cir/mod.rs:909`), with the function index turned into its name;
the input side from the statement's span (`Statement::source_info`, `mod.rs:316`) through
`SourceInfo::resolve` (`source-info/src/source_info.rs:31`), with line and column computed from
the artifact file as the SARIF formatter does. Verifier errors gain the block and statement they
lack today (`InconsistentReturns`, `MultiplyDefinedFunction`, `NoTerminator`), and
`MultiplyDefinedFunction` gains the name.

Message form: what, in the input's names, then where. The fix is a separate field, not a clause
of the message, so a producer can act on it alone. Text output:

```text
error[CTADL0203.goto-unknown-block] x.tnt:4:3 (function main, block s, statement 1)
  goto refers to block 'nowhere', which function main does not define
  fix: define a block labeled 'nowhere' in main, or change the goto to one of: s, t
```

### D3. The checks

Hard errors (`error`). Each is today an import failure, an index failure, a panic, or an index
with nothing in it.

| Id | Fires when | Message (example) | Fix (example) |
| --- | --- | --- | --- |
| `CTADL0201.import-unreadable` | an import is missing, unfinished, of another format, or its config, method table, program or source info cannot be read or decoded | `ir-program.bitcode of import 'x' cannot be decoded: frame 3 of 7 ends after 100 of 2048 bytes; the file is truncated or corrupt` | `re-run ctadl import on the producer input; do not write store files by hand` (the existing format and unfinished messages, `project.rs:464`, `store.rs:119`, are kept) |
| `CTADL0202.input-syntax` | the frontend cannot parse the producer input: a Flowy parse error, a pcode fact row of the wrong width | `syntax error: expected ';' after the statement` at `x.tnt:4:3` | `end the statement on line 3 with ';'` |
| `CTADL0203.goto-unknown-block` | a goto names a block the function lacks (Flowy compile error, verifier `BlockDoesNotExist`, `EmptyGoto`, `NoTerminator`) | `goto refers to block 'nowhere', which function main does not define` | `define the block, or goto one of: <labels>` |
| `CTADL0204.duplicate-function` | two functions of one import share a name (verifier `MultiplyDefinedFunction`, `UnnamedFunction`), or the name table lists one twice or misses one (`check_names`) | `function 'f' is defined twice, at x.tnt:1:5 and x.tnt:2:5` | `rename one, or delete one of the two definitions` |
| `CTADL0205.dangling-variable` | a statement names a parameter, local or global that does not exist (verifier `ParameterDoesNotExist`, `LocalDoesNotExist`, `GlobalOutOfRange`), or a pcode varnode with no data (today a panic, `frontends/ctadl-pcode/src/lib.rs:1848`) | `statement reads parameter 3, but function f has 2 parameters` | `add the parameter to f, or read an existing one` |
| `CTADL0206.return-arity` | a `return` carries a different number of values than the function's return arity (verifier `InconsistentReturns`) | `return in f carries 0 values, but f is declared to return 1` | `return a value, or declare f with no result` |
| `CTADL0207.malformed-access-path` | an access path the IR forbids (verifier `NotNormal`, `VoidPath`, `AddressDestination`, `MisplacedValue`, `ValueSpelledAsField`, `EmptyField`, `StoreDefinesBase`) | `void access path p.#value.f: nothing follows #value` | per kind, from `docs/ir.md` S2–S5 |
| `CTADL0208.global-rebound` | a global is copied into, bound to a call result, a phi operand or versioned (verifier `CopyIntoGlobal`, `CallResultIntoGlobal`, `PhiOverGlobal`, `VersionedGlobal`) | `global g is assigned whole at x.tnt:2:34` | `write a location below it, such as g.deref or g.f` (Flowy's message today) |
| `CTADL0209.index-limit-exceeded` | a parameter or return index does not fit the fact tables' `i16` (today an `unwrap` panic, `ctadl-ascent/src/codegen/mod.rs:941`) | `function f has 40000 parameters; at most 32767 are supported` | `split the parameters, or pass the rest through memory` |
| `CTADL0210.no-code` | no function in the target has a body | `no function of import 'x' has a body, so there is nothing to index` | `give at least one function a body` |
| `CTADL0211.index-failed` | the trial index failed or panicked | `indexing failed in function f: <panic or error text>` | `this input property is not checked yet; report it with the input` |

Warnings (`warning`). Each today runs, silently or with a note, and loses flows, coverage or
locations.

| Id | Fires when | Message (example) | Fix (example) |
| --- | --- | --- | --- |
| `CTADL0220.undefined-callee` | a direct call names a function no import of the project defines or declares | `call in main at x.tnt:5:7 to 'recieve', which no function defines` | `define or declare 'recieve', or correct the name (did you mean 'receive'?)` |
| `CTADL0221.call-without-body` | a callee is declared with no body and no model touches it (the `CTADL0111` condition, read before indexing) | `'recv' has no body and no model; 3 calls to it do nothing, such as the one in main at x.tnt:4:7` | `give 'recv' a body, or add a propagation model for it` |
| `CTADL0222.call-arity` | a direct call passes a different number of arguments than the callee has parameters, or binds more results than its return arity | `call in main at x.tnt:5:7 passes 1 argument to 'f', which takes 2; parameter y gets nothing` | `pass 2 arguments, or change f's parameters` |
| `CTADL0223.undefined-function-reference` | `ptr<F>` (a `FunctionPtr` object) names a function the project lacks | `ptr<missing_fn> in f at x.tnt:5:7 names no function` | `define missing_fn, or correct the name` |
| `CTADL0224.call-through-unwritten-variable` | an indirect call's callee is a local nothing in the function writes (Flowy's lowering of an undefined bare name, `docs/flowy.md:158`) | `call in main at x.tnt:4:7 goes through 'not_defined', which nothing assigns; it calls nothing` | `define a function 'not_defined', or assign a ptr<F> to it first` |
| `CTADL0225.unreachable-blocks` | blocks no chain of gotos from the entry block reaches; indexing drops them (`ctadl-import/src/store.rs:59`) | `function f has 2 blocks the entry block cannot reach (b3, b4); they are not analyzed` | `add a goto to them, or delete them` |
| `CTADL0226.missing-location` | a statement or global has no span, or one the source info cannot resolve or that falls outside its file | `12 statements of f have no location, such as statement 3 of block b0` | `record a span for every statement; see docs/frontends.md` |
| `CTADL0227.function-merged-across-imports` | two imports of a project define (with bodies) one function name, which the index merges into one function (`ctadl-index/src/facts.rs:2253`) | `'init' has a body in imports a and b; the index merges them into one function` | `rename one (qualify it by its library, as a C static is by its unit)` |
| `CTADL0228.jni-unlinked` | a `Java_…` function in an import that cannot link (its table is not `Dispatch::Native`), or one that links no Java `native` method of the project, or a Java `native` method no native function implements; the JNI log lines of `jni.rs:911`–`jni.rs:1220` | `Java_com_x_Y_f is not linked: import 'lib' is Flowy, and only native imports link` | depends on cause (C2) |
| `CTADL0229.input-recovered` | the frontend dropped damaged input and went on: C parse recovery, a pcode unsupported mnemonic, a pcode block of an unknown function (`readers/pcode-reader/src/lib.rs:645`) | `function f at a.c:1:1: the parser could not read 'return x + ;', and the body after it is not analyzed` | `fix the syntax; ctadl expects preprocessed C` |

Notes (`note`): one summary, the counts of functions with and without bodies, calls, resolved
indirect calls, and whether the trial index reached its fixpoint; and `CTADL0230.global-shared`,
a global two imports declare, which they then share (`docs/ir.md` G3), since that is often
intended.

The IR checks run once per program, in time linear in its statements, with hash tables of the
project's function names and, per function, its written locals; R17.

### D4. Findings from the trial index

The trial index reports through its notifications, which `ctadl check` maps: `CTADL0110`
(unresolved indirect call) as a warning, located; `CTADL0114` (index stopped at a limit) as a
warning whose fix is to reduce the input or raise the limit; `CTADL0115` (heavy function) as a
note. `CTADL0111` is not repeated: D3's `call-without-body` already reports it, before indexing.
The trial index loads the default models for the import's language, so a callee a default
native model covers is not reported.

### D5. Limits and scratch store

The scratch store is a fresh directory under `$TMPDIR`, removed on exit unless `--keep-store
DIR` names one to keep. It holds the scratch import (producer-input targets) and the trial
index's project, which reads the user's imports by name for import and project targets.
Default trial-index limits: 120 seconds and the smaller of 8 GiB and half of physical memory.
A trial index that stops at a limit is a warning, not an error: the index is saved and
queryable (`docs/spec.md` N3).

### D6. JSON output

```json
{"target": "x.tnt", "usable": false,
 "counts": {"error": 1, "warning": 2, "note": 1},
 "findings": [{"id": "CTADL0203.goto-unknown-block", "level": "error",
   "message": "...", "fix": "...", "detail": null,
   "location": {"file": "x.tnt", "line": 4, "column": 3, "import": "x.tnt",
                "function": "main", "block": "s", "statement": 1},
   "count": 1, "sites": []}]}
```

The ids are the descriptor ids of `ctadl-import/src/notifications.rs`, so a finding that a later
`ctadl index` also reports carries the same id there. The document's field names and the ids are
the stable contract; message text is not.

### D7. Import and index reuse the checks

The finding type and the IR checks live in `ctadl-import` (beside `store.rs`), so
`save_program_info` and `load_import` produce the same findings `ctadl check` reports, and their
`Error` variants (`ctadl-import/src/error.rs:38`, `error.rs:73`) carry and print them (R12).
`load_import` runs `Program::verify` after decoding (R13); the parallel verifier already exists
for programs the size of large apps (`ctadl-ir/src/cir/mod.rs:1778`). `ctadl import` and
`ctadl index` still fail only on hard errors; warnings found there go to `notifications.sarif`
as they do today, so R15 holds.

### D8. Flowy collects errors

Flowy's compiler (`frontends/ctadl-flowy/src/lib.rs`) collects compile errors per function and
goes on to the next function, rather than returning at the first `?`; the parser recovers at the
next `def` after a parse error, reporting at most one parse error per definition. Verifier errors
gain the statement's span, so they print `line:col` too.

## Concerns

Each is open; the spec assumes its recommendation until it is settled.

- C1. **Which artifact the producer writes.** The intent says the LLM may produce the index "in
  any way it chooses", and the ticket asks which artifact that is. Options:
  - (a) **Flowy `.tnt`.** Exists; documented grammar; `line:col` errors; the text is the IR one
    to one, so a finding maps to the line the LLM wrote. But it is framed as the IR's test
    language (sources and sinks are written inline, `docs/flowy.md:1`), gets no native default
    models (`ctadl-ascent/src/models/mod.rs:194`), no JNI linking, and its locations are lines
    of the `.tnt`, not addresses in the binary.
  - (b) **C source.** Exists; LLMs write C well; native default models apply. But the C
    frontend's conventions stand between what the LLM wrote and the IR, so a finding's fix is
    less direct; no JNI linking; locations are lines of the C, not addresses.
  - (c) **Pcode fact tables.** Native, JNI-linked, located by address. But the producer must
    imitate Ghidra's ids and address spaces, the tables are an internal format, and the only way
    in is the developer escape hatch `CTADL_REUSE_FACTS` (`frontends/ctadl-pcode/src/ghidra.rs:192`).
  - (d) **A new text or JSON form of an import** (IR, method table and source info with
    addresses). Full fidelity, including `Dispatch::Native`, but a new public format to define,
    document and keep in step with the IR.
  - (e) **Not choose:** validate whatever import results, by any route.

  Recommendation: (e) for the validator, which is how this spec is written (every check but
  `input-*` works on the IR, whatever wrote it), and (a) as the route the producer guide (R16)
  recommends, with the native gaps of C2 closed. Flowy is the only route where every finding
  points at a line the LLM wrote and the fix is in the IR's own terms. (d) is the stronger long
  term answer if Flowy's test-language framing gets in the way; it would add a frontend, not
  change this spec's checks.

- C2. **Native fidelity of the Flowy (or C) route.** A native import needs, beyond what Flowy
  has: native default models (`models/mod.rs:194` consults the method table and language);
  JNI linking (`jni.rs:711` requires `Dispatch::Native`); and locations in the binary.
  Options: (a) a flag, `ctadl import --native-abi <abi> -l flowy`, that builds the method
  table as `Dispatch::Native` from the function names and marks the import native, with no
  change to the language; (b) a directive in the `.tnt` itself (a first line such as
  `// ctadl: native arm64-v8a`); (c) leave the gaps, and have `CTADL0228.jni-unlinked` say so.
  For addresses: (a) a statement annotation in Flowy, such as `@0x1f40`, recorded as the span's
  address; (b) none: locations stay `.tnt` lines, and the LLM puts addresses in comments.
  Recommendation: flag (a), since it keeps Flowy's grammar unchanged and `--native-abi`
  already exists for APKs; defer addresses to a later intent, since locations in the `.tnt`
  are enough to fix the input, and say in the guide that results point at `.tnt` lines.

- C3. **An undefined bare callee in Flowy.** `b = not_defined(a);` is, by Flowy's definition,
  an indirect call through a local nothing writes, so it does nothing (`docs/flowy.md:158`), and
  the semantics tests rely on that. For a producer it is almost always a typo or a missing
  definition. Options: (a) keep the semantics and warn (`CTADL0224`); (b) make it an error in
  `ctadl import` but not in the test harnesses; (c) make it a direct call to a new body-less
  function, like C's auto-declaration. Recommendation: (a): one meaning for the language, and the
  warning names the variable and suggests the function.

- C4. **The trial index by default.** Only an index proves "ctadl can index it", and only the
  index finds unresolved indirect calls and limit stops. But on a large input it costs time and
  memory (`docs/spec.md` N1), while the IR checks take seconds. Options: (a) on by default with
  the limits of D5, `--no-index` to skip; (b) off by default, `--index` to run it. Recommendation:
  (a), since an LLM loop wants the full answer and the limits bound the cost; revisit if checks
  of real inputs are slow.

- C5. **JSON or SARIF.** Everything else ctadl writes for machines is SARIF, and a SARIF file of
  notifications would reuse `notifications.rs`. But a producer in a loop wants the fewest tokens
  and fields that say what to fix, which SARIF spreads over `message`, `locations`,
  `properties` and descriptors. Options: (a) the JSON of D6; (b) SARIF, with `fix` as a property;
  (c) both. Recommendation: (a), with the ids shared with `notifications.sarif` (D6) so the two
  agree.

- C6. **What fails the exit status.** Warnings mean "usable but lossy", and the intent says the
  index need not be perfect. Options: (a) exit 0 with warnings, `--deny-warnings` for strict
  loops (R3); (b) exit 1 on any warning; (c) exit 0, 1 for warnings only, 2 for errors.
  Recommendation: (a): exit status answers "usable", and an LLM loop that wants fewer warnings
  reads the JSON.

- C7. **Pcode facts in scope.** If a producer writes fact tables (C1 (c)), today's reader panics on
  a dangling varnode and drops blocks silently. Options: (a) turn the panic into
  `CTADL0205.dangling-variable` and the drops into `CTADL0229.input-recovered`, without
  documenting fact tables as a producer format; (b) also check every cross-table reference and
  document the format; (c) leave pcode as is. Recommendation: (a): the panic is a bug for Ghidra's
  own output too, and (b) would make an internal format public.
