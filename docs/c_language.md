# C language frontend

## Overview

The C frontend (`frontends/ctadl-c`) is built on tree-sitter-c. It expects source that has
already been preprocessed.

## Limitations

These are the C frontend's own limitations. Limitations that affect results across frontends,
including C's `&s.f` and file-scope initializers, are listed in [limitations.md](limitations.md),
and the conventions C is lowered by are described in the crate docs of `frontends/ctadl-c`
(spec S19 in [ir.md](ir.md)).

### Initializer in `if (int x = 0; x > 7)`

Not standard C. Tree-sitter wraps it in an `ERROR` node, and the error is dropped.

### Implicit `int` return type

Old C allows a definition without an explicit return type. `foo() { return 1; }` lowers the same
as `int foo() { return 1; }`.

### Non-constant subscript indices

`a[n]` lowers to the same bare dereference that `a[0]` produces (`PathSegment::Deref`, in
`ctadl-ir/src/cir/mod.rs`). So a write through `a[n]` is observed at `a[0]`, but not at a nonzero
constant index like `a[2]`.

### Pointer arithmetic on an operand of unknown type

Which operand of `+` or `-` is the pointer is read off declarations. An operand whose type the
frontend cannot see (a call's result, a typedef'd pointer type, a member declared in an
unexpanded header) is not known to be a pointer, so `q = f() + i` is integer arithmetic: `q`
gets the operands' values, and the memory behind `f()` is not reachable through `q`.

### Globals

A C global `g` is the global variable `$g`, and its storage is the cell `$g.deref`. That is the
convention address-taken locals use (`in_cell`), applied to every global, since another unit may
take its address. So:

- `g = v` is the store `$g.deref = v`, and `g.f` is `$g.deref.f`.
- `&g` is the copy `$g`, so a write through `&g` (`p->f` with `p = &g`) lands on `$g.deref.f`,
  which is `g.f`.
- A global with external linkage is named by its symbol, as the linker would share it.
- A file-scope `static` that another unit of the import also declares is qualified by its unit,
  `g$util.c`, as a `static` function is (`plan_definitions`). Two imports with a same-named unit
  still merge.
- A constant address `(T *)K` is the global `$<address K>`, whose storage is
  `$<address K>.deref`.
- A name that resolves to no declaration (an enumerator, an unexpanded macro) is a global like
  any other.
- A file-scope initializer is not lowered.

### Pointers and values look the same

Returning `*x`, a value `x`, and a pointer `x` all lower identically.

### `asm goto`

Inline assembly is lowered as an operand transfer (`Context::flatten_gnu_asm`). `asm goto`
additionally gets a real CFG edge to each label plus the fall-through
(`Context::link_asm_goto_labels`), and is not reported as a divergence.

## K&R definitions that return a pointer  

### Overview

This whole section is a long explanation as to why we make a second pass to repair K&R syntax.   The TLDR is "Treesitter does not handle this well, and so we are starting out on the wrong foot." 

The C frontend (`frontends/ctadl-c`) has a small pre-lowering step,
`repair_kr_pointer_returns`, that edits a translation unit's text and parses it again before
anything is lowered. This section explains why that step exists. In short, tree-sitter-c cannot
parse an old-style (K&R) function definition whose return type is a pointer, and the frontend
works around that without changing the grammar.

- Grammar: `tree-sitter-c = "0.24"` (0.24.1 in `Cargo.lock`). Every grammar quote below is
  from that release's `grammar.js`.
- Code: `frontends/ctadl-c/src/lib.rs`, functions `repair_kr_pointer_returns`,
  `kr_pointer_return_candidate`, `find_kr_function_declarator`, the field
  `Context::kr_pointer_returns`, and the call in `lower_units`.
- Tests: `frontends/ctadl-c/src/tests.rs`, the `kr_*` tests and `non_kr_error_is_not_repaired`.
- History: branch `fix/c_frontend_kr_params`, commits `0c260a8b` (K&R parameter binding) and
  `ecae7938` (this repair).

### Background: K&R definitions

Pre-ANSI C wrote a definition's parameter names in the list and their types afterwards, between
the `)` and the body:

```c
int copy_bytes(dst, src, len)   /* names only */
char *dst;                      /* the types: ordinary declarations */
const char *src;
unsigned len;
{
    ...
}
```

