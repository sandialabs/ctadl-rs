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
- **Dex merges a method defined twice.** When a method is defined twice, within one dex file or
  across the dex files of an APK, the Dex front end appends the second body to the first in one
  function, without a warning. Android runs only one of them, so flows from the other are false
  positives. This breaks the duplicate-definition rule in [frontends.md](frontends.md).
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
- **A digest's result has no fields, and a saturating label does not cross it.** The default
  models give `toString`, `hashCode`, `equals` and a serializer's string a deep read
  (`return.#value <-* arg(0)`, [portcullis.md](portcullis.md#deep-reads)): the result's value
  reads everything under the object, and the result holds none of the object's fields. A finding
  that a copy model would report at a field under a string, or one that needs a saturating source
  to stay saturating through `toString`, is not reported: a result at a field under a sink's
  string argument, or at a sink that a saturating source (such as `File.listFiles`) reaches only
  through a `toString` dispatch.

## Approximations register

The index and the query deviate from the semantics of [ir.md](ir.md) only here, and the IR
passes only where a row says so. "Loses" means a flow the semantics derives may be absent;
"adds" means a flow the semantics does not derive may be present.

| Name | Where | What | Direction | Reported |
| --- | --- | --- | --- | --- |
| `admissible paths` | index, query | Admissible path set: suffixes outside program ∪ model ∪ one-level concatenations of a model path with a program path are dropped. Two program paths are never concatenated, so a store then a load whose loaded value's field is read in a later block (`o.f = t; x = o.f; goto a; a: z = x.g`) loses `t.g` to `z`: `ssa::compose_loads` spells `x.g` as `o.f.g` only within one block, so `f.g` is not admissible. Whether such a flow survives depends on block structure and on whether any other function of the program, or a model, mentions the joined path (`s06_store_load_across_blocks.flowy`) | loses | no (structural) |
| `callee cells merge` | index | Cells inside a callee merge all callers (S14). A global's cells merge every instance too, which is G2, not a deviation | adds | no (structural) |
| `conditional global stores` | index | A flow into a global drops its condition: a function's summary has a flow into a global that holds only under some of its calling contexts, such as only when a caller passes a call target for a parameter, and the global's readers see it from every call (`engine_globals_conditional_store.tnt`) | adds | no |
| `resolution ladder` | index | Resolution ladder: dispatch model, CHA under threshold | adds | config recorded |
| `deep-read string constants` | index | A string label crosses a deep read only when it is the object read itself, at the source port or its `#value`, not when it is held in a field under it. Intent resolution can miss an exact action string whose only modeled flow is a deep read, such as a `toString()` that returns a field verbatim | loses | no |
| `global-to-global summaries` | index | A flow from one global into another is a program-level flow of the global frame, not a row of the summary of the function it happens in; a reader of the destination global still sees it (`s14_global_summaries.flowy`) | loses | no |
| `global-to-global deep reads` | index, query | The global frame has no deep-read edges. A deep read from one global into another can carry taint within the function containing the site, but the flow can be missed across functions | loses | no |
| `deep reads unconditional` | index | A deep read is summarized and instantiated only where it holds unconditionally: a call resolved only under a hybrid-inlining decision gets no deep read, and a deep summary is not built from a flow that holds only under one. Virtual calls that only hybrid inlining resolves lose their deep reads | loses | counted in `profile.json` (`deep_skip_calls`, `deep_skip_matches`) |
| `deep read exact prefix` | index, query | A deep read matches the paths under its source port segment by segment, with no offset arithmetic: a port ending in `[4]` does not read a path under `[8]`, nor the reverse | loses | no |
| `deep summary implicit paths` | index | A deep summary covers paths outside the admissible set: when `x.f` holds a formal `a`, a deep read of `x` summarizes as reading all of `a`, so it covers `a.g` though `x.f.g` was never enumerated. This recovers real flows, and adds false ones when the modeled function ignores some of those paths | adds | no |
| `backward alias rule` | index | Backward (S8) only along whole-variable copy chains from a formal and at program-store destinations: `l = p.f; l.g = a` reaches `p.f.g` only when `l` is a temporary the load-chain composition pass (`ssa::compose_loads`) anchors on `p`; `y.f = p; y.f.g = a` never reaches `p.g` | loses | no (doc comment on the rule) |
| `shared formals` | query | `Shared` formals (Java and CIL references, pcode, endpoints, JNI): a callee's write to the formal's empty path or `#value` reaches the call's argument (S10), and the query carries it on, back along the caller's copies of the argument, one made before the call included, and back along a load of the argument to the field it was loaded from (`s10_shared_through_copy.flowy`) | adds | no (doc comment on the rule) |
| `object hop` | query | Object hop: a field taint on an edge the index derived from a copy (`y.f <- x1.f`) counts as a fresh derivation, so it hops back along the destination's other copies, e.g. through a phi | adds | no |
|  | query | Saturating sources read below the port; wildcard sinks match below the port, at any extension that reaches the argument, whether the sink's function names it or a caller or callee does, and report that extension | adds (model opt-in) | model text |
| `mem2reg window` | passes | `mem2reg window:N` (and `exact`, a window of one slot): an escape reaching past the window | loses | no; `above` avoids it |
| `mem2reg full` | passes | `mem2reg full` | loses | per function |
| `copy_prop` | passes | `copy_prop` rewrites a store or a call through a copy `t = v` onto `v`: a store at `t.#value`, or a `shared` write-back to `t` (S10), lands on `v`, and stores through `t` and `v` merge as S9's do | adds | no |
|  | query | Call/return matching by one bit, not a site stack | adds (witness only) | no |
| `open conditions` | query | A path takes a step the index saved under a condition on its function's formals, though no caller meets the condition, when the path never carries it to a caller (an open condition, [query.md](query.md#sets)). In `ctadl-ascent/tests/tnt/open/source_in_callee.tnt` a source inside `h` reaches a sink in `h` along a flow that holds only when `h`'s formal holds `ptr<first>`. `h`'s caller `k` passes `ptr<first>` only under two guards of its own, and neither of `k`'s callers meets both | adds | no |
|  | `--summary` | Only unconditional rows cross: a summary project's `Always` summaries, including rows rooted at a global, its deep summaries, and its program-level flows between globals | loses | docs/spec.md §6 |
|  | front ends | Conventions (S19 of [ir.md](ir.md)); C `&s.f`; CIL value types; Lua `err` never filled | both | the list above |
|  | front ends | pcode `merge` arithmetic | adds | config recorded |
|  | front ends | C: a file-scope initializer is not lowered | loses | the list above |
|  | front ends | JVM: a method body that fails to decode is dropped whole | loses | one `CTADL0112` notification, listing each |
|  | front ends | Dex: a method that fails to lower is imported without a body, and a class or method definition that cannot be read is left out whole | loses | one `CTADL0112` notification per kind, listing each |
|  | front ends | Dex: a method defined twice is one function holding both bodies | adds | no |
|  | front ends | Dex: an `invoke-custom` call has an unknown target and reaches nothing | loses | `CTADL0113.invoke-custom-without-target`, one per import |
|  | front ends | Dex: a call to a massive key dispatcher (a lookup by `int` key that branches on it at least 64 ways and returns an object) is dropped and reaches nothing, unless its key is a constant it is specialized for | loses | `CTADL0117.massive-dispatcher-calls-dropped`, one per dispatcher |
|  | front ends | PHP: a node kind the lowering does not handle is evaluated for its operands only, and a write to a whole superglobal is dropped | loses | `CTADL0118.syntax-not-lowered`, one per import and kind of gap, counted by node kind |
|  | front ends | Python: an opcode the lowering does not know is skipped, leaving the simulated stack as it was, and a file of a directory that CPython cannot compile is left out whole | loses | `CTADL0118.syntax-not-lowered` counted by opcode, and one `CTADL0112` notification listing the files |
|  | front ends | pcode: the address of a global is an inert constant, not `$<import>::ram.[A]`; a write through it is lost | loses | the list above |
|  | front ends | CIL: a delegate is lowered as its target, so delegates over one target share their method; the target of every non-capturing lambda of a class is the one static `<>c.<>9`, so their call targets merge | adds | the list above |

The query resets call/return matching at a hop through a global. That is exact under G2, since a
global is shared by every instance, and is not a row.

Anything not in this table that differs from the reference implementation is a bug. A test
program that shows a row names it on a `// parity: <name> <adds|loses>: ...` line, which
`ctadl-ascent/tests/integration/reference_parity.rs` checks.
