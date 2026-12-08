# Portcullis, the CTADL model language

A model file tells the taint analyzer what it cannot discover on its own: which functions produce
untrusted data, which consume it dangerously, and how data moves through code it cannot see. This
is the language for saying that.

It is a small Datalog. A file is a list of **rules**; each derives one or more **output** atoms
from a conjunction of atoms over the **input** relations the analyzer already has.

```
// java.net.URL.openConnection(): the receiver flows to the return value, which is a source
source(F::return), propagation(F::return <- F::arg(0)) :-
  fun(F, name = "openConnection", parent = "Ljava/net/URL;");
```

There is no recursion, so no stratification and no fixpoint to reason about: every body reads
built-in relations only, and one pass answers the file.

Files end in `.ctadl` (or `.dl`). The older JSON format is deprecated, and still works by being
migrated to this one as it is loaded; see [§9](#9-migrating-from-the-json-format).

---

## Using model files

### A first model

```
// The value Request.getParameter returns is attacker-controlled.
source(F::return) :-
  fun(F, name = "getParameter", parent = "Ljavax/servlet/ServletRequest;");

// Whatever reaches the first argument of Runtime.exec is a command injection.
sink(F::arg(1)) :-
  fun(F, name = "exec", parent = "Ljava/lang/Runtime;");
```

```bash
ctadl import /path/to/app.apk --name my-app
ctadl index my-app
ctadl query my-app --models first.ctadl --output results.sarif
```

CTADL reports a flow from a value `getParameter` returns to the command `exec` runs, if there is
one. With no `query` statement, a run reports one path from some source to some sink; a `query`
statement asks for more, such as one path per sink (see [Queries](#queries)). A source or a sink
may also carry a `kind`, an optional annotation that a query can select by (see
[Kinds](#kinds)). `ctadl init-model` writes a starter file with a source, a sink and a
propagation to edit.

### Which command reads what

The pipeline is **import → index → query**, and `--models` (repeatable) is accepted by `ctadl
index`, `ctadl query` and `ctadl go`. The two halves of a model file are consumed by different
commands, so a model given only to the wrong one does nothing:

| heads | consumed by | why |
| --- | --- | --- |
| `source`, `sink`, `sanitizer` | `ctadl query` | they define the search, which runs over a finished index |
| `query` | `ctadl query` | it says which paths of that search to report |
| `propagation`, `bridge`, `access_paths`, `dispatch`, the mode heads | `ctadl index` | they become facts the index fixpoint consumes, and it is fixed by the time a query runs |

Passing one file to both commands is normal, and each says what it is ignoring rather than
dropping it silently (see [Phases](#phases)). Adding a `bridge` or a `propagation` after indexing
means re-running `ctadl index`.

```bash
ctadl index my-app --models libc-propagations.ctadl
ctadl query my-app --models sources-and-sinks.ctadl --output results.sarif
ctadl go /path/to/app.apk --name my-app --models my-models.ctadl   # all three steps
```

### Queries

A run of `ctadl query` answers one query: which of the flows from the sources to the sinks it
reports a path for, or, when its right side names `absorbing`, where the taint of the sources is
absorbed. A model file states it with a `query` statement:

```
// One path from some source to some sink. Also what runs when no query is written.
query(source -> sink);

// One path for each source that reaches a sink.
query(each source -> sink);

// One path for each sink that is reached.
query(source -> each sink);

// One path for each connected pair.
query(each source -> each sink);

// One flow path for each source and each argument of a function with no body and no model
// that it reaches.
query(each source -> each absorbing);
```

A query is a statement with no body, ended by `;` like a fact. Its argument is two sides joined
by `->`, the source side on the left. Each side has a quantifier, `each` or `any`, and leaving it
off means `any`. Each side names a relation, `source` on the left and `sink` or `absorbing` on
the right. Bare, a side is every source or every sink the run matched, from any model file and
from the import (a Flowy program declares its own). A `source` or `sink` side may also select by
kind (see [Kinds](#kinds)); `absorbing` takes no `kind` constraint. `name` is an optional
attribute of the query, a string.

Write `S` and `T` for the sources and sinks the two sides select:

| query | reports | nothing reported means |
| --- | --- | --- |
| `any S -> any T` | one path, if any source in `S` reaches any sink in `T` | no source in `S` reaches a sink in `T` |
| `each S -> any T` | for each source in `S` that reaches a sink in `T`, one path from it | that source reaches no sink in `T` |
| `any S -> each T` | for each sink in `T` that a source in `S` reaches, one path to it | no source in `S` reaches that sink |
| `each S -> each T` | for each source in `S` and sink in `T` with a flow, one path between them | that pair has no flow |

One source is a vertex together with whether the source on it is saturating: a saturating and a
plain source on one vertex are two sources, since they can reach different sinks. A source
declared on a function is one source per call site. One sink is a vertex. A source on a sink's
own vertex reaches that sink only by a route that leaves the vertex and comes back to it across
a call. Every reported path is a real path of the index from a source in `S` to a sink in `T`;
which path is reported is not promised, and the output is the same every time.
[query.md](query.md) states this contract.

A call to a function with no body and no model does nothing with its arguments, so taint that
reaches one stops there: the function absorbs it. `absorbing` on the right side asks where that
happens. An absorption is such a callee and an argument position `k` (0 or more; the return
value is none), and the query reports flow paths from the sources to the arguments of calls to
it:

| query | reports | nothing reported means |
| --- | --- | --- |
| `any S -> any absorbing` | one flow path, if any source in `S` reaches an absorption | no source in `S` reaches one |
| `each S -> any absorbing` | for each source in `S` that reaches an absorption, one flow path from it | that source reaches none |
| `any S -> each absorbing` | for each absorption a source in `S` reaches, one flow path to it | no source in `S` reaches that absorption |
| `each S -> each absorbing` | for each source in `S` and absorption with a flow, one flow path between them | that pair has no flow |

A callee has no body and no model by the test the index's `CTADL0111.call-without-body`
notification uses, so every callee an absorbing query names, that notification names too. A
callee the index has a summary for, from a `propagation` or another index-time model, has a
model: taint into an argument its model says nothing of is not reported. A function named only
by `source` or `sink` heads has none. A sanitizer ([Sanitizers](#sanitizers)) cuts an absorbing
query's flow paths as it cuts a sink query's, and a callee that a function-anchored sanitizer
names, on any port, does not absorb, nor does an argument of a call that is a sanitizer site. One
absorption is one callee argument, however many calls reach it. An argument that holds a sink,
selected or not, does not absorb: a flow into it is
what a sink query reports, and the sink function's other arguments still absorb. A source on an
argument of such a call reaches its absorption only across a call or through a global, as a
source on a sink's vertex reaches that sink. An absorbing query needs no sink: one is answered
with sources alone, and sinks declared beside them still match and get their results. A run
answers one question, so an absorbing run reports no `C0001` result and a sink run no
absorption; for both, run `ctadl query` twice.

- **The default is one path.** When no loaded model file holds a `query`, `query(source ->
  sink);` runs. A written query replaces it. The built-in defaults hold no query.
- **One query per run.** A second `query` among the files one `ctadl query` loads, in the same
  file or another, is a load-time error that names both, even when the two say the same.
- **The cover.** For a path from every source that reaches a sink and a path to every sink that
  is reached, run twice: once with `query(each source -> sink);` and once with
  `query(source -> each sink);`.
- **Cost.** An `each source` form runs one search per source, so its time grows with the number
  of sources, and a source on a function counts once per call site. `each source -> each sink`
  reports up to one path per pair. An `each absorbing` search runs until nothing is left, since
  it counts the calls it reaches each absorption at. No form has a limit.
- **Keep the query in a file of its own.** `ctadl index` records a digest of the model files that
  declare a source or a sink, hashed whole, and `ctadl query` warns that the index should be
  rebuilt when its own such files differ: the index's dispatch models were checked against those
  endpoints. A query edited in a file that also declares a source or a sink raises that warning,
  though the index does not depend on the query. A file that declares no source or sink is never
  hashed, such as one that holds only a query or only sanitizers, so one set of sources and sinks
  can be asked several questions, with or without sanitizers:

  ```bash
  echo 'query(source -> each sink);' > per-sink.ctadl
  ctadl query my-app --models sources-and-sinks.ctadl --models per-sink.ctadl --output per-sink.sarif
  ```

- **Phase.** `ctadl query` and the query step of `ctadl go` read `query` statements. `ctadl index`
  ignores them, as it ignores a rule with only `source` and `sink` heads, and counts them in its
  message (see [Phases](#phases)).
- **Errors.** A `query` with a body (`:-`), with an anchor (`F::query(…)`), sharing a statement
  with another head, with a side that names another relation (the left side names `source`,
  the right side `sink` or `absorbing`), with a side attribute other than `kind` or an operator
  other than `=`, `!=` and `in`, with a `kind` constraint on `absorbing`, with a variable or
  `_`, or with an attribute other than `name` is a load-time error. The model check reports
  them, and a second query, as `CTADL0012`.
- **Not in JSON.** The JSON model format cannot state a query. A query in a `.ctadl` file applies
  to the endpoints of JSON files loaded beside it.

`query`, `each`, `any` and `name` are not reserved: elsewhere in a file they mean what they
meant before, such as a function named `query` or a `name = …` attribute.

The SARIF says which query the run answered, in `runs[0].properties.query`: `text`, the query in
one canonical spelling (`any` left out, set members sorted, no name), `name` when the query has
one, and `results`, the number of path results. A result does not name the query, and every path
result is a `C0001.tainted-path` result. An absorbing run writes `C0007.absorbing-function`
results of kind `review` instead, and `results` counts them. Each names its source and, in
`absorbed`, the callee, the argument and the call its flow path reached it at, and gives, in
`flowPathLength`, the number of steps of that flow path, in place of a code flow; under
`each absorbing` it also counts, in `callSitesReached`, the calls its search reached that
argument at ([query.md](query.md#reading-the-output)). A model check (below) answers no query
and records none.

### Kinds

A source or a sink may carry a `kind`, a string that names what it is. Nothing requires one, and
there is no default: a head without `kind` gives its endpoints none. A kind changes which paths
are reported only through a query that selects by it, and the output reports it.

```
source(F::return, kind = "UserInput") :-
  fun(F, name = "getParameter", parent = "Ljavax/servlet/ServletRequest;");
sink(F::arg(1), kind = "CommandInjection") :-
  fun(F, name = "exec", parent = "Ljava/lang/Runtime;");

// Restricted by kind, and named.
query(each source(kind = "UserInput") -> sink(kind in {"CommandInjection", "SqlInjection"}),
      name = "injection");
```

A side selects by `kind` with the attribute operators of a body atom: `=`, `!=` and `in { … }`
over strings, several constraints all holding. `kind` is the only attribute a side takes. A side
with constraints selects a source or a sink when one of its kinds satisfies every constraint, so
it never selects one with no kind: neither `sink(kind = "Log")` nor `sink(kind != "Log")`
selects a sink with no kind. A bare side selects every source or every sink, with kinds or
without. A sanitizer has no kind: it cuts flow paths to every sink, whatever the sink's kinds
(see [Sanitizers](#sanitizers)). A path result lists the kinds of its source in `taintLabels`
and those of its sink in `sinkLabels`, each empty when that end has none;
[query.md](query.md#reading-the-output) says more. [Output relations](#6-output-relations)
says how the kinds of several heads on one port combine.

### The built-in defaults

CTADL ships **propagation-only** defaults in `ctadl-ascent/src/models/defaults/`, one file per
import, chosen by the frontend:

| frontend | file |
| --- | --- |
| dex, apk, jvm, jar | `java-index.ctadl` |
| pcode, c | `native-index.ctadl` |
| lua | `lua-index.ctadl` |
| cil | `cil-index.ctadl` |
| flowy | *(none)* |

Your `--models` files are added on top, and a mode head of yours outranks a default's (see
[Mode priority](#mode-priority)). `--no-default-models` on `ctadl index` or `ctadl go`
leaves `--models` as the complete set. There are no default sources, sinks or sanitizers: what
to search for is yours to say.

### Checking a model file before you index

Only half of matching needs an index. The rules are evaluated against each imported program's
functions, method table and call sites, which needs the import and nothing else; resolving what
they matched to the index's function ids and fanning endpoints out over call sites is the half
that needs the index. Functions are never optimized out, so a source
or sink on a function is fully decided by the first half.

So `ctadl query` without an index, because the project was never indexed or is being indexed
right now, checks the model files instead of failing:

```bash
ctadl import /path/to/app.apk --name my-app
ctadl query my-app --models sources-and-sinks.ctadl --output check.sarif
```

The output is ordinary SARIF, and its notifications say what the rules selected:

| notification | what it says |
| --- | --- |
| `CTADL0008` | There was no index, so this is a model check, and what a model check cannot decide (below). |
| `CTADL0004` | A rule declared a source, sink, sanitizer or propagation and matched nothing, and why: its body matched no function, or its `local` atom matched no local of the functions it did. |
| `CTADL0010` | A bridge rule paired no functions in the programs checked. |
| `CTADL0011` | What each live rule matched: the count, and a few of the names. |
| `CTADL0012` | A model file that could not be read, a malformed rule or `query`, or a second `query`. The rest of the file is still checked. |
| `CTADL0013` | A side of the query selects no matched endpoint, so the query reports no path. It names the side. A side that selects by kind selects nothing when no endpoint it faces has a kind that satisfies it, as when none has a kind at all. Only a run on an index writes it: a model check answers no query. |
| `CTADL0014` | A sanitizer rule matched a function but may cut nothing, and why (see [Sanitizers](#sanitizers)). Only a run on an index writes it: the reasons need the index's calls. |
| `CTADL0015` | A source, sink or sanitizer port names a field that no access path in the index has, so it matches nothing a field access reaches, and for a Dex or JVM instance field how the index spells it (see [Paths](#paths)). Only a run on an index writes it: the access paths are the index's. |
| `CTADL0100` | The totals. |

Rules are numbered from 0 in file order. The run exits non-zero, because the query asked for
could not be answered, and the built-in defaults are not loaded, as they never are for `ctadl
query`. What a model check cannot tell you:

- **Call-site anchors** count the callees the matched call sites name, not the sites.
- **Sanitizer sites.** Which calls a sanitizer applies at depends on the index's call targets,
  so a sanitizer rule is counted by what it matched, as a source or a sink rule is.
- **`arg(_)`** expands over an arity only the index knows; it is counted as one port.
- **A matched function can still be missing from the index.** The query then raises `CTADL0005`.
- **Bridge pair counts.** Whether a bridge paired anything is known; how many calls it covers is
  not.
- **Cross-import bridges.** A bridge's sides can live in two imports, so its verdict means
  something only when the project holds every import the real one will index.

---

## 1. Rules

```
<head>, <head>, … :- <atom>, <atom>, … ;
```

`;` terminates. The body must be satisfied to derive the heads. A rule with no body is a fact:

```
access_paths(".next.next.next");
```

A `query` statement has the same shape as a fact, but is not a rule: it derives nothing, and is
not numbered among the rules. See [Queries](#queries).

Comments are `//` to end of line, or `/* … */`.

**Variables are uppercase.** That is what keeps them apart from the many built-in relation names,
and it means you never have to remember whether `parent` is a relation or a variable. Reserved,
never a variable or an attribute name: `_`, `return`, `arg`, `param`, `local`, and every built-in
relation name.

`_` is a placeholder that matches anything and binds nothing. Each occurrence is independent.

**Every head variable must be bound in the body.**

---

## 2. Types

- **Primitives** — string (`"…"`), integer, boolean (`true` / `false`).
- **Ports** are first class:

  | written | means |
  | --- | --- |
  | `return` | the return value |
  | `arg(2)` | argument 2, 0-based |
  | `arg(_)` | *every* argument, expanded by the engine over the function's arity |
  | `arg(I)` | argument `I`, where `I` is bound in the body |
  | `local(L)` | local variable `L`, bound in the body by `local(F, L)`; sources and sinks only |
  | `self` | the global the port is anchored at, bound by `global(G)`: `G::self.deref` |
  | `arg(0).foo[2]` | argument 0's `foo` field, then offset 2 |
  | `arg(4)."weird.field[0]"` | a field whose name contains dots and brackets |

  `arg(_)` is expanded from the arity for a function, and from the actual-parameter list for a
  call site. If the arity is unknown you get a warning and no expansion.

  A `local(L)` port hangs off the function `L` is a local of, never a call site or another
  function: `source(F::local(L)) :- fun(F, name = "handle"), local(F, L, name = "buf");`.

  **A `local(L)` port names one value of the local, its first.** Each assignment to a local is a
  new SSA version of it, and the port is seeded at the lowest version left in the index graph:
  version 0, the incoming value, when the local is read before it is assigned, and otherwise its
  first assignment (in straight-line code, the first in program order). A value assigned to the
  same local later is another version, which the port does not name. A source's taint reaches a
  later version only through a flow from the first, and a sink on a local is reached only through
  its first version:

  ```c
  void reuse(void) {
    int x = first() + 1;
    sink_a(x);         // reached from local(x)
    x = second() + 1;  // a new value in x: a later version
    sink_b(x);         // not reached from local(x)
  }
  ```

  `source(F::local(L)) :- fun(F, name = "reuse"), local(F, L, name = "x");` finds a flow path to
  `sink_a` and none to `sink_b`. To reach a later value, name what produces it, here the return
  of the call of `second` in `reuse`:

  ```
  source(S::return) :-
    callsite(C, S, callee_string = G), fun(G, name = "second"), fun(C, name = "reuse");
  ```

  and, for a sink, the argument of the call that reads it. Compiled code reuses locals: R8
  allocates Dalvik registers, so one register such as `v0` can hold many unrelated values in one
  method, and the dex frontend returns every call into one `retval` local. A rule that makes every
  local of a function a source covers each local's first value only. A local whose versions were
  all folded away (a copy of another variable, such as `int x = first();`, is merged into it
  before indexing) has no version to seed: the query warns and the port seeds nothing.

  A `self` port hangs off a global, which every function shares ([ir.md](ir.md), G2), so it is
  anchored at no function and at no call site: `source(G::self.deref) :- global(G, name =
  "g_data");` taints the C global `g_data`'s storage wherever it is read. A propagation may name
  a global on one side; it is the other side's function's summary
  (`propagation(F::return <- G::self.f) :- fun(F, name = "get"), global(G, name = "LC;");`). A
  flow between two globals is no function's, and a bridge needs no global, since both of its
  sides already share them: both are errors. Where a front end puts a global's storage is its
  convention ([ir.md](ir.md), front ends): a C global's port is `G::self.deref`, a Java static
  field's `G::self.f` with `G` the class, a binary's memory `G::self[A].deref` with `G` the
  import's `<import>::ram`.

- **Anchored ports** hang a port off a function, a call site or a global: `F::return` is "the
  return port in `F`". The anchor may be a variable or a literal name.
- **Flows** connect two anchored ports: `A -> B`, `A <- B`, `A <-> B`, and the deep reads
  `A <-* B` and `B *-> A` (see [Deep reads](#deep-reads)).

### Paths

A port can be extended by a **path** that reaches *through* the value. A path is a sequence of
fields and offsets with no variable in it; a port plus its path is the model-level counterpart of
an **access path**, which is a variable plus a path:

```
path    := segment*
segment := '.' name           -- a field: .deref, .foo
         | '.' "quoted"       -- a field whose name is not a plain identifier: ."[]", ."a.b"
         | '[' int ']'        -- a numeric offset: [8], [-1]; '.[8]' is the same
```

Paths are always literal, never bound to a variable.

- **`.deref`** is the pointee. C data often arrives through out-parameters: `read(fd, buf, n)`
  taints `arg(1).deref`, not `arg(1)`.
- **Offsets** are pointer arithmetic, a different kind of segment from a field whose name looks
  numeric: `arg(1)[8].deref` is what pcode emits for `*(p + 8)`.
- **Quoted names** take a segment out of the grammar, so a field literally named `a.b` is
  `."a.b"`.

There is no wildcard segment, and `.*` is an error: a port names exactly the paths it spells
(S17 of [ir.md](ir.md)). Use a sink's `wildcard` or a source's `saturating` instead, or `."*"`
for a field literally named `*`. A port path is put in normal form, so `arg(0)[0].f` is
`arg(0).f` and `arg(0)[8].#value` is `arg(0).#value`.

Frontends spell an array element differently, and the port must match:

| frontend | port |
| --- | --- |
| dex, jvm | `arg(0)."[]"` |
| cil | `arg(0)."[]"`, and `arg(2).deref` for what a struct receiver or a `ref`/`out` parameter points at |
| lua | `arg(0)."[_elem_]"`, and `arg(0)."[3]"` for the literal key `t[3]` |
| C (tree-sitter) | `arg(0)[3]."[]"` for `a[3]`; `a[0]` and `a[n]` are both `arg(0)."[]"` |
| pcode | `arg(0)[8]` |

On lua a source-level `t[3]` is the *field* `[3]`, not offset 3. The tree-sitter C frontend lowers
a subscript as the pointer arithmetic it is, so one path can hold both: the index is an offset,
and the element read at that address is the field `[]`.

Frontends also spell a field differently. Dex and JVM name an instance field by its class, name
and type descriptor, `<Lcls;->name:type>`, which is no plain identifier, so a port quotes it:

```
sink(F::arg(0)."<Lsan/Buf;->data:Ljava/lang/String;>", kind = "buf") :-
  fun(F, name = "buf", parent = "Lsan/Sink;");
```

A static field is its class's global's, by its plain name: `G::self.data` with `G` the class
`Lsan/Buf;` (see the `self` port above). The query steps onto a field only along an access path
the index has, so a port written `arg(0).data` for an instance field matches nothing a field
access reaches. When no access path in the index has the field at all, `CTADL0015` names the
port, with the spelling the index has for a member of that name. A static field of that name in
any class is such an access path, and silences it.

---

## 3. Input relations

These are the program, as the language sees it. Each has some required columns followed by
optional **attributes**; an attribute you do not mention is not constrained.

| relation | columns | attributes |
| --- | --- | --- |
| `fun(F)` | fully qualified function name | `name`, `arity`, `language`, `parent`, `signature`, `has_code`, `import` |
| `name_of(F, N)` | function, one of its names | — |
| `callsig(K)` | a distinct static **call signature** | `name`, `parent`, `signature`, `qualified-id`, `language`, `import` |
| `param(F, Index)` | function, parameter index | — |
| `local(F, L)` | function, one of its declared local variables | `name` |
| `global(G)` | a declared global | `name`, `import` |
| `callsite(F, Site)` | the *caller*, the site | `callee_string` |
| `subclass(Sub, Super)` | two classes, direct edge | — |
| `subclass*(Sub, Super)` | reflexive transitive closure | — |
| `subclass+(Sub, Super)` | transitive closure | — |
| `uses_field(F, Fld)` | function, field it loads, stores or updates | — |
| `allocator(F)` | a C heap allocator's entry point (native code) | `kind`, `by` |

Notes worth having:

- **An attribute has at most one value.** `fun(F, name = N)` binds `N` once, and
  `fun(F, name != "x")` and `fun(F, name = N), N != "x"` are the same test.
- `F` is the function's **full name**, the IR's own: `Lcom/example/Foo;->bar(I)V`,
  `<EXTERNAL>::system@00101008`, `os.execute`. To name one function exactly, test it:
  `fun(F), F = "os.execute"`.
- `name` is the **simple** name the frontend gives the function: `bar`, `system`, `execute`.
- `name_of` relates a function to its simple name and to the **other names** a frontend knows it
  by — on pcode, the namespace-qualified `<EXTERNAL>::system` and Ghidra's own spelling before a
  leading `_` is stripped. "Some name of `F` matches" is a join:

  ```
  sink(F::arg(0)) :- name_of(F, N), regex_match(N, "system$");
  source(F::return) :- fun(F), !(name_of(F, N) && N = "getenv");
  ```

  The full name is not a `name_of` row; it is `F`.
- `local` lists every local a function declares, under the name the program text gives it.
  `L` is opaque: it is not an integer, so it cannot index an argument, nor an argument index
  a local. A rule whose `local` atom ran and matched nothing is reported by `CTADL0004` as a
  local not found, naming the local and counting the functions it was asked about.
- `arity`, `has_code`, `param` and `local` read the IR, so they match nothing for a function the
  IR does not hold, such as a Lua external. `name` / `signature` / `name_of` and `F` itself are
  the supported shape for such a callee. A Java stub for a method the program calls but does not
  define is in the IR, with no body: `has_code = false` matches it.
- `parent` is the declaring class, where the frontend has a class hierarchy (Java, CIL, Lua).
  Elsewhere it matches nothing, which is fail-closed.
- **A method inherited from outside the program** (Java). A call reaches the method of the
  nearest class of the program that declares it. When none does, the call gets a stub with no
  body, named after the class the call names. So an app class inheriting a platform method
  gets its own stub: `names.get(0)`, for a `Names` extending `ArrayList<String>`, calls
  `Lcom/example/Names;->get(I)Ljava/lang/Object;`, whose `parent` is `Lcom/example/Names;`.
  A rule with `parent = "Ljava/util/ArrayList;"` misses it. Key the model on the platform class
  through `subclass*`, and add `has_code = false` to leave out an app class's own override,
  which has a body:

  ```
  source(F::return) :-
    fun(F, name = "get", parent = P, has_code = false),
    subclass*(P, "Ljava/util/ArrayList;");
  ```

  `subclass*` is reflexive, so the rule also matches a call naming `ArrayList` itself.
  `subclass` holds an edge from each class of the program to its direct superclass and to each
  interface it implements, defined in the program or not, and no edge out of a class the
  program does not define. So name a class the app's own classes extend or implement:
  `Names` reaches `ArrayList`, but not `List`, which only `ArrayList` implements.
- `callee_string` is the fully qualified callee (joinable with `fun`) or, for an indirect call,
  the variable the program text calls through.
- `callsig` is a **different universe from `fun`**, not a view of it. `fun` is built from the
  method table, which holds implementations; `callsig` is built from the call sites, so it names
  types the program never declares — `Ljava/util/Iterator;` has no implementation row anywhere,
  and only `callsig` can select it. It carries no `arity` or `has_code`: a signature key is
  composed from a call site, not read out of an import's method table. Its `language` and
  `import` are those of the import the call site was read from. Collecting
  the keys costs a pass over every statement, so an import pays for it only when some rule reads
  `callsig`; a rule that reads it against an import collected without them matches nothing.
- `global` lists the program's declared globals, by name. A global is its name ([ir.md](ir.md),
  G3): a name two imports declare is one global, and `import` matches each of them. A rule
  whose `global` atom matches nothing is reported as `CTADL0004` (`globalNotFound`).
- `allocator` lists the entry points of a C heap allocator, in native code (a pcode or C
  import) only. `kind` is `"malloc"` (returns a fresh block: `malloc`, `calloc`, `memalign`,
  …), `"realloc"` (returns a block holding its first argument's contents), `"free"`, or
  `"internal"` (`mallopt`, `malloc_trim`, `malloc_consolidate`, …). `by` says how it was found:
  - `"name"`: its simple name, or its full name without leading underscores, is one of the
    allocator names in `ctadl-ascent/src/models/portcullis/allocator.rs`.
  - `"shape"`, for a pcode import only: it has no allocator name, but has dlmalloc's shape.
    `free` and `realloc` read the header word just before the pointer they are passed. Every
    entry point writes the memory those two write themselves, at constant addresses, hundreds
    of times. The kind comes from the signature and the number of callers. This is what finds
    the allocator in a stripped binary. A pick is a heuristic, so `ctadl index` reports every
    one as `CTADL0109`, saying whether its body was skipped. C source names its allocator, so
    a C import is searched by name only.

  A function has at most one row; a name wins over a shape. Finding the by-shape rows costs a
  pass over every function body of a pcode import, which pays for it only when some rule reads
  `allocator`. The native defaults do: they skip every allocator's body, found either way.

Every relation name is built in. A file cannot define one, so a name that is not in the table is a
typo and is reported as one.

---

## 4. Attributes

In a body atom, an attribute takes any of:

```
attr = expr      attr != expr     attr < expr
attr > expr      attr <= expr     attr >= expr
attr in { … }
```

`=` with an unbound variable **binds** it; every other operator compares against something already
known. So `fun(F, name = N)` reads out the name and `fun(F, name = "append")` filters on it.

`attr = _` means "has one, whatever it is". That is what makes `!fun(F, parent = _)` say "`F` has
no parent".

A set is a comma-separated list of primitives:

```
fun(F, name = "append", parent in {"Ljava/lang/StringBuffer;", "Ljava/lang/StringBuilder;"})
```

---

## 5. Operators

These sit in atom position but are not relations: they filter, they never generate.

| written | means |
| --- | --- |
| `regex_match(X, "pattern")` | regex match |
| `X in { … }` | membership |
| `X = Y`, `X != Y` | equality |
| `X < Y`, `<=`, `>`, `>=` | ordering (numeric on integers, lexicographic on strings) |
| `A && B`, `A \|\| B`, `(…)` | boolean combination |
| `!atom` | negation |

### Negation

A negated **atom** requires every variable in it to be bound by positive atoms to its left, with
`_` as the way to say "any value at all":

```
source(F::return) :- fun(F), !fun(F, parent = _);       // F has no parent
```

A negated **group** is one existence check over a whole subquery, and the variables local to it
are existentially quantified:

```
source(F::return) :- fun(F), !(name_of(F, N) && regex_match(N, "^get"));
```

That reads "no name of `F` matches `^get`". Written as two separate negations it would mean
something else entirely — `N` would not be shared.

---

## 6. Output relations

The point of a model file is to derive these.

| head | takes | attributes |
| --- | --- | --- |
| `source(<port>)` | an anchored port | `kind`, `saturating` (default `false`) |
| `sink(<port>)` | an anchored port | `kind`, `wildcard` (default `true`) |
| `sanitizer(<port>)` | an anchored port | — |
| `propagation(<flow>)` | a flow within **one** function | — |
| `bridge(<flow>)` | a flow between **two** functions | — |
| `access_paths("…")` | a literal path | — |
| `K::dispatch(<flow>)` | a flow within **one** call signature | — |
| `K::dispatch(…)` | — | `resolve` (`"inline"` / `"skip"`), `closure_shaped` |
| `skip_analysis(F)`, `analyze(F)` | a function | `priority` (default `0`) |
| `mem2reg_full(F)`, `mem2reg_window(F)` | a function | `priority` (default `0`) |
| `frame_store(F)`, `frame_update(F)` | a function | `priority` (default `0`) |
| `noreturn(F)`, `returns(F)` | a function | `priority` (default `0`) |

- **`kind`** is optional: an annotation that names what the source or the sink is. A head
  without it gives its endpoints no kind; there is no default. Kinds do not make endpoints:
  heads that match one port, with kinds or without, give one source or sink carrying every kind
  they gave (a saturating and a plain source on one port stay two sources), so a port with two
  kinds is one `C0003` or `C0004` result and counts once in the matched totals of a query run's
  `CTADL0100`. The model check still counts each rule's matches. A kind changes which paths are
  reported only through a query that selects by it, and a side that selects by kind never
  selects an endpoint with no kind, `!=` included (see [Kinds](#kinds)). A path result carries the kinds of its source in
  `taintLabels` and those of its sink in `sinkLabels`. By convention a source's kind names what
  an adversary controls (`UserInput`), a sink's kind names the effect of reaching the sink
  (`CommandInjection`), and a model should not use one kind for both. Nothing checks this.
- **`saturating`** (source only): any path *extending* the source port's path is tainted too,
  recursively. Reach for it when callers index into the value. C's `argv` is the motivating
  case: `argv[1]` is read at an offset path (`[8].deref`) that is a sibling of the `.deref` the
  source names, so a precise source never reaches it.

  ```
  source(F::arg(1).deref, kind = "argv_input", saturating = true),
    source(F::arg(1).deref.deref, kind = "argv_input", saturating = true) :-
    fun(F, name = "main");
  ```

  A precise source on a pointer does reach an address computed from it (`q = &p[2]`); what it
  does not reach is the memory at that address. Leave it off for precise sources like `getenv`.
- **`wildcard`** (sink only): the sink matches any extension of the port's path, one
  that reaches the argument from a caller or a callee included, and the finding names the
  extension (`startActivity`'s `arg(1)` reports `arg(1).<extras>.k` when a helper did the
  `putExtra("k", ...)`). On by default; set `false` to require the exact path.
- **`dispatch`** attaches a model to a call *signature* rather than a function, and **replaces**
  the site's target set with it: one summary row instead of every implementation CHA can reach.
  Anchor it at a `callsig` key. It says exactly one thing —

  | written | means |
  | --- | --- |
  | `K::dispatch(return <- arg(0))` | a summary flow; the receiver is `arg(0)`, as on a `propagation` |
  | `K::dispatch(return.#value <-* arg(0))` | a summary deep read ([Deep reads](#deep-reads)) |
  | `K::dispatch(resolve = "inline")` | defer to hybrid inlining regardless of the threshold |
  | `K::dispatch(resolve = "inline", return <- arg(0))` | inline, and apply this summary flow too |
  | `K::dispatch(resolve = "skip")` | this call moves nothing; the target set is discarded |
  | `K::dispatch(closure_shaped = true)` | a report-time marker; nothing resolves differently |

  A flow and an attribute in one head is an error, but for `resolve = "inline"`, so "forgot the model" and "meant to discard"
  stay different documents. Several flow heads on one key accumulate into one summary. Because a
  dispatch model takes the callee bodies out of the analysis along with the edges, it belongs on
  methods whose behaviour is fixed by the interface they implement — see the commentary in
  `ctadl-ascent/src/models/defaults/java-index.ctadl`.
- **`skip_analysis`** keeps a function's body out of the index: its signature is lowered and its
  blocks are not, so the function's other models are its *entire* behavior, and the calls its
  body made are gone from the call graph. Without it a `propagation` *adds* to what the body
  derives. A marked function with no `propagation` moves nothing.

  ```
  skip_analysis(F), propagation(F::return <- F::arg(0)) :- fun(F, name = "transfer");
  ```

  | | without `skip_analysis` | with it |
  | --- | --- | --- |
  | summaries from the model | yes | yes |
  | summaries derived from the body | yes | **no** |
  | the body's indirect calls feed hybrid inlining | yes | **no** |
  | flow *through* the body, and through the calls it makes | tracked | **not tracked** |
  | the body's calls appear in the call graph | yes | **no** |
  | call sites *of* the function use the model | yes | yes |

  Reach for it when the model is more accurate than the body (a wrapper or stub whose real
  behavior lives elsewhere), or when the body is degenerate: an unwinder, a dispatcher or an
  assembly thunk whose summary costs the index far more than it contributes. To keep a
  function's call edges and suppress only its dataflow, it is not the tool.

  `F::skip_analysis()` is the same head written with an anchor, and `skip_analysis("…")` names a
  function by its full name — for a native symbol that is the decorated one, such as
  `<EXTERNAL>::abort@00101008`, so binding through `fun(F, name = …)` is usually what you want.
- **`analyze`** is the opposite of `skip_analysis`: the function's body is lowered. It exists to
  override a `skip_analysis` from another rule, such as one in the built-in defaults (see
  [Mode priority](#mode-priority)).
- **`mem2reg_full`** / **`mem2reg_window`** force or forbid full stack-slot promotion for a native
  function, whatever its size and whatever `ctadl index --mem2reg` says. Full promotion gives every
  stack slot its own local, even one whose address escapes; `ctadl index` names each function
  where that may lose flows in its `notifications.sarif`.
- **`frame_store`** / **`frame_update`** coarsen or keep a native function's frame updates,
  whatever `ctadl index --frame` says. With `frame_update` (the default) SSA versions the stack
  frame, so a load sees only the writes that reach it; with `frame_store` every load of a slot sees
  every store to it.

- **`noreturn`** says a call to the function never returns, as `exit` does: before SSA, the
  index ends each block at its first direct call of such a function and drops the code after
  it, and a Java call that names the method is cut the same way. A function whose body reaches
  no `return` once those calls end their blocks never returns either, and its callers are cut in
  turn, to a fixpoint within each import. **`returns`** is the opposite: a call to the function
  may return, whatever the defaults or the body say. The built-in defaults mark `exit`,
  `abort` and `_Exit` (native code), `System.exit` and `Runtime.halt` (Java) and `wp_die`
  (PHP), whose `'exit' => false` form does return. The front ends end the block themselves after
  PHP's `exit` and `die`, Python's `sys.exit` and `os._exit`, and C's calls of a function
  declared `_Noreturn`.

  These eight are *mode* heads: each takes one function and is read as that function's import is
  lowered (SSA, then codegen). So a rule with one must be satisfied within one import — its body
  may not split into parts that share no variable, because those are joined only after every
  import is lowered.

### Mode priority

The mode heads come in four pairs of opposites, each choosing one setting of a function: its
body (`skip_analysis` or `analyze`), its stack-slot promotion (`mem2reg_full` or
`mem2reg_window`), its frame writes (`frame_store` or `frame_update`) and whether a call to it
returns (`noreturn` or `returns`). Each head may say
`priority = N`, an integer constant; a head that does not say has priority 0.

- Of the modes claimed on one function's setting, the **highest priority wins**, whatever order
  the files and rules are read in.
- Two rules claiming **the same mode** at one priority agree, and that is fine.
- Two rules claiming **different modes** at the winning priority is an error, naming the function
  and both rules, unless a higher claim settles it. `ctadl index` stops on it before lowering the
  import, and a model check (`ctadl query` without an index) reports it.
- The pairs are independent: `skip_analysis(F)` and `mem2reg_full(F)` never conflict.

The built-in defaults claim their modes at `priority = -100`, so any rule of yours that names no
priority outranks them:

```
// The native defaults skip the allocator's body; analyze this one anyway.
analyze(F) :- fun(F, name = "malloc");

// Two files of your own disagree; this one wins.
skip_analysis(F, priority = 10) :- fun(F, name = "parse_config");
```

Each output relation takes exactly one port, flow or path. Several are written as several
comma-separated heads:

```
propagation(F::return <- F::arg(0)),
  propagation(F::return.#value <- F::arg(1)),
  propagation(F::arg(0).#value <- F::arg(1)) :-
  fun(F, name = "append", parent in {"Ljava/lang/StringBuffer;", "Ljava/lang/StringBuilder;"});
```

### Flows

```
F::return <- F::arg(0)      // argument 0 flows to the return value
F::arg(1) -> F::arg(0)      // the same thing, written the other way
F::arg(2).foo <-> F::arg(0).bar   // sugar for two directed flows
```

A **propagation** is one function's summary, so both ports must be anchored at the same function
and neither may be anchored at a call site. A **bridge** is the opposite: its two ports name two
different functions, usually in two different imports.

#### A port pair is a prefix substitution, not a filter

A flow does **not** mean "taint sitting exactly at the input appears exactly at the output". Taint
at the input path *plus any suffix* lands at the output path plus that suffix. The two paths are a
level shift. Take `u = id(t)`, with taint stored at `t.f`:

| model on `id` | means | taint at `t.f` lands at |
| --- | --- | --- |
| `F::return <- F::arg(0)` | `u.X ← t.X` | `u.f`: the suffix rides along |
| `F::return <- F::arg(0).f` | `u.X ← t.f.X` | **`u`**: the port *consumed* the `.f` |
| `F::return.f <- F::arg(0)` | `u.f.X ← t.X` | `u.f.f`: the port *added* a level |
| `F::return.f <- F::arg(0).f` | `u.f.X ← t.f.X` | `u.f`: consumed and re-added |

A longer input path **unwraps** and a longer output path **wraps**; neither narrows what the
model matches. A propagation is an assignment between its ports, and this is the IR's forward
rule: every suffix of the source carries to the destination ([ir.md](ir.md#assignment)). Whether
it is a store or a copy follows from the output path, as for any assignment. When testing a model, probe at the level the port predicts. The worked matrix is
`ctadl-ascent/tests/tnt/port_*.tnt` (flowy) and `ctadl-ascent/tests/integration/port_semantics.rs`
(Lua).

One asymmetry: a **sink** port covers the paths reachable at its vertex, so a sink on `return`
also sees `return.f`. A sink cannot say "the object itself, but not its fields".

#### Object flow and taint flow

A bare pair is **object flow**: the output *is* the input, so everything reachable through the
input is reachable through the output. An output ending in `#value` is **taint flow**: the output
was computed from the input, and nothing reachable through the input becomes reachable through it.
It is the model form of `y = value(x)` ([ir.md](ir.md#assignment)): `y.#value` gets the labels at
`x` and `x.#value`, and no suffix rides along. Object flow implies taint flow; the reverse does not
hold.

```
// `sb.append(x)` hands back `sb` itself, and what it appends is only taint.
propagation(F::return <- F::arg(0)),
  propagation(F::return.#value <- F::arg(1)),
  propagation(F::arg(0).#value <- F::arg(1)) :-
  fun(F, name = "append", parent = "Ljava/lang/StringBuilder;");
```

With `x.f` tainted, the bare `return <- arg(1)` would taint `return.f`; the `#value` port does
not. Use object flow where a function hands back the object it was
given (`this` from a builder, an element out of a container) and taint flow for anything computed:
strings, numbers, parsed, encoded and formatted results. A sink on `p` observes `p.#value`, so a
taint-flow result is reported like any other.

A propagation obeys the type the front end gives the parameter it writes, as a summary derived
from a body does: a row reaches the caller only where its output path is one the caller shares.
Under `shared_fields`, the default, a write to the whole parameter or to its `#value` stays in the
callee ([ir.md](ir.md#assignment), S8), and a field such as `arg(0).f` reaches the caller; under
`shared` every path does; under `copied` none does. The index leaves such a row out and counts it
on the `models:` line of `ctadl index`. A parameter the front end does not declare, such as one of
a Lua library function's, is `shared`. The JVM, Dex and CIL front ends give a receiver and every
other reference `shared`, in a library method's stub too, so `arg(0).#value` reaches the caller's
variable, every copy of it, one made before the call included, and the field it was loaded from;
Lua gives every parameter of a function it defines `shared_fields`.

So a value written into a receiver's own `#value` reaches a caller one call up only if that
caller's parameter is `shared` too, not `shared_fields` as every C and Lua parameter and a Java
primitive is. A value held in memory reaches it either way. So the default models write a mutated
receiver's taint twice, at `arg(0).#value` and at `arg(0)."#contents".#value`, a field no source
program can name, and read both back. A sink is wildcard by default, so it sees `."#contents"`
too.

#### Deep reads

An ordinary flow cannot say "the result is computed from the whole object". `F::return <-
F::arg(0)` gives the result the receiver's own labels and moves each field to the same field of
the result, but a label stored in `o.name` never reaches `o.toString()` itself. A **deep read**
says it:

```
F::return.#value <-* F::arg(0)    // the result's value reads arg(0) and everything under it
F::arg(0) *-> F::return.#value    // the same thing, written the other way
```

The star sits next to the **source**: `<-*` reads the right port, `*->` the left one. The
destination gets the labels of the source port and of every path under it, at any depth, through
fields, offsets, `.deref` and `#value` ([ir.md](ir.md#models)). It is not also an ordinary flow:

- the destination's fields get nothing, so a load of `r.name` from `r = o.toString()` stays
  clean, and a sink on `return.f` does not fire;
- nothing moves back from the destination to the source;
- a `saturating` source's saturation does not cross: the destination gets the label, not its
  descendants.

`F::return.#value <-* F::arg(0)` and `F::return <-* F::arg(0)` both put the labels where a sink on
`return` observes them ([ir.md](ir.md#ports-and-the-observable)). Prefer `#value` for a digest:
it says what the result's value was computed from, and leaves the result itself, the reference,
as it was. The destination may be any path the model names, including an argument
(`F::arg(0).#value <-* F::arg(1)`: the first argument absorbs the second).

A deep read is a `propagation` or a `K::dispatch` flow. It composes like any other: a function
that returns `digest(o)` gets the summary `return.#value <-* o` itself, and so does its caller.
A call that only hybrid inlining resolves gets no deep read (see the
[approximations register](limitations.md#approximations-register)), and a string constant
crosses one only when it is the object read itself, not a field of it. A Flowy test program
states the deep summaries it expects with `where summaries [return.#value <-* o]`, and forbids
one with `</-*`, as in `ctadl-ascent/tests/tnt/deep_to_string.tnt`.

### Bridges

A bridge connects a callee matched in one program to its implementation in another. The **left**
port of each flow is side A, the call side; the **right** is side B, the implementation. The
arrow is the direction: `->` is into the callee, `<-` is out of it, `<->` is both.

```
bridge(F::arg(0) -> G::arg(0).stack[1]),
  bridge(F::arg(1) -> G::arg(0).stack[2]),
  bridge(F::return <- G::arg(0).stack[-1]) :-
  fun(F, name = "mylib.add", language = "lua"),
  fun(G, name = "l_add", language = "pcode");
```

Every bridge head over one `(rule, F, G)` triple accumulates into **one** bridge with several
ports, which is what keeps three ports on one callee argument from aliasing each other. A bridge
maps no globals: every function shares them already ([ir.md](ir.md), G2), so a flow in through
one function, held in a native global, and out through another crosses without one.

This rule mentions two programs, and no single import satisfies its body. That works because the
body is split into connected components, each accumulated as the imports stream past and joined
once at the end — see [§8](#8-how-a-rule-is-evaluated).

A bridge is the declarative counterpart of [the JNI bridge](jni.md), for the
boundaries no built-in pass sees: a Lua script calling a C function registered in a `luaL_Reg`
table, a call through a table field or a `dlsym`'d pointer, or a `RegisterNatives` entry whose
class the JNI pass could not recover.

- **Ports name slots, not declaration order.** A map is right only for the frontend the method
  was observed through: Dex numbers parameters by register (a `long` or `double` takes two), JVM
  by argument position. `arg(_)` is rejected: a wildcard has no correspondent on the other side.
- **`return` is the normal return.** A Java method's exception return is never mapped.
- **Every match pairs with every match.** A rule whose `F` matches three callees and whose `G`
  matches two implementations bridges six pairs. Narrow the atoms when that is not what you want.
- **It attaches inside the callee.** The bridge gives `F` a summary that every call site of it
  uses, which is why a bridge cannot be anchored at a call site: it would name only the
  statically emitted calls, precisely not the indirect and virtual ones a bridge exists for.
- **It is index-time only.** It creates call facts the index consumes; `ctadl query` ignores it
  and says so.

A bridge that goes wrong (a side matching nothing, a wrong slot, a wrong path) produces *fewer
flows*, not an error. `ctadl index` logs one line per bridge rule at `info`, and it is the one
place a *mis*-paired bridge shows:

```
bridge my-models.ctadl:3: 1 from, 1 to, 1 pair(s) bridged
```

**Composition past the seam is exact-match only.** Every path a bridge writes is literal, and a
pathful port composes with the callee's summary only where that summary's endpoint lands on
exactly that path or a prefix of it. A summary that lands deeper leaves a residue the analysis
does not track, and the flow is dropped silently. So the Lua example above has a precondition the
syntax does not show: `l_add` itself needs `propagation` rules at the map's paths, because a
native frontend derives offset-only paths and can never mention `.stack[1]`. When you know the
residues a callee produces, declare those paths with `access_paths`.

A bridge over a pair the built-in JNI pass also links bridges it twice. For a `Java_…` method,
which should rarely need one, pass `--no-jni-bridge` to `ctadl index`.

### Call-site anchors

A port anchored at a call site denotes the actual at that call, so a source or sink can apply to
some calls of a function and not others:

```
// `emit`'s argument is a sink only when called from inside `handleRequest`.
sink(S::arg(0), kind = "TaintedData") :-
  callsite(C, S, callee_string = G), fun(G, name = "emit"), fun(C, name = "handleRequest");
```

A call site matches by the callee it **names**: a call written against `Base.run` matches a rule
selecting `Base.run`, not an override `Mid.run` it may dispatch to. Only sources, sinks and
sanitizers take a call-site anchor; a propagation and a bridge are whole-function summaries.

### Sanitizers

A `sanitizer` head says that what a call hands back on a port is safe: a flow path that takes
the call's output on that port is not reported, whatever its sink.

```
// What escape returns is safe: sqlSink(escape(data)) is not reported, sqlSink(data) is.
sanitizer(F::return) :- fun(F, name = "escape");

// Only escape's calls inside handleRequest.
sanitizer(S::return) :-
  callsite(C, S, callee_string = G), fun(G, name = "escape"), fun(C, name = "handleRequest");
```

- **The port** is `return`, `arg(N)`, `arg(_)` or `arg(I)`, extended or not by a
  [path](#paths), anchored at a function or a call site. A `local(L)` or `self` port, a global
  anchor, and any attribute, `kind` included, are load-time errors, which a model check reports
  as `CTADL0012`. Heads that match one port give one sanitizer. The access path a port names
  covers the access paths that equal or extend it; a sanitizer adds no access path, and there
  is no `.*`.
- **Where it applies.** A sanitizer on a function applies at each call site of it whose every
  resolved target carries a function-anchored sanitizer on that port. At a virtual call that may
  also reach an override without one it applies nowhere, because the call's summary does not say
  which target a flow went through. A sanitizer anchored at a call site applies at that site,
  whatever its targets. Each call and port where one applies is a *sanitizer site*.
- **What it cuts** is the call's output on the port: a step that carries what the call writes
  back to the caller onto the port, at the access path it names or an extension of it. That is
  the call's summary or a `propagation`, from another argument of the call or from a global the
  callee read, and a return out of the callee's body. What goes into the call is not cut: the flow from an argument
  into the body, the steps and sinks inside the body, and a source on the port itself all stay.
  An argument port cuts what the call writes to that argument, and nothing already there:
  taint in a buffer before `escape_in_place(buf)` stays in it. A flow path that takes a
  sanitized output is not reported, and the query looks for another between the same ends
  ([query.md](query.md#sanitizers)).
- **Every sink.** A sanitizer has no kind and cuts flow paths to every sink, of every kind. A
  function that is safe for some sinks and not others (an HTML escape before a SQL sink) is left
  a plain `propagation`, at the cost of reporting its safe uses too.
- **It needs a crossing to cut.** A call to a function with no body and no `propagation` has no
  summary, so no flow path crosses it: it already cuts every flow, for every sink, by accident.
  A sanitizer on it cuts nothing more until the index has a `propagation` for it; the two
  together say "data flows through `htmlspecialchars`, and what comes out is safe". The
  propagation is read by `ctadl index`, the sanitizer by `ctadl query`. The built-in defaults
  declare no sanitizer; some have propagations for escaping functions, and PHP's have none for
  `htmlspecialchars` or `mysqli_real_escape_string`.
- **Only the calls the flow path crosses itself.** A call to a wrapper whose body calls the
  sanitizer is crossed by the wrapper's summary, which hides the inner call, so it is not
  sanitized: declare the wrapper a sanitizer too.
- **Phase.** `ctadl query` and the query step of `ctadl go` read sanitizers. `ctadl index`
  ignores them and counts them in its message ([Phases](#phases)), and its index is the same
  with or without them. A sanitizer cannot be written in the JSON format.
- **Output.** A sanitizer adds no result, and no property to a flow path result: it is never a
  `source` or a `sink` and gives no `taintLabels` or `sinkLabels`. When the run applied a
  sanitizer site, `runs[0].properties.query` and `CTADL0100` record how many as
  `sanitizerSites`. `CTADL0004` and `CTADL0011` count sanitizer rules as they count source and
  sink rules, and a function the index lacks gets `CTADL0005`.
- **`CTADL0014`** names a sanitizer rule that matched a function when one of these reasons says
  it may cut nothing, with the first that holds:

  | reason | the rule |
  | --- | --- |
  | `noCallSite` | has no sanitizer site, and the index has no call of a function it matched. A function behind a `dispatch` model, whose calls the model replaced, is one. |
  | `targetNotSanitized` | has no sanitizer site, and a call of a function it matched can also reach a target with no function-anchored sanitizer on the port. |
  | `writesPastArguments` | has a site at a call whose built-in model writes past the call's arguments, between the caller's own variables, so none of those rows lands on the port. Android's `Intent` and `Bundle` extras getters and setters are such calls: a sanitizer on `getStringExtra`'s return cuts nothing, and a `propagation` does not help. The rule still cuts a step that crosses the call onto the port another way: `putExtra`'s built-in summary copies the receiver to the return, so a sanitizer on its return cuts `send(new Intent().putExtra("k", s))`. The reason is chosen by the callee's name alone, so a rule named with it may cut nothing or may cut such steps. |
  | `noBodyOrSummary` | has sites, and none of their callees has a body or a summary, so no step crosses those calls. Add a `propagation` for them. |

  A rule is judged by what it matched alone. A function-anchored sanitizer whose calls all reach
  an unsanitized target is named `targetNotSanitized` even where another rule's call-site anchor
  makes the same call a sanitizer site.

  The reasons are read from the rule's matches and the index's calls, not from the flow paths,
  so `CTADL0014` names no other rule, and a rule it does not name can still cut nothing: one
  whose sites no tainted flow path crosses, or one on a source's own port, which a sanitizer
  does not cut (*What it cuts*, above). To see what a rule cuts, compare the results of runs
  with and without it.
- **What it cannot say.** A guard or a validator (`is_numeric`, a whitelist) works through a
  branch condition, which the analysis ignores. A sanitizer holds for every source and every
  sink, and none hangs off a global. One below the port's root, such as `F::return.body`, does
  not cut a saturating taint that crosses the call above that access path, at `return`: that
  taint stands for every access path under `return`, `.body` included, and a later read of
  `.body` in the caller is reported. A plain source's taint at `return.body` is cut, and its
  taint at `return.hdr` is not.

### `access_paths`

`access_paths(".next.next.next");` registers a path with the indexer. The index extends a path
only to paths the program and the models mention, so a path nobody writes is a flow that silently
does not happen. Use it for the residues a bridged callee produces, or for a structure deeper than
the code ever spells, and sparingly: the path set is what bounds the analysis.

---

## 7. Modes: what makes a rule executable

A rule is **well-moded** when every operator has all its variables bound by atoms **to its left**.
This is a load-time error, checked strictly left to right:

```
source(F::return) :- regex_match(F, ".*Foo.*"), fun(F);   // error: F is not bound yet
source(F::return) :- fun(F), regex_match(F, ".*Foo.*");   // fine
```

The engine is then free to reorder — it runs filters as soon as their variables exist and picks
the cheapest generator otherwise. Join order is the engine's business; modedness is yours,
because it is the part you can see.

### One parsing wrinkle

`arity < -1` and a mistyped `arity <- 1` differ by one space, and maximal munch takes the arrow.
The two positions are disjoint (arrows only in output arguments, comparisons only in attribute
position), so the parser says "arrow not allowed here" rather than pointing one token past the
mistake. Write the space.

The same goes for an arrow right after a path segment. An unquoted segment name may contain
`<`, `>`, `-` and `*`, so `F::return.#value<-*F::arg(0)` reads `#value<-*F` as one segment and
then fails with a syntax error. Write a space before the arrow: `F::return.#value <-* F::arg(0)`.
A port that ends in `)` or `]` needs none.

---

## 8. How a rule is evaluated

The body is split into **connected components** by shared variables. Each component is evaluated
against every import as it streams past, and its solutions accumulate; the components are joined
after the import loop ends.

Nearly every rule has one component and notices nothing — its solution set is the union over
imports. The exception is the bridging shape above, whose two sides live in two programs: there,
the cross product after the loop *is* the pairing.

Nothing is retained between imports but the bindings. The relation tables are built per import and
dropped with it, which is what keeps a multi-artifact index streaming rather than resident.

### Phases

The engine is phased. `ctadl index` keeps the `propagation` / `bridge` / `access_paths` /
`dispatch` / mode heads; `ctadl query` keeps the `source` / `sink` / `sanitizer` ones and the
`query` statement. Each says how many rules contributed nothing to it, and a rule contributing at
least one head to the running phase is never counted:

```
source(F::return), propagation(F::return <- F::arg(0)) :- fun(F, name = "openConnection");
```

is live in both phases and warned about in neither. `ctadl index` also counts the `query`
statements it ignores, in the same message.

`ctadl index` does match the `source` / `sink` heads too, without reporting on them: a matched
endpoint in a call signature's targets refuses that signature's `dispatch` model, so a file with
both kinds of rule belongs on both commands. It does not match `sanitizer` heads: a sanitizer
refuses no `dispatch` model, and the index is the same with or without them.

---

## 9. Migrating from the JSON format

`ctadl migrate-models` rewrites a JSON / JSON5 / JSONL model-generator file in this language:

```bash
ctadl migrate-models my-models.jsonl            # writes my-models.ctadl
ctadl migrate-models my-models.jsonl -o -       # to stdout
ctadl migrate-models my-models.jsonl --dry-run  # check only
ctadl migrate-models my-models.jsonl --language dex --language jvm  # a file for these languages
```

Some JSON spellings meant more on some frontends than others: a `name` or `signature` also matched
the function's full name on pcode, Lua, C and flowy, and a `qualified-id` matched pcode's
namespace-qualified name. The migration writes a second rule for each, testing the language. A
generator's `in`, or `--language` for a file that is only ever loaded for some languages (the
shipped defaults are), leaves out the rules no language it can match in needs.

The migration is checked by loading it, so a file that translates but does not check is a failure
rather than a surprise on the next index.

A JSON file passed to `--models` goes through the same translation, in memory, every time it is
loaded: `ctadl index`, `ctadl query`, the model check and `ctadl report` run the migration on the
Portcullis engine, exactly as they run a `.ctadl` file. Each JSON file draws one warning per run that the
format is deprecated, and the migration's own warnings are logged with it. A generator that does
not translate fails the command with the errors below, each naming its generator; the model check
reports it and checks the rest of the file. Diagnostics about a migrated file name the JSON file
and the generator index — in provenance, `CTADL0004`, the dead-rule warning and engine errors —
not a line of a translation the author has never seen.

How the JSON constructs map:

| JSON | Portcullis |
| --- | --- |
| `find: methods` | the subject variable `F`, bound by `fun(F, …)` |
| `find: callsites` | `callsite(C, S, callee_string = F)`, ports anchored at `S` |
| `find: dispatch` | the key variable `K`, bound by `callsig(K, …)` |
| `in: {language, languages, import}` | `fun(F, language = …, import = …)`, or the same on `callsig` |
| `signature_match` name/parent | `fun(F, name = …, parent = …)`, and on pcode, Lua, C and flowy a second rule matching the full name, `F = …` |
| `signature_match` qualified-id | `F = …`, and on pcode a second rule matching the namespace-qualified name through `name_of` |
| `name` / `signature` / `signature_pattern` | `fun(F, name = N), regex_match(N, …)`, and on pcode, Lua, C and flowy a second rule with `regex_match(F, …)` |
| `has_code` | `fun(F, has_code = …)` |
| `number_parameters` | `fun(F, arity <op> …)` |
| `uses_field` | `uses_field(F, …)` |
| `Variable(buf).p` source or sink port | `F::local(L).p` with `local(F, L, name = "buf")`, in a rule of its own so the generator's other ports do not depend on it |
| a source's or sink's `kind` | `kind = …` on its head, written exactly when the JSON gives one: an entry with no `kind` becomes a head with none, `source(F::return)` |
| `parent` / `extends` | `fun(F, parent = P)` and one formula over `P` (`!`, `&&`, `\|\|` for a nested `not` / `all_of` / `any_of`), plus `subclass(P, S)` for `extends`, over `S` |
| `any_of` | **several rules with the same head** — that is how Datalog spells "or" |
| `all_of` | more atoms in one body |
| `not` | `!atom`, or `!(a && b)` when the constraint needs two atoms |
| `in_function` | constraints on `C`, the caller column of `callsite` |
| `model: {propagation: [...]}` under `find: dispatch` | `K::dispatch(<out> <- <in>)` |
| `model: {propagation: []}` | `K::dispatch(resolve = "skip")` — a head is an atom, and there is no empty one |
| `model: {resolve: "inline"}` | `K::dispatch(resolve = "inline")` |
| `model: {resolve: "inline", propagation: [...]}` | `K::dispatch(resolve = "inline", <out> <- <in>)` |
| `model: {closure_shaped: true}` | `K::dispatch(closure_shaped = true)` |
| `model: {modes: ["skip-analysis"]}` | `skip_analysis(F)`, and likewise `mem2reg_full`, `mem2reg_window`, `frame_store`, `frame_update`; within a generator the last of each pair wins. Every migrated mode is at priority 0, so two generators that disagree on a function are an error where the JSON let the last one read win (see [Mode priority](#mode-priority)) |

A migrated file means what the JSON meant, with one exception: where the JSON matcher that used
to run these files had a bug or a limitation, the migration takes Portcullis's meaning rather than
reproducing it. `tests/integration/migration_equivalence.rs` pins each of these differences:

- **Universe.** A generator with no `where`, or a top-level `not`, ranged over the method table
  in the JSON, so it missed a lowered function the table does not name and matched nothing on a
  program with no table (flowy). `fun(F)` is every function.
- **Full names.** `name`, `signature` and `signature_match` also accept a function's full name,
  because Portcullis publishes it as a spelling of every function.
- **Lua classes.** `parent` and `extends` matched nothing on Lua in the JSON; Portcullis's
  `parent` and `subclass` include metatable-recovered classes.
- **`in_function` under `not` or `any_of`.** The JSON matcher narrowed the callee set by the
  caller's constraint there. Portcullis tests the caller, as the constraint says.
- **`find: callsites` anchors at the callee a site names.** The JSON attached the endpoint to
  every matching callee and let the resolved call graph find its sites, so a call naming
  `Base.run` also picked up a model on the override `Mid.run`. `callsite` joins on the static
  `callee_string`. Expressing the resolved form needs a relation over resolved targets — a
  `resolves_to(Site, Callee)` or similar, fed from the call graph rather than the program text
  — which is future work.

A migration says what the JSON means or fails: it never writes a rule that matches more or less.
A generator the format does not allow fails, naming the generator and what is wrong with it.
Keys the format allows and that have no effect (`taint`, `forward_self`, an empty `modes` list, an `on-unmatched` or `on-ambiguous` other than `"error"`) are warnings. These the
format allows and Portcullis cannot say fail the migration, naming the generator:

- A `bridge` with no `arguments` map, or an empty one. The JSON format means an identity map over
  the arity the two sides share, which needs the fact base; an empty map bridges nothing, since
  globals need no bridge. Write the map.
- `on-unmatched` / `on-ambiguous: "error"`, which fails the run, and a rule cannot.

---

## 10. Errors

Every diagnostic names a file, line and column, and says what to do:

```
> models.ctadl:4:22: 'F' is not bound at this point. An operator can only test variables that an
  atom to its left has already bound; move the atom that binds 'F' earlier in the body.
```

Deep reads have three errors of their own:

- a star on the destination side (`*<-`, `->*`, `*<->`, `<->*`, `<-*->`): "puts a deep read's
  star on a destination". The star marks the source; write `dst <-* src` or `src *-> dst`. A
  deep read has one direction, so there is no two-way form;
- a deep read in a `bridge`: "a 'bridge' cannot carry a deep read". State it as a
  `propagation` of the callee, which the call composes with;
- a deep read between two globals is no function's summary, like an ordinary flow between
  them.

Rule errors accumulate: a file with three bad rules reports three. A *syntax* error is the
exception — there is no resynchronization point, so it is reported alone.

`ctadl index` and `ctadl query` also log, at `warn`, every rule that was live for the running
phase and matched nothing. That is the condition worth hunting for: a rule that is doing nothing
looks exactly like a clean program.

---

## 11. Recipes

| goal | heads |
| --- | --- |
| Mark a function's output as untrusted | `source(F::return)` |
| Mark a whole value, every offset and field, as untrusted (`argv`) | `source(…, saturating = true)` |
| Flag a dangerous API | `sink(F::arg(N))` |
| Declare what a function hands back safe, for every sink | `sanitizer(F::return)`, and a `propagation` for `ctadl index` when the function has no body |
| Summarize a library function CTADL cannot see | `propagation(…)`, often with a `sink` |
| A result computed from a whole object (`toString`, `hashCode`, a serializer) | `propagation(F::return.#value <-* F::arg(0))`; see below |
| A source or sink only in some calling contexts | a port anchored at a `callsite` site |
| A source or sink on a named local | `F::local(L)` with `local(F, L, name = "…")` |
| Join a callee in one artifact to its implementation in another | `bridge(…)` |
| Apply a model to only some of a project's imports | `fun(F, language = …)` or `fun(F, import = …)` |
| Register a path the code never writes | `access_paths("…")` |
| Trust the model and skip the body | `skip_analysis(F)` |
| Keep a body another rule, or a default, skips | `analyze(F)`, with a `priority` above the other rule's |
| Keep a function the allocator detector picked by mistake | `analyze(F) :- fun(F), F = "FUN_0042d400";` |
| Take a contract method's implementations out of the call graph | `K::dispatch(<flow>)` |
| Discard a call that moves nothing | `K::dispatch(resolve = "skip")` |
| Keep a signature's bodies reachable but off CHA | `K::dispatch(resolve = "inline")` |

### A digest: `toString`, `hashCode`, serializers

A source stored in a field, `o.name = readInput()`, should reach a sink through
`log(o.toString())`. An ordinary `F::return <- F::arg(0)` gives the string the receiver's own
labels only. Model the digest as a deep read of the receiver into the result's value:

```
// Order.toString(): the string is computed from the receiver and everything under it.
propagation(F::return.#value <-* F::arg(0)) :-
  fun(F, name = "toString", parent = "Lcom/example/Order;");

// Every toString() call written against Shape, whatever it dispatches to.
K::dispatch(return.#value <-* arg(0)) :-
  callsig(K, name = "toString", parent = "Lcom/example/Shape;");
```

The `propagation` is the model of one method, which every call that reaches it uses. The
`dispatch` replaces the targets of every call written against `Shape`, so it covers every
subclass, modeled or not, at the price of their bodies. Read every operand: an `equals` reads both
`arg(0)` and `arg(1)`, and a serializer reads the object it is given, which is not always
`arg(0)`. Keep an ordinary copy, not a deep read, where the result is the object itself or a
copy of it, as `String.toString()` is: the copy keeps the object's fields on the result, and a
deep read would leave them empty.

Check the model with a small program before you rely on it: the index's `deep_summary` table
([debugging.md](debugging.md#deep-reads-in-an-index)) lists the deep summaries each function
got, and a function that wraps the call should have one too.

The built-in defaults model Java's and .NET's `toString`, `hashCode`, `equals` and serializers,
and Lua's `tostring`, this way, and keep exact copies for `String`, `StringBuffer` and
`StringBuilder`.

## 12. Tips

- **Check before you index.** `ctadl query` against an un-indexed project tells you which rules
  select something and which select nothing; it needs only the import. See
  [Checking a model file before you index](#checking-a-model-file-before-you-index).
- **Group families with sets.** `fun(F, name in {…}, parent in {…})` models a library's methods
  in one rule.
- **Get the ports right for the language.** Java taints through `return` and `arg(N)`; C through
  `.deref` out-parameters.
- **Kinds are your vocabulary, when you want one.** A model needs no `kind`. When you give one,
  it names what the source or the sink is, and a query can select by it. Keep source kinds and
  sink kinds apart, and consistent across files.
- **Ask for what you want reported.** The default is one path. Write `query(source -> each
  sink);` for a path to every reached sink, and keep the query in a file of its own.
- **Do not name lua functions by `%anonN`.** A function with no name of its own is numbered by a
  counter that runs across the whole import, so adding a file renumbers the rest. Pin it by its
  module and a `uses_field` or `arity` test, or give it a name in the source.
- **Propagations at index time; sources, sinks and sanitizers at query time.** Pass the same
  file to both; each command takes its half.