A formal that no declaration mentions is an `int`. Old code still uses this style. Some
long-lived, widely used C libraries define nearly every function this way and are still built
from that source today.

### How we found it

The problem showed up when importing a real-world, K&R-style C codebase. A taint query that
should have crossed function calls reported **no flows**. `ctadl inspect --dump-ir` showed the
cause:

```
define main(@p0[shared_fields], @p1[shared_fields]) -> 1:
define copy_bytes() -> 1:         <- no parameters
define parse_header() -> 1:
```

Most of the codebase's functions had been imported with **no formal parameters**. Only the
ANSI-style ones, such as the test driver's `main`, kept theirs. Caller arguments never bound
into callees, which cut every flow that crosses a function call. There were two separate
causes:

1. **A frontend bug** (fixed in `0c260a8b`). For a plain K&R definition tree-sitter produces a
   correct `function_definition`. Its `parameter_list` holds bare `identifier` children, not
   `parameter_declaration`s. `collect_params` skipped those children, and a comment in the code
   even said so. The fix binds each one as a parameter in list order. It also makes
   `addr_taken_scalars` read the K&R declarations, which hold the formals' types, when it
   decides which address-taken parameters need a cell. Nothing about the parse had to change.
2. **A grammar gap** (worked around in `ecae7938`). When the K&R definition **returns a
   pointer**, tree-sitter never produces a `function_definition` at all, and the function
   disappears from the import. A typical victim is an accessor returning a string or buffer
   (`const char *get_error(h, code) handle h; int *code; { ... }`). Since no correct tree
   exists, the frontend has nothing it could read correctly, so this case needs the repair.

The rest of this section is about cause 2.

### Why the grammar cannot parse it

#### 1. The K&R rule has no pointer form

```js
_old_style_function_definition: $ => seq(
  optional($.ms_call_modifier),
  $._declaration_specifiers,
  field('declarator', alias($._old_style_function_declarator, $.function_declarator)),
  repeat1($.declaration),
  field('body', $.compound_statement),
),

_old_style_function_declarator: $ => seq(
  field('declarator', $._declarator),
  field('parameters', alias($._old_style_parameter_list, $.parameter_list)),
),

pointer_declarator: $ => prec.dynamic(1, prec.right(seq(
  optional($.ms_based_modifier),
  '*',
  repeat($.ms_pointer_modifier),
  repeat($.type_qualifier),
  field('declarator', $._declarator),
))),
```

The old-style declarator can only appear as the definition's declarator itself. A pointer
return wraps the function declarator in one `pointer_declarator` per `*`. But
`pointer_declarator` wraps a `_declarator`, and `_declarator` has no old-style alternative. So
the grammar has no derivation for `char *f(s) char *s; { ... }`, and the parser can only fall
back to error recovery or to some other reading that happens to fit.

#### 2. A K&R parameter list cannot be told apart from a prototype

In `f(a, b)`, are `a` and `b` parameter names (K&R), or the types of two unnamed parameters
(a prototype, like `f(size_t, int)`)? A C compiler decides by looking `a` up in its typedef
table. tree-sitter keeps no symbol table, so the grammar declares the ambiguity and lets the
GLR parser carry both readings until later tokens settle it:

```js
conflicts: $ => [
  ...
  [$.type_specifier, $._old_style_parameter_list],
  [$.parameter_list, $._old_style_parameter_list],
  ...
],
```

When the K&R reading is impossible (see 1), the prototype reading wins. That's why the formals
show up in the misparses below as `parameter_declaration type: (type_identifier)`: nameless
parameters whose types are named `s`, `n` or `file`.

#### 3. The `*` also turns on a rule that makes the wrong reading valid

Two lenient rules, both there for real-world code, finish the job:

```js
function_declarator: $ => prec.right(1, seq(
  field('declarator', $._declarator),
  field('parameters', $.parameter_list),
  optional($.gnu_asm_expression),
  repeat(choice(
    $.attribute_specifier,
    $.identifier,                       // trailing macros: `void f(void) __THROW;`
    alias($.preproc_call_expression, $.call_expression),
  )),
)),

_top_level_statement: $ => choice(
  $.case_statement,
  $.attributed_statement,
  $.labeled_statement,
  $.compound_statement,                 // a bare `{ ... }` at file scope
  ...
),
```

