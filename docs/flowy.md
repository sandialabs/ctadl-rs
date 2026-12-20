# Flowy, the IR's test language

Flowy expresses a CTADL IR program ([ir.md](ir.md)) by hand, with the assertions that test it in the
same text: which taint labels must and must not reach a point, and which summaries a function
must and must not have. It is how the IR's semantics and the engines that compute it are tested:

- `frontends/ctadl-flowy/tests/semantics/*.flowy`, the semantics corpus: one program per rule of
  [ir.md](ir.md), run on the reference implementation, `ctadl_ir::semantics`.
- `ctadl-ascent/tests/tnt/*.tnt`: programs run on the engines, the index and the query.

The two are one language; the extension says which harness runs a file. `ctadl import` takes a
`.tnt` file as Flowy (`ctadl-ascent/src/main.rs:1449`). The rules are numbered F1–F17 so that
code and tests can cite them. Every example below is a program the test of F17 runs, and each
names the fixture it is taken from.

The grammar is in `frontends/ctadl-flowy/src/parse.rs:169`. The VS Code extension in
`frontends/ctadl-flowy/vscode-flowy` highlights it, and its grammar must follow this one.

## Syntax

### Lexical rules

**F1.** Whitespace (space, tab, CR, LF) and `//` comments, to the end of the line, separate tokens
and may appear between any two of them, even inside an access path.

- An **identifier** is `[A-Za-z_][A-Za-z0-9_]*`.
- The **keywords** are `var`, `def`, `where`, `summaries`, `copied`, `shared_fields`, `shared`,
  `goto`, `return`, `ptr`, `value` and `_`. They are reserved: none names a variable, function,
  global, parameter or block label, though one may name a field after a `.` (`p.value`). A
  summary names a return value with `return` (F8), and a call ignores a result with `_` (F5). A
  keyword is a whole word, so `returnx` and `_x` are identifiers.
- An **integer** is decimal with an optional sign, and fits in 64 bits.
- A **string** is double-quoted, with the escapes `\"`, `\\`, `\/`, `\b`, `\f`, `\n`, `\r`, `\t`
  and `\uXXXX`; its text is kept as written.
- After a `.`, `deref` is the deref segment and `#value` the value segment (F6). Flowy has no
  escape, so a field named `deref` cannot be written.

### Grammar

**F2.** A program is a sequence of definitions. The grammar is a PEG: alternatives are ordered and
the first that matches wins, so `y = value(a);` is a `value` operand and never a call of a function
named `value`.

```text
program       = { def } ;
def           = "var" variable ";"
              | "def" function_name "(" [ param { "," param } ] ")" [ ":" int ] [ where ]
                "{" { block } "}" ;
param         = [ "copied" | "shared_fields" | "shared" ] variable ;
where         = "where" "summaries" "[" [ entry { "," entry } ] "]" ;
entry         = port ( "<-" | "</-" | "<-*" | "</-*" ) port ;
port          = "return" [ "(" int ")" ] { segment } | access_path ;
block         = block_label ":" { stmt } terminator ;
stmt          = access_path "=" operand { "," operand } ";"     (* assignment *)
              | dest { "," dest } "=" access_path actuals ";"   (* call with results *)
              | access_path actuals ";" ;                       (* call *)
dest          = "_" | access_path ;
actuals       = "(" [ operand { "," operand } ] ")" ;
terminator    = "goto" block_label { "," block_label } ";"
              | "return" [ operand { "," operand } ] ";" ;
operand       = "ptr" "<" function_name ">"
              | "value" "(" access_path ")"
              | access_path | int | string ;
access_path   = variable { segment } ;
segment       = "." ( "*" | "#value" | field | "[" int "]" | string ) ;
function_name = ident ;
variable      = ident ;
block_label   = ident ;
field         = ident | keyword ;
```

