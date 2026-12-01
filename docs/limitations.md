# Limitations

- **C# structs are not copied.** The CIL frontend treats a value type like an object, so a
  struct copy (an assignment or a by-value argument) aliases the original, and taint written
  into the copy shows up in the original as a false positive.
- **C# lambdas that capture nothing share their call targets.** The CIL frontend lowers a
  delegate as its target object holding the method (`ctadl-cil/src/calls.rs`), so two delegates
  over one target are one object with every method stored on either. The compiler makes the
  target of every lambda of a class that captures nothing one static object, `<>c.<>9`. So in
  the lowered program, calling any such delegate may call any of the class's non-capturing
  lambdas, and taint passed to one reaches what another does with its argument, a false
  positive. The imprecision is the lowering's: the index carries a call target held in a global
  between functions no call chain connects, as G2 requires.
- **The address of a C struct member is not nameable.** The C frontend has no struct layout,
  so `&s.f` has no address in the IR and falls back to a copy of `s.f`: a callee that writes
  through that pointer (`init(&s.f)`) does not taint `s.f` in the caller, a false negative.
  `&s` and `&a[1]` are nameable and not affected.
- **The address of a binary's global is a constant.** The pcode frontend reads a global at
  address `A` as the memory `$<import>::ram.[A].deref`, but a pointer-typed constant that is the
  address of a global stays an inert constant, not `$<import>::ram.[A]`: a write through
  `p = &g; *p = v` is lost, a false negative.
- **A pointer a binary advances is one cell.** The pcode frontend lowers a constant
  step `p + 8` as the offset `p.[8]`, but not where the sum flows back into its own base: a loop's
  `p = p + 1`, or a cursor `s->cur = s->cur + 1`. There the sum is a copy of the base, so every
  position the pointer takes is the same memory and taint written at one is read at all of
  them, a false positive. Left as offsets, the steps compose into every offset the index
  admits. A cursor that a callee advances and returns, or that is reloaded through another
  pointer, is not recognized and keeps its offsets.
- **A C file-scope initializer is not lowered.** `int *p = &x;` or `struct ops o = {.f = h};` at
  file scope gives the global no value, so a flow or a call target that only the initializer
  supplies is lost, a false negative.
- **JVM and Dex drop an exception a callee does not catch.** An exception is the last result of
  every call, but the JVM and Dex front ends do not pass a callee's escaping exception on to the
  caller's handler, so taint carried by an exception thrown in a callee and caught in a caller is
  lost, a false negative. The CIL front end accumulates them (`excout`) and is not affected.
- **JVM drops a whole method body that fails to decode.** When `jvm-reader` cannot decode a
  method, the JVM front end imports the method without a body, so the flows through any part of
  it are lost, a false negative. Calls to it still resolve. Dropping the body is the safe choice
  under [frontends.md](frontends.md), since decoding past the error would mean guessing, but each
  dropped method is a separate warning in the debug log rather than one notification with a count.
- **Dex fails the whole import on one bad method.** An error reading a class name, a method's
  code or a field name while lowering one method fails the import of the whole dex file or APK,
  losing every independent result. This breaks the recovery principle in
  [frontends.md](frontends.md), which asks a frontend to keep going with the parts an error
  doesn't affect.
- **Dex merges a method defined twice.** When a method is defined twice, within one dex file or
  across the dex files of an APK, the Dex front end appends the second body to the first in one
  function, without a warning. Android runs only one of them, so flows from the other are false
  positives. This breaks the duplicate-definition rule in [frontends.md](frontends.md).
- **Dex does not report `invoke-custom` calls.** A call site whose target a bootstrap method
  picks at run time becomes a call with an unknown target, which reaches nothing: flows through
  it are lost, a false negative, and no notification says so.
- **Dex spans are two bytes long.** Every instruction's span starts at the instruction's offset
  but is two bytes long, whatever the instruction's real length. A finding still points at the
  right instruction.
- **C and CIL report gaps outside the notifications log.** The C front end logs one warning per
  construct it cannot parse, and the CIL front end logs its counts of what it left out
  (conservatively lowered effects, lost address writes, unreadable metadata) at the end of the
  import. Neither reaches `notifications.sarif`, so the gaps never show up in the SARIF that
  `ctadl query` writes. This breaks the "Record what you leave out" principle in
  [frontends.md](frontends.md).