A `declaration` whose declarator is directly a function declarator uses
`_function_declaration_declarator`, which accepts trailing `attribute_specifier`s but not
trailing identifiers. Under a `pointer_declarator`, though, the inner declarator is a plain
`_declarator`, which means the full `function_declarator`, and that one **does** accept trailing
identifiers. So the `*` does two things at once. It rules out the K&R rule, and it lets the
K&R declarations that follow be absorbed as "macro" identifiers. Together with a body that's
legal on its own at file scope, the result can be a parse with **no syntax error at all** and
the function silently gone.

### What the misparses look like

These trees were observed with tree-sitter-c 0.24.1 (`root_node().to_sexp()`). The shape
depends on the text:

**A. An ERROR inside the declaration.** `char *g(s, n) char *s; int n; { return s; }`

```
(declaration type: (primitive_type)
  declarator: (pointer_declarator
    declarator: (function_declarator declarator: (identifier)
      parameters: (parameter_list (parameter_declaration type: (type_identifier))
                                  (parameter_declaration type: (type_identifier)))
      (identifier) (ERROR) (identifier))))
(declaration type: (primitive_type) declarator: (identifier))
(compound_statement (return_statement (identifier)))
```

**B. An ERROR deep in the pointer chain, which swallows the first K&R declaration.**
`char **f(a, b) char **a; int b; { return a; }`

```
(declaration type: (primitive_type)
  declarator: (pointer_declarator declarator: (pointer_declarator
    (ERROR (function_declarator declarator: (identifier)
             parameters: (parameter_list (parameter_declaration type: (type_identifier))
                                         (parameter_declaration type: (type_identifier)))
             (identifier)))
    declarator: (pointer_declarator declarator: (pointer_declarator declarator: (identifier))))))
(declaration type: (primitive_type) declarator: (identifier))
(compound_statement (return_statement (identifier)))
```

Following `declarator` fields from the top never reaches the function declarator here, because
it sits inside the `ERROR`.

**C. No error at all.** `const char * const *g(h, errnum) handle h; int *errnum; { ... }`
(with `typedef struct S *handle;`). This is the most common shape in real code: a typedef'd
handle as the first formal.

```
(declaration (type_qualifier) type: (primitive_type)
  declarator: (pointer_declarator (type_qualifier)
    declarator: (pointer_declarator
      declarator: (function_declarator declarator: (identifier)
        parameters: (parameter_list (parameter_declaration type: (type_identifier))
                                    (parameter_declaration type: (type_identifier)))
        (identifier) (identifier)))))          <- `handle h` as trailing "macros"
(declaration type: (primitive_type) declarator: (pointer_declarator declarator: (identifier)))
(compound_statement (return_statement (number_literal)))
```

Shape C is why checking for syntax errors can't detect this problem:
`CTADL_ERROR_ON_AST=1` and `tree.root_node().has_error()` both pass while the function is lost.

### Why a repair and not something else

| Option | Why not |
| --- | --- |
| Fix the grammar (allow the old-style declarator under `pointer_declarator`) | The correct fix. We chose **not to vendor tree-sitter-c**: that means owning a fork, regenerating `parser.c` with the tree-sitter CLI and Node, and re-applying the change on every grammar upgrade. Worth doing upstream; not worth carrying here. |
| Rebuild the function from the misparsed tree | Each shape (A, B, C, and any others) would need its own reconstruction, and in B a K&R declaration has already been absorbed into the declarator. Fragile, and silently wrong whenever a new shape appears. |
| Rewrite K&R into ANSI before parsing | Moves text around, so every span after the rewrite would point at the wrong bytes unless offsets were remapped. (A line-preserving K&R-to-ANSI script over the preprocessed files works as a stopgap on the user side, and it confirmed the diagnosis.) |
| Require users to convert their sources | Pushes a parser limitation onto every user, and the failure is silent (shape C), so they wouldn't know they needed to. |
| **Make the text parseable without moving any byte, then parse again** | **Chosen.** Small, local, keeps spans exact, and a reparse check makes a wrong match a no-op. |

### How the repair works

It runs in `lower_units`, once per translation unit, right after the first parse.

1. **Find candidates by layout, not by error.** A candidate is a top-level `declaration` that
   is followed by zero or more `declaration`s and then a top-level `compound_statement`. That's
   the K&R layout, and a real prototype is never followed by a bare block. Shapes A, B and C
   all have this layout, and C has no error to find.