The last four are identifiers, and a field may also be a keyword; the nonterminal says what one
names. `source`, `errsource`, `sink` and `errsink` are not in the grammar: an endpoint is written
as a call (F9), and its taint label is an identifier in an operand's place.

### Programs and files

**F3.** A file is one program. Several programs of one project (G3) are written in one file
separated by lines `// --- program ---` (`frontends/ctadl-flowy/src/lib.rs:292`); each program is
the file with the other programs' lines blanked, so an error's position is a position in the file.
Any function may call any other regardless of definition order, and a global is visible in every
function. Two functions of one name are an error, and so is a function named `source`,
`errsource`, `sink` or `errsink`.

```flowy
// fixture: frontends/ctadl-flowy/tests/semantics/g03_two_programs.flowy
var g;

def PutG() {
s:
  a = source(S);
  g.deref = a;
  return;
}

// --- program ---
var g;

def Get() {
s:
  r = g.deref;
  sink(r, S);
  return;
}
```

### Functions and blocks

**F4.** `def F(p_0, ..., p_n): k where summaries [...] { blocks }` defines `F`.

- **Parameters** are the IR's parameters, in order. A parameter's type (`copied`, `shared_fields`,
  `shared`, default `shared_fields`), written before its name (`shared p`), is the IR's
  `ParameterType`: which of its access paths the caller shares with the callee, and so which of
  the callee's writes to it reach the caller's argument ([ir.md S10](ir.md#calls)). A parameter
  may not have a global's name.
- **`: k`** is the return arity, 0 when absent: every `return` carries `k` values, or it is a
  compile error.
- **Variables** are not declared. A name that is not a parameter or a global is a local of the
  function.
- **Blocks.** A block is a block label, statements, and a terminator. The first block is the
  entry. `goto a, b;` goes to any of its targets, with no condition; a target must be a block label
  of the function. `return e_0, ..., e_{k-1};` returns the `e_j` in order, each any operand but
  `value(..)`.

```flowy
// fixture: ctadl-ascent/tests/tnt/branching_taint.tnt
def BranchingTaint() {
start:
    x = source(Secret);
    goto left, right;
left:
    y = x;
    goto merge;
right:
    y = "safe";
    goto merge;
merge:
    sink(y, Secret);
    return;
}
```

### Statements

**F5.** A statement is an assignment or a call.

| form | meaning |
| --- | --- |
| `y = e;` | a copy (S5); a load when `e` is an access path with segments, `y = x.f` |
| `y.d = e;` | a store, `d` one or more segments |
| `y = e_1, ..., e_n;` | one assignment of several operands, each its own assignment (phi-like) |
| `y = value(x.s);` | `y`'s value is computed from `x.s`'s; `value(..)` is only an assignment's right side |
| `y = ptr<F>;` | a reference to the function `F` (F14) |
| `y.d = f(a_1, ..., a_n);` | a call with a result, then a copy or store of it |
| `y.d, _, z = f(a_1, ..., a_n);` | a call with results, then a copy or store of each, left to right, except the ones `_` ignores |
| `f(a_1, ..., a_n);` | a call, its results ignored |

The destination of any of them may be an access path with segments, so a multi-operand assignment
or a call result can be stored. A call of a function the program defines has no destination, or
one for each value the function returns (F4), `_` for one it ignores; any other count is a compile
error. A call of any other callee may name any number, and a destination its callee returns no
value for gets none (S10). `ctadl-ascent/tests/tnt/multiple_returns.tnt` returns two values and
checks each result and each `return(j)` port. A callee that is the bare name of a function the
program defines is a direct call; any other callee is an indirect call through its access path,
a local holding `ptr<F>` (`r = f(a);`) or an access path with segments (`r = o.op(a);`). An
undefined bare name is an indirect call through a local no one wrote: zero assignments (S10).
Extra actuals bind no formal.

```flowy
// fixture: ctadl-ascent/tests/tnt/value_flow.tnt
def BaseKeepsMemory() {
s:
  p.deref = source(S);
  i = 4;
  q = p, value(i);
  x = q.deref;
  sink(x, S);
  return;
}

def IndexIsValueOnly() {
s:
  i = source(S);
  addr = table, value(i);
  x = addr.deref;
  errsink(x, S);
  sink(addr, S);
  return;
}
```

### Access paths

**F6.** An access path is a variable and a sequence of segments: `.f` a field, `.[k]` an offset,
`.deref`, and `.#value` (S1). `.*` parses and is an error: Flowy has no wildcard. The variable is
a parameter if the function has one of that name, a global if the program declares one, and a
local otherwise.

A field that is not an identifier is written as a string, `."name"`: the array element `."[]"`
of the Java and CIL front ends, or a Java field as the Dex front end spells it,
`."<Lp/C;->f:J>"`. The field is the text between the quotes, so `."f"` is `.f`.

```flowy
// fixture: ctadl-ascent/tests/tnt/quoted_field.tnt
def QuotedField() {
s:
  a = source(S);
  o."[]" = a;
  x = o."[]";
  sink(x, S);
  y = o."<Lp/C;->f:J>";
  errsink(y, S);
  return;
}
```

Access paths are normalized (S2) and classified (S3) as the IR's are, after lowering. So
`p.[4].[4]` is `p.[8]`, `q.[0].f` is `q.f`, a void access path (`p.#value.f`) is a verifier
error, and an address destination `p.[k] = e` is the S5 rewrite `p = e.[-k]`.

```flowy
// fixture: frontends/ctadl-flowy/tests/semantics/s02_normal_form.flowy
def Offsets() {
s:
  a = source(S);
  p.[4].[4].deref = a;
  x = p.[8].deref;
  sink(x, S);
  q.[0].f = a;
  y = q.f;
  sink(y, S);
  return;
}

// fixture: ctadl-ascent/tests/tnt/address_dest.tnt
def AddressDestination() {
s:
  e = source(S);
  p.[8] = e;
  sink(p, S);
  return;
}
```

```flowy
// fixture: frontends/ctadl-flowy/src/lib.rs:1430
// expect-error: there is no wildcard field
def F(a, b): 1 {
s:
    a = b.*;
    return a;
}
```

### Globals

**F7.** `var g;` declares the global `$g` (G1), and `g` names it in every function of the program.
A global is never rebound (G4): a write to the whole variable, `g = e` or `g = f(a)`, is an error,
and its storage is below it (`g.deref`, `g.f`). `y = g` copies the global itself, its address in
C's terms. A parameter of a global's name is an error, so a global is never shadowed.

```flowy
// fixture: frontends/ctadl-flowy/tests/semantics/s13_globals.flowy
var g;

def Set(p) {
s:
  g.deref = p;
  return;
}

def Main() {
s:
  a = source(S);
  Set(a);
  r = g.deref;
  sink(r, S);
  return;
}
```

```flowy
// fixture: frontends/ctadl-flowy/tests/semantics/g04_whole_write.flowy
// expect-error: a global is never rebound
var g;

def Rebind(p) {
s:
  g = p;
  return;
}
```

### Summaries

**F8.** `where summaries [d <- s, ...]` requires `F`'s summary to have the flow from the port `s`
to the port `d`; `d </- s` requires it not to. A port is an access path (F6) on a return value, a
parameter, or a global. `return(j)` is return value `j`, counting from 0, of a function that
returns `k` values (F4), `j` less than `k`. Bare `return` is `return(0)` when `k` is 1; when `k` is
2 or more, a port names its return value with `return(j)`, and when `k` is 0 there is no return
port. Each is otherwise a compile error
(`frontends/ctadl-flowy/tests/semantics/s14_return_port_names_one.flowy`). `d <-* s` and
`d </-* s` do the same for a deep summary, which only a model's deep read makes
([portcullis.md](portcullis.md#deep-reads)): `where summaries [return.#value <-* o]` requires
that the value of the return reads `o` and every access path under it
(`ctadl-ascent/tests/tnt/deep_to_string.tnt`).

```flowy
// fixture: ctadl-ascent/tests/tnt/ex3.tnt
def Main() {
start:
  x.bar = source(Network);
  A(x, y);
  sink(y.foo, Network);
  return;
}

def A(ain, aout)
where summaries [aout.foo <- ain.bar] {
start:
  B(ain, aout);
  return;
}

def B(bin, bout)
where summaries [bout.foo <- bin.bar, bout.bar </- bin.bar] {
start:
  bout.foo = bin.bar;
  return;
}
```

### Endpoints

**F9.** Sources and sinks are written as calls of four intrinsics, with a taint label `L` and an
optional flow-path count `n`:

| form | declares |
| --- | --- |
| `y.d = source(L);`, `y.d = source(L, n);` | a source on a new value, which must reach a sink of taint label `L` |
| `y.d = errsource(L);` | a source on a new value, which must reach none |
| `source(e, L);`, `source(e, L, n);` | a source on `e`, which must reach a sink of taint label `L` |
| `errsource(e, L);` | a source on `e`, which must reach none |
| `sink(e, L);`, `sink(e, L, n);` | a sink, which a source of taint label `L` must reach |
| `errsink(e, L);` | a sink, which no source of taint label `L` may reach |

`e` is any operand but `value(..)`, usually an access path. The taint label `L` is an identifier
that names nothing: it is the same taint label whatever `L` is as a variable or a function, and in
every function. `n`, an integer of zero or more, is the number of flow paths that must reach the
sink or leave the source (F15). A source is the result of a call with a destination, which puts it
on a value of its own, or a call statement, which puts it on `e` (F11); a sink is only a call
statement. A call statement of an endpoint with no taint label, `source(L);` or `sink(e);`, is an
error, and `y = sink(...)` declares nothing (see [Gaps](#gaps)).

```flowy
// fixture: frontends/ctadl-flowy/src/lib.rs:1500
// expect-error: takes an access path and a taint label
def F() {
s:
  source(A);
  return;
}
```

## Semantics

A Flowy program means the IR program it lowers to ([ir.md](ir.md)), observed at its endpoints.
`compile_program_contents` (`frontends/ctadl-flowy/src/lib.rs:410`) lowers it, verifies it
(`CirVerify`), puts each function in SSA form (S16), and then reads the endpoints off the SSA
form.

### Lowering

**F10.** Each construct lowers to the IR's:

| Flowy | IR |
| --- | --- |
| parameter `p_i` | `@p_i`; its entry version, `@p_i_0`, is the one the caller sees, so rebinding `p_i` never reaches the caller (`ctadl-ir/src/ssa/mod.rs:19`) |
| local `x` | `%x`, versioned by SSA at each whole-variable write |
| global `g` | `$g`, never versioned |
| `y.d = e_1, ..., e_n` | the assignment `y.d = e_1, ..., e_n` |
| `y.d, _, z = f(a...)` | `t_0, t_1, t_2 = f(a...)`, then `y.d = t_0` and `z = t_2`, each `t_j` a fresh local |
| `f(a...)` | the call, with no results |
| `goto`, `return` | the terminators; SSA adds the single exit block |

The rest of the IR's syntax (S1–S3, the classification of S5) applies unchanged, and so does its
semantics: a Flowy test asserts what [ir.md](ir.md) says the program means, and nothing of its
own.

### Endpoints

**F11.** An endpoint is a port (S17): it seeds or observes one access path `p` and `p.#value`,
nothing under them.

- **A source on a new value** `y.d = source(L)` lowers to `t = source("%L"); y.d = t`. `source`
  is a function with no body, so the call is zero assignments (S10), and the source is on its
  result, `t`: a value of its own, which the store or copy then moves to `y.d`.
- **Every other endpoint**, `sink(x.s, L)` and the call statement `source(x.s, L)`, lowers to
  `t = x.s; sink(t, "%L")` (or `source(t, "%L")`), and the call is then dropped from the call
  graph. The endpoint is on the access path as written, `x.s`, which the front end reads back off
  `t` (`frontends/ctadl-flowy/src/lib.rs:1131`): `x` at its version there (S16), the memory under
  it flow-insensitively. So a sink observes `x.s` and `x.s.#value`, and the source labels them. An
  endpoint on an expression that is not an access path (`sink(3, L)`) is on `t`, which holds a
  constant.

So endpoints on one access path at one version of its variable are on one vertex (F13), and a
source on a new value is on a vertex no other endpoint is on.

```flowy
// fixture: frontends/ctadl-flowy/tests/semantics/s17_ports.flowy
def ExactPorts() {
s:
  r = source(S);
  x = r.f;
  errsink(x, S);
  v = r.#value;
  sink(v, S);
  return;
}
```

```flowy
// fixture: ctadl-ascent/tests/tnt/shared_vertex_no_route.tnt
def TwoShared() {
s:
  source(b, E);
  c = b;
  errsource(c, F);
  errsink(b, E);
  errsink(b, F);
  sink(c, E);
  errsink(c, F);
  return;
}
```

**F12.** An endpoint on an access path whose variable is a parameter at its entry version, or a
local that is a whole-variable copy of one (`q = p`, transitively), is **anchored at the caller's
argument**: in the engines it is one endpoint per call site of its function, on the argument that
call passes for that parameter, at the same access path, so `sink(p.f, L)` in `F(p)` is on `a.f`
at the call `F(a)` (`ctadl-index/src/facts/query_endpoint.rs:147`); in F14's example,
`sink(c.foo, Inner)` in `H` is on `b.foo` at `G`'s call. Two calls of the function are two flows.
This holds for a sink and a call statement source alike, as for a model's port on an argument. A
function no call reaches keeps the endpoint in its own body. A parameter the function has rebound
(`p = y`) is a value of its own (F10), and neither it nor a source on a new value is anchored.
Anchoring changes what the engines report as flow paths and their count (F15), not the
observable: the reference observes the sink in every instance of the function, the same union.

```flowy
// fixture: ctadl-ascent/tests/tnt/callsite_paths.tnt
def src():1 {
s:
  r = source(S);
  return r;
}

def snk(c) {
s:
  sink(c, S, 2);
  return;
}

def main() {
s:
  a = src();
  snk(a);
  b = src();
  snk(b);
  return;
}
```

```flowy
// fixture: ctadl-ascent/tests/tnt/overwritten_param_sink.tnt
def K(p) {
s:
  p = y;
  errsink(p, S);
  return;
}
def M(x) {
s:
  x = errsource(S);
  K(x);
  return;
}
```

**F13.** A sink reached only by its own source: the query reports no flow path that has no step,
so a source on a sink's vertex (F11, F12) reaches that sink only by a route back to it across a
call or through a global (`ctadl-ascent/src/query_engine/answer.rs:32-37`). With neither,
nothing leads back: not the `#value` round trip or a copy at the empty access path
(`ctadl-ascent/tests/tnt/shared_vertex_no_route.tnt`). A route back goes into a callee and back
to the vertex (`ctadl-ascent/tests/tnt/shared_vertex_across_call.tnt`), across a summary edge
that leads back to it (`ctadl-ascent/tests/tnt/shared_vertex_summary.tnt`, with models), or
through a global: a loop that writes the vertex to a global and reads it back is a flow path
(`GlobalLoop` in `ctadl-ascent/tests/tnt/shared_vertex_no_route.tnt:48-66`). An
endpoint anchored at a call site (F12) is on that call's argument, so a source and a sink on one
parameter reach the sink at a call only by a route back to that argument. The reference observes
such a sink at once, by the source itself, so the comparisons with the reference (F16, F17) leave
it out. `ctadl-ascent/tests/integration/query_contract.rs` checks every query form on
`ctadl-ascent/tests/tnt/shared_vertices.tnt`.

```flowy
// fixture: ctadl-ascent/tests/tnt/shared_vertex_no_route.tnt
def ValueTrip() {
s:
  errsource(b, V);
  y = value(b);
  errsink(b, V);
  return;
}
```

```flowy
// fixture: ctadl-ascent/tests/tnt/shared_vertex_across_call.tnt
var g;
var h;

def Put(p) {
s:
  g.deref = p;
  return;
}

def Entered(x) {
s:
  v0 = x;
  goto loop;
loop:
  v = v0, v2;
  source(v, E);
  sink(v, E);
  Put(v);
  v2 = g.deref;
  goto loop, out;
out:
  return;
}

def OnParam(p) {
s:
  errsource(p, P);
  errsink(p, P);
  return;
}

def Lone(x) {
s:
  OnParam(x);
  return;
}

def StoresParam(p) {
s:
  source(p, L);
  sink(p, L);
  h.deref = p;
  return;
}

def Looper(x) {
s:
  v0 = x;
  goto loop;
loop:
  v = v0, v2;
  StoresParam(v);
  v2 = h.deref;
  goto loop, out;
out:
  return;
}
```

### Labels

**F14.** A Flowy program makes the IR's labels ([ir.md](ir.md)) of two kinds. A taint label `L`
(F9) is the IR label `%L`, a string constant the endpoint's call carries (F11), so it is never a
variable or a function. A function reference `ptr<F>` (F5) is the IR's target label `F` (S11): it
flows like any label and resolves indirect calls, but no endpoint names it. Labels flow as
[ir.md](ir.md) says, and a requirement reads only its own taint label: a `sink(x, L)` is reached
when a source of taint label `L` reaches it, and a source of another taint label that reaches `x`
is not this sink's flow. One variable may be the sink of one taint label and clean for
another.

```flowy
// fixture: ctadl-ascent/tests/tnt/taint2.tnt
def F(y):1 {
s:
  y = source(Outer);
  y.foo = source(Inner);
  x = y;
  z = x;
  return z;
}

def H(c) {
s:
  sink(c, Outer);
  errsink(c, Inner);
  sink(c.foo, Inner);
  errsink(c.foo, Outer);
  return;
}

def G() {
s:
  b = F(a);
  H(b);
  return;
}
```

## Checking

**F15.** What each harness checks:

| | semantics corpus | `.tnt` fixtures | `ctadl import`, `index`, `query` |
| --- | --- | --- | --- |
| runs on | the reference | the index and the query | the index and the query |
| `sink`, `errsink` | reached, not reached | on a flow path, on none | a sink of the run |
| `source`, `errsource` | seeds its taint label | on a flow path, on none | a source of the run |
| flow-path count `n` | ignored | exactly `n` flow paths | ignored |
| `where summaries` | the reference has the flow, or not | the summary has the flow, or not | checked by `index`, failures logged |
| models | none | a sibling `<stem>.models.jsonl` or `.models.ctadl` | `--models` |
| several programs (F3) | one project | not split (see [Gaps](#gaps)) | not split |

- **The semantics corpus** (`frontends/ctadl-flowy/tests/semantics.rs:1`) evaluates each program
  on `ctadl_ir::semantics`. A `sink` must be reached by its taint label and an `errsink` must not.
  A trailing block of `// expect: <function>: <sink> <- <label>` lines, or `// expect: none`,
  lists the whole observable, every sink each taint label reaches. A sink is named by its call as
  written, whitespace collapsed (`sink(q, X)`), and `#k` follows when its function has several
  calls of that text, `k` counting them from 1 in source order. A failed assertion is reported
  with the `file:line` of its sink or `summaries` entry. A file with a
  `// expect-error: <text>` line must fail to compile with an error that says `<text>`.
- **The `.tnt` fixtures** (`ctadl-ascent/tests/integration/flowy_tests.rs:32`) index each program
  and query it, `each source -> each sink`. A flow path
  counts for an endpoint only when its other end is an endpoint of the same taint label
  (`ctadl-ascent/src/codegen/flowy.rs:141`). A `source` must be on a flow path, so a fixture gives
  every source a sink. A summary requirement holds when the index's summary relation has the row
  for the two ports, exactly: a flow into `p.f.g` does not satisfy one into `p.f`. Fixtures the
  engine cannot satisfy yet are listed in `is_known_limitation`
  (`ctadl-ascent/tests/integration/flowy_tests.rs:74`). Run one with `RUST_LOG=warn cargo run -p
  ctadl-ascent --example flowy -- <file>.tnt` to see which check fails.
- **The CLI** treats every endpoint of a `.tnt` import as a source or sink of the run, `err` or
  not, and reports a flow from any source to any sink, whatever their taint labels: the
  taint-label rule of F14 is the test harnesses'. `ctadl index` checks the summary requirements and
  logs failures without failing (`ctadl-ascent/src/cli/mod.rs:827`).

**F16.** Two more tests run every corpus program and every `.tnt` program, and read lines of
their own:

- **Reference parity** (`ctadl-ascent/tests/integration/reference_parity.rs:1`) computes each
  program's observable with the engines and with the reference, each sink restricted to its own
  taint label, and requires every difference to be a row of the
  [approximations register](limitations.md#approximations-register), declared by a line
  `// parity: <row> <adds|loses>: <function>: <sink> <- <label>`, the sink named as in F15. It
  also compares the flow of each `summaries` entry, the index's summary against the reference's,
  whatever the entry requires, and declares a difference as `// parity: <row> <adds|loses>:
  <function>: <dest> <- <source>`, the ports as the entry writes them; deep entries and those with
  a return source are not compared. A line no difference matches is a failure too. A program with a sibling model file, or an `//
  expect-error:` line, is skipped. A sink that a source of its own taint label is on (F13) is
  left out of both sides (`ctadl-ascent/tests/integration/common.rs:589`), and so such a program
  is a `.tnt` fixture, never a corpus program, whose sinks the reference must all satisfy.
- **The pass differential** (`frontends/ctadl-flowy/tests/passes.rs:1`) checks each IR pass
  against the reference (S18). A program that shows a register row's pass approximation says so
  on a line `// passes: loses <pass>, ...` or `// passes: adds <pass>, ...`.

**F17.** The examples in this document are tested
(`ctadl-ascent/tests/integration/flowy_tests.rs`, `doc_examples`). Each ```` ```flowy ```` block
is a program; its `// fixture:` line names an existing file it is taken from. A block with an
`// expect-error:` line must fail to compile with that text. Every other block must pass as a
`.tnt` fixture (F15) when it is one program, and its sinks and errsinks must hold on the engines'
observable, and on the reference's but for a sink that a source of its own taint label is on
(F13).

## Checking a file

`ctadl check FILE.tnt` is for whoever writes a Flowy file that is not a test, such as
[summaries of a native library](jni.md#summarizing-a-library-by-hand). It is experimental. It
reports, in one run:

- every syntax and compile error, each with its line, column and function. `ctadl import` stops
  at the first. A function with an error is left out of the rest of the check, so it reports its
  first error only;
- statements that compile and do nothing, each with a fix:

  | id | the statement |
  | --- | --- |
  | `parameter-rebound` | assigns a parameter as a whole (`out = e;`), which the caller never sees |
  | `unshared-write` | writes `p.#value` when `p` is not `shared`, or anything below a `copied` `p`: the callee's own copy, which the caller never sees (F4) |
  | `undefined-callee` | calls a bare name the file does not define and the function never assigns (F5) |
  | `call-arity` | passes a different number of arguments than the callee has parameters |
  | `destination-overwritten` | a call's destination writes as a whole the variable another of its destinations writes below (`x.f, x = f();`), so the later replaces or lands in the earlier |
  | `undefined-function-reference` | `ptr<F>` of an `F` the file does not define |
  | `no-summary` | a function with statements and no summary: a caller sees no flow through it |

- the summaries each function ended up with, in this document's syntax and with the function's
  parameter names, from indexing the file on its own:

  ```text
  digest_update (line 2): 2 flow(s)
    ctx.st.#value <- data
    ctx.st.#value <- data."[]"
  ```

It exits 0 with no error and 1 with one; `--deny-warnings` makes a warning exit 1, and `--json`
writes the same as one document, with the summaries under each function. It indexes in a scratch
store and never writes the user's. It finds a function by its `def` line, so a `def` must start
a line of its own.

`ctadl check A.tnt B.tnt ...` checks several files, each as the program of its own import, as
`ctadl import` compiles one file: a call or a global reaches only within its file. A function two
files define is a `duplicate-across-files` warning, since an index of both imports has two bodies
of one name. Each file gets its own diagnostics, summaries and count line, then a line for all of
them. With `--json` and more than one file the document is
`{"ok", "counts", "diagnostics", "files": [...]}`, one entry of `files` per file in the
one-file shape and `diagnostics` holding what concerns the files together.

`--against IMPORT` also compares the file with a Java import of the store, the one whose
`native` methods the file summarizes, and with the Java imports under it. It reads their IR,
which takes seconds for a large app, so it is for now and then, not for every edit:

| id | what it found |
| --- | --- |
| `unknown-field` | a quoted field, other than `."[]"`, that no class of the import declares as an instance field and no code of it loads or stores, such as a mistyped Java field name; the fix names the closest field the import declares or uses |
| `stub-unknown` | a `def` named `Java_...` that is no `native` method's JNI name, so no bridge rule joins it |
| `stub-signature` | a `def` whose parameter count or return differs from its method's slots |
| `stub-missing` | `native` methods with no `def` in any of the files checked, as one count |

`--partial` leaves out `stub-missing`, for files that hold only part of the methods, such as one
author's share of a `ctadl stub-natives` file. A part's renamed `def` is still `stub-unknown`; a
deleted one shows as `stub-missing` when the whole set is checked without `--partial`.

A field written as an identifier, such as `.st`, is the author's own name and is not compared.
A field that only native code or reflection touches, such as a `long` handle the C code keeps
its state in, passes when its class declares it. A field of the right name on a class that does
not declare it passes only when some code of the import accesses it under that class, as Java
code may through a subclass.

`ctadl check` checks how a `source` or `sink` is written, not where its taint goes.

## Gaps

Where the implementation does not yet match the design above:

- `y = sink(e, L);` declares nothing: it is an indirect call through a local named `sink`, with no
  error.
- `y = source();`, with no taint label, panics (`frontends/ctadl-flowy/src/lib.rs:1200`), and so
  does a summary port naming a local (`frontends/ctadl-flowy/src/lib.rs:901`).
- An endpoint on a global's access path is not on that access path (F11): a sink is on its copy
  `t`, which observes the same, and a call statement source is a compile error, since a source on
  the copy would label nothing the program reads. The engines' endpoint names a global by its
  name, which the front end does not give (`ctadl-ascent/src/codegen/flowy.rs:579`).
- A taint label that is a parameter's name, a global's name, a string or an integer is accepted
  and gives an IR label like `@p0`, `$#0` or `<const: 3>`; a global's is its index, not its name.
- A trailing argument that is not an integer of zero or more is ignored, not an error.
- Two parameters of one name are accepted, the later one binding the name. Two blocks of one
  block label give a verifier error that does not say so.
- The `.tnt` harness and `ctadl import` compile a file as one program
  (`ctadl-ascent/src/codegen/flowy.rs:298`), so a `// --- program ---` line in a `.tnt` file is a
  comment there, while reference parity and the pass differential split it.
