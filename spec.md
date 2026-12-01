# C imports get the native default models: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines F8 of `docs/spec.md` ("shipped per-language default models")
and must stay consistent with `docs/portcullis.md`, "The built-in defaults". It does not
sequence the work.

## Background

The default file is chosen from the import's method table alone:
`default_portcullis_index` (`ctadl-ascent/src/models/mod.rs:159`) maps `Dispatch::Native` to
`native-index.ctadl` and `Dispatch::Unknown` to nothing. The C and flowy frontends both build
their table with `VirtualMethodTable::named_by_ir` (`ctadl-ir/src/cir/call.rs:674`), which is
`Dispatch::Unknown`, so the table cannot tell them apart. Only the import's language can
(`ImportScope::language`, `ctadl-ascent/src/models/spec.rs:250`).

Making the C frontend emit `Dispatch::Native` is not the fix:

- The table is stored in the import, so existing C imports would need importing again.
- `Dispatch::Native` also means "the native half of a JNI bridge": `observe_native_vmt`
  (`ctadl-ascent/src/languages/jni.rs:711`) would register every C function as a JNI symbol
  target.
- Code and tests read `Dispatch::Native` as "a pcode import"
  (`ctadl-ascent/tests/integration/json_error_handling.rs:326`), with pcode's naming: simple
  names with leading underscores stripped, IR names decorated by Ghidra.

A throwaway experiment confirmed that selection is the whole gap. With `native-index.ctadl`
selected for the C import and the allocator relation enabled for it, `C:defaultmodels` passes
and the other 26 `C:` cases keep their outcomes, with no change to the frontend or the import.
The models already fit: the C frontend spells a pointee `.deref` as pcode does
(`frontends/ctadl-c/src/lib.rs:9`), and each rule in the file matches by IR name as well as by
simple name.

## Terms

| Term | Meaning |
| --- | --- |
| native-code import | An import whose table is `Dispatch::Native`, or whose language is `ArtifactLanguage::C`. |

## Requirements

- R1. **C loads the native defaults.** `ctadl index` and `ctadl go` load `native-index.ctadl`
  for an import whose language is C, the same file and the same rules a pcode import loads.
  There is no C-specific default file.
- R2. **Allocator models included.** The `allocator` relation is populated for a C import, so
  the `realloc` propagation and the allocator `skip_analysis` rules apply to it.
- R3. **Flowy loads none.** An import whose language is flowy loads no default file. So does a
  `Dispatch::Unknown` program with no language (a synthesized test program).
- R4. **Other languages unchanged.** Every import that is not C selects the file it selects
  today.
- R5. **No re-import.** The C frontend's output and the stored import do not change. A C import
  made before this change gets the defaults at its next `ctadl index`.
- R6. **C is not `Dispatch::Native`.** A C import's table stays `Dispatch::Unknown`. It is not
  a JNI native half, and no code that tests for `Dispatch::Native` changes its answer for C.
- R7. **`--no-default-models` still wins.** With the flag, a C import loads no default file.
- R8. **One selection everywhere.** `ctadl index`, `ctadl report` and the allocator relation
  agree on which imports are native-code imports.
- R9. **The regression case is enforced.** `C:defaultmodels` passes and is not in
  `C_KNOWN_FAILURES`. Every other `C:` case keeps its outcome.
- R10. **Docs say what the code does.** The defaults table in `docs/portcullis.md` and in
  `docs/deprecated-json-model-generators.md` lists `c` beside `pcode`. `nightly/README.md` no
  longer lists `C:defaultmodels` as quarantined. Comments that say only a `Dispatch::Native` or
  pcode import loads `native-index.ctadl` are corrected. `docs/spec.md` F8 already says
  "per-language" and needs no change.

## Design

### D1. Select by language, then by dispatch (R1, R3, R4, R6, R7)

The key for "which shipped file" becomes the pair (import language, method table), not the
table alone. One predicate defines a native-code import:

```
native_code(language, vmt) = vmt.dispatch == Dispatch::Native
                          || language == Some(ArtifactLanguage::C)
```

`default_portcullis_index` (`ctadl-ascent/src/models/mod.rs:159`) takes the language too. A
native-code import selects `native-index.ctadl`. Otherwise the dispatch decides as today, and
`Dispatch::Unknown` selects nothing. Language `None` falls through to the dispatch, so
synthesized programs behave as before.