2. **Find the function by searching.** `find_kr_function_declarator` walks the declaration's
   subtree (into `ERROR` nodes too, for shape B). It looks for the first `function_declarator`
   that names an `identifier` and whose parameter list is non-empty and holds only bare names:
   `identifier`s, or `parameter_declaration`s made of just a `type_identifier`.
3. **Find the stars in the text.** The `*`s are the ones between the end of the return type
   and the function's name. The candidate is kept only if that text holds nothing but `*`s,
   whitespace and qualifiers (`POINTER_QUALIFIERS`: `const`, `volatile`, `restrict`,
   `_Atomic`, `__const`, `__volatile__`, `__restrict`, `__restrict__`).
4. **Blank them, one byte each.** Each `*` becomes a single space, so `char *g(s) char *s; {`
   becomes `char  g(s) char *s; {`, which the K&R rule accepts. No byte moves, so the spans
   recorded against the repaired text are byte-for-byte spans of the file as written. Only the
   return type's `*`s change; the K&R declarations and the body are untouched.
5. **Parse again and confirm.** A candidate is kept only if the new tree has a top-level
   `function_definition` whose name (via `function_head`) starts at the candidate's name.
   Dropping a candidate changes the text the others are parsed in, so this repeats until every
   remaining candidate is confirmed. If none survive, the original text and tree are used
   unchanged.
6. **Put the pointer back.** The blanked declarator no longer shows that the function returns a
   pointer, and `void *f(p)` would otherwise look like a `void` function with return arity 0.
   The confirmed names' start bytes go into `Context::kr_pointer_returns`, and `lower_function`
   treats those definitions as returning a value.

The lowering then uses the repaired text everywhere it used `unit.source` (definition
collection, the registry, and the lowering itself). The artifact hash and length still come
from the original file, and the length is unchanged by construction.

### Guarantees and limits

- **Spans are exact.** The repaired text is the same length as the original and differs only in
  `*` → space inside return types. Pinned by `kr_pointer_return_repair_preserves_offsets`.
- **No false repairs survive.** A repair that doesn't produce a definition at that name is
  dropped. A broken ANSI prototype is left alone (`non_kr_error_is_not_repaired`), and ANSI
  definitions next to a repaired one are unaffected
  (`kr_pointer_return_next_to_ansi_definitions`).
- **Top-level only.** Only children of `translation_unit` are examined. That fits the
  frontend's input, which is preprocessed source. A K&R pointer-return definition inside an
  unexpanded `#if` block would not be repaired.
- **Plain pointer returns only.** The text between the return type and the name must be only
  `*`s, whitespace and the listed qualifiers. Anything else isn't repaired and is lost as
  before: an `__attribute__`, an MS modifier, or a function returning a function pointer
  (`char *(*f(a))()`). Add a qualifier to `POINTER_QUALIFIERS` if real code needs it.
- **Cost.** A unit with no candidates is parsed once. A unit with candidates is parsed one more
  time, plus one more per round in which a candidate gets dropped.

### When the grammar is fixed

If a tree-sitter-c release lets the old-style declarator nest under `pointer_declarator`, these
definitions parse as `function_definition`s. No top-level `declaration` followed by a bare body
is left, so step 1 finds no candidates and the repair does nothing. It's harmless, but it's
dead code. To retire it:

1. Upgrade `tree-sitter-c` and run `cargo test -p ctadl-c --lib kr_`. The `kr_*` tests describe
   the required behaviour (formals bound, pointer return has arity 1) independently of the
   repair, so they should keep passing.
2. Delete `repair_kr_pointer_returns`, `kr_pointer_return_candidate`,
   `find_kr_function_declarator`, `POINTER_QUALIFIERS`, `Context::kr_pointer_returns` and its
   use in `lower_function`, and the per-unit repair in `lower_units`. Also delete the two tests
   that call the repair directly (`kr_pointer_return_repair_preserves_offsets`,
   `non_kr_error_is_not_repaired`).

To see what the grammar does with a new shape, print the parse tree:

```rust
let mut p = tree_sitter::Parser::new();
p.set_language(&tree_sitter_c::LANGUAGE.into()).unwrap();
println!("{}", p.parse(src, None).unwrap().root_node().to_sexp());
```