- **A Java method handle resolves only to the method its constant names.** `mh.invoke(..)` and
  `mh.invokeExact(..)` call through the handle's function reference, which only a method-handle
  constant (`ldc`, `const-method-handle`) supplies. A handle built at run time
  (`lookup.findVirtual(..)`), adapted (`bindTo`, `asType`) or invoked with
  `invokeWithArguments` calls nothing, and a virtual handle reaches the method it names, not an
  override. Arguments are passed by position, so a call that relies on `invoke`'s boxing or
  varargs adaptation lines up wrongly. These are false negatives.

## Approximations register

The index and the query deviate from the semantics of [ir.md](ir.md) only here, and the IR
passes only where a row says so. "Loses" means a flow the semantics derives may be absent;
"adds" means a flow the semantics does not derive may be present.

| Name | Where | What | Direction | Reported |
| --- | --- | --- | --- | --- |
| `admissible paths` | index, query | Admissible path set: suffixes outside program ∪ model ∪ one-level concatenations are dropped | loses | no (structural) |
| `callee cells merge` | index | Cells inside a callee merge all callers (S14). A global's cells merge every instance too, which is G2, not a deviation | adds | no (structural) |
| `resolution ladder` | index | Resolution ladder: dispatch model, CHA under threshold | adds | config recorded |
| `hybrid context` | index | Hybrid context widening (`collapse`, `bounded`, `spill`) | adds | config recorded |
| `backward alias rule` | index | Backward (S8) only along whole-variable copy chains from a formal and at program-store destinations: `l = p.f; l.g = a` reaches `p.f.g` only when `l` is a temporary the load-chain composition pass (`ssa::compose_loads`) anchors on `p`; `y.f = p; y.f.g = a` never reaches `p.g` | loses | no (doc comment on the rule) |
| `shared formals` | index | `Shared` formals (pcode, endpoints, JNI): whole-variable write-back through a parameter. A global is not a formal (G5), so no function writes globals back | adds | no (doc comment on the rule) |
| `copied formals` | index | `Copied` formals: no field write-back through a parameter | loses | no (doc comment on the rule) |
| `object hop` | query | Object hop at the empty path | adds | no |
|  | query | Saturating sources read below the port; wildcard sinks match below the port | adds (model opt-in) | model text |
| `mem2reg window` | passes | `mem2reg window:N` (and `exact`, a window of one slot): an escape reaching past the window | loses | no; `above` avoids it |
| `mem2reg full` | passes | `mem2reg full` | loses | per function |
| `copy_prop` | passes | `copy_prop` rewrites a store through a copy `t = v` onto `v`: a store at `t.#value` lands on `v.#value`, and stores through `t` and `v` merge as S9's do | adds | no |
|  | query | Call/return matching by one bit, not a site stack | adds (witness only) | no |
|  | `--summary` | Only unconditional rows cross: a summary project's `Always` summaries, including rows rooted at a global, and its program-level flows between globals | loses | docs/spec.md §6 |
|  | front ends | Conventions (S19 of [ir.md](ir.md)); C `&s.f`; CIL value types; Lua `err` never filled | both | the list above |
|  | front ends | pcode `merge` arithmetic | adds | config recorded |
|  | front ends | C: a file-scope initializer is not lowered | loses | the list above |
|  | front ends | JVM: a method body that fails to decode is dropped whole | loses | warning per method |
|  | front ends | Dex: a method defined twice is one function holding both bodies | adds | no |
|  | front ends | Dex: an `invoke-custom` call has an unknown target and reaches nothing | loses | no |
|  | front ends | pcode: the address of a global is an inert constant, not `$<import>::ram.[A]`; a write through it is lost | loses | the list above |
|  | front ends | CIL: a delegate is lowered as its target, so delegates over one target share their method; the target of every non-capturing lambda of a class is the one static `<>c.<>9`, so their call targets merge | adds | the list above |

The query resets call/return matching at a hop through a global. That is exact under G2, since a
global is shared by every instance, and is not a row.

Anything not in this table that differs from the reference implementation is a bug. A test
program that shows a row names it on a `// parity: <name> <adds|loses>: ...` line, which
`ctadl-ascent/tests/integration/reference_parity.rs` checks.