The public entry points carry the language through:

- `default_portcullis_models` (`mod.rs:131`) and `default_portcullis_model_file`
  (`mod.rs:150`) take the language beside the table. The index loop
  (`ctadl-ascent/src/cli/mod.rs:512`) passes `import.language`.
- `try_load_default_models` (`mod.rs:76`) reads it from `index.scope.language`, so
  `ctadl report` (`ctadl-ascent/src/report/mod.rs:196`) needs no change of its own.

The doc comment at `mod.rs:66` argues the table is the right key because it gives flowy
"nothing for free". It is rewritten: the table still decides for every language but C, and the
language is consulted because C and flowy share a table.

Invariant: the selection reads nothing stored by the C frontend that an older import lacks.

### D2. The allocator relation follows the same predicate (R2, R8)

`ProgramFacts` builds `allocators` only for `Dispatch::Native`
(`ctadl-ascent/src/models/portcullis/relations.rs:408`). The gate becomes `native_code` over
`index.scope.language` and `index.vmt()`. The predicate has one definition, used here and in
D1.

### D3. What stays as it is (R5, R6)

- `frontends/ctadl-c/src/lib.rs:1081` still builds the table with `named_by_ir`.
- `observe_native_vmt` (`jni.rs:711`), CHA (`ctadl-ascent/src/codegen/mod.rs:1405`) and the
  table's printed form are untouched.
- `native-index.ctadl` gets no new rules. Its header comment, which says it is for
  `VirtualMethodTable::Native`, is updated to name C imports too.

### D4. Tests (R1 to R4, R9)

- `ctadl-ascent/tests/integration/default_models.rs` gains a C program: `named_by_ir` table,
  `ImportScope` with language C. It asserts the native probe (`strcpy`) is summarized, a
  `realloc` gets its propagation, and the Lua and Java probes are not summarized.
- The same file keeps `unknown_program` with `ImportScope::unknown()` matching nothing, and
  adds the flowy-language case matching nothing.
- `the_java_defaults_ask_for_the_dispatch_universe` (`default_models.rs:829`) also checks the C
  program does not open the call-signature gate.
- `C:defaultmodels` leaves `C_KNOWN_FAILURES` (`xtask/src/regression.rs:83`) with its comment.

### D5. Docs and comments (R10)

`docs/portcullis.md:191`, `docs/deprecated-json-model-generators.md:87`,
`nightly/README.md:295`, the header of `nightly/tests/c/defaultmodels.c`, and
`ctadl-ascent/src/codegen/flowy.rs:303`. No code or user-facing text cites this spec's
numbers.

## Concerns

- C1. **Allocator detection by shape on C source.** `allocator` finds entry points by name and,
  for a function with no allocator name, by dlmalloc's shape, reporting each such pick as
  CTADL0109 and skipping its body. The shape was tuned on Ghidra's output. Options: (a) C gets
  both, as pcode does; (b) C gets by-name only. (a) keeps one definition and covers a dlmalloc
  compiled from source; its risk is a false pick in C source, which is reported and which
  `analyze(F)` undoes. (b) is safer but makes C differ from pcode. The spec assumes (a).
- C2. **Underscore-prefixed names.** The pcode frontend strips leading underscores from simple
  names, and the file lists names in that form (`strcpy_chk`, `Unwind_Resume`,
  `cxa_demangle`). A C import's simple name is its IR name, unstripped, so C source that calls
  `__strcpy_chk` or `__cxa_demangle` by that spelling matches no rule. Plain libc names match,
  and the allocator finder strips underscores itself. Options: (a) accept it, since
  unpreprocessed C source spells `strcpy`; (b) strip when building the `fun` relation for C,
  which changes what `name` means for user models on C imports; (c) strip in the C frontend,
  which needs a re-import and breaks R5. The spec assumes (a).
- C3. **Bodies defined in C source are skipped.** The file skips the bodies of `memcpy`,
  `memset`, `bcopy`, the allocator entry points and the unwinder at priority -100. A C project
  that defines one of these loses that body's derived flows at its next index and gets the
  model instead. This follows from "as pcode imports do" and a user's `analyze(F)` restores the
  body. The spec assumes it is wanted.
