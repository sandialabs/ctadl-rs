# The index relations option 1b would persist - DO-NOT-MERGE

For the user to read (and edit) before committing to option 1b (`intent.md`). This is not
the design: names, column layout and whether a condition is a column of an existing table or
a table of its own are the design stage's; what is listed is what the query must be able to
read, and where it comes from.

Counts: the regression suite (all 587 indexes, summed), Kong and apisix, from an
instrumented run of origin/main a3010232f (the parent's `instrument.patch` plus a
settlement count, uncommitted, saved at
`/Volumes/Shampoo/tmp/ctadl-query-conditional-edges/instrument.patch`). The repro column is
the parent's relation dump (`/Volumes/Shampoo/tmp/ctadl-funcptr-callee-local-sink-lost/repro/dump/`),
from a version of the repro without the `ptr<second>` caller. Table 4's counts come from a
program in the instrumentation (`settle_stats.rs`) that does what the report does
(`ctadl-index/engines/simple/src/report.rs:46-66`), seeded with tables 1 and 2. The suite run
under it: 619 passed, 7 skipped, 0 failed, 4 xfail, as on main.
"Row" means one row per disjunct: an edge that holds under `C1 ∨ C2` is two rows.

## Terms

- **Guard**: one requirement on a points-to set, stated over an access path
  (`ctadl-index/engines/simple/src/cond.rs:297-309`): `Class` (the path holds an object, or a
  function pointer, of one of a set of classes), `IndexConst` (it holds one of a set of
  strings), `IndexAlloc` (it holds an allocation). A guard is *closed* in `f` when its path is
  rooted at a parameter of `f`, *open* when it is rooted at a call-argument vertex
  `⟨s⟩:arg_i` of `f` (`cond.rs:461`).
- **Condition** (`Cond`, `cond.rs:536`): a conjunction of guards. **Conds**: a disjunction of
  conditions (`cond.rs:834`). Every condition on a saved row is closed in its function.
- **Settling** a callee's guard at a call: the guard is renamed onto the call's argument
  vertex (open in the caller) and resolved against the caller's points-to set
  (`guard_alt`, `analysis.rs:1139-1158`): *discharged* (an allocation or constant of the
  right kind is there, under a condition of the caller) or *renamed* onto a guard over one
  of the caller's parameters, which the caller's own callers settle in turn.

## What the query must read

### 1. Conditional edges (new)

| | |
|---|---|
| Columns | `func_id: FunctionId, dst_var: FlowVariable, dst_path: Path, src_var: FlowVariable, src_path: Path, cond: CondId` |
| From | `edge` rows whose `Conds` is not `{true}` and that touch no deep-read site: exactly what `assign` drops at `ctadl-index/engines/simple/src/output.rs:37` (and :38). They arise from a callee's unconditional summary instantiated at a call decided under a condition (`analysis.rs:662-665`, the repro's `res ⊇ arg0` in `h`), a guarded summary fact whose guards closed (`analysis.rs:666-672` → `raw` → `:842`), a decided `lv[v]` access (`:821-828`), and closure, congruence and the store rule over those. |
| Query needs | Yes: these are the edges the query loses today. |
| Rows | suite 23 edges / 24 rows (of 74,276 edges); Kong 2,876 / 2,885 (of 562,044); apisix 57 / 60 (of 648,131); repro 1 / 1 |
| Change | New. `assign` itself can stay as it is (always-rows only). |

At most 2 disjuncts and 1 guard per condition on all three inputs.

### 2. Conditional call decisions (new, or a condition column on `resolved_call`)

| | |
|---|---|
| Columns | `func_id: FunctionId, insn_id: InsnId, target_id: FunctionId, cond: CondId` |
| From | `resolve` rows (`analysis.rs:738-751`) whose `Conds` is not `{true}`. `resolved_call` keeps them today with the condition dropped (`output.rs:43-53`), so the query enters such a callee from every context. |
| Query needs | Yes, if the query is to honour the condition of the call itself, not only of the edges (requirements C1). |
| Rows | suite 24 (of 119 decisions); Kong 36 (of 416 decisions); apisix 16 (of 49); repro 1. On all three every one is a call that holds *only* under its condition (none also holds unconditionally). |
| Change | New table, or `resolved_call` gains a condition column (design). |

The same goes for **intent sends** (`intent_pair`, `output.rs:55-107`, decisions from
`analysis.rs:774-786`): suite 0 conditional decisions at sends; 0 on Kong
and apisix (Lua has none).

### 3. Conditions and guards (new)

| | |
|---|---|
| Columns | `cond_guard(cond: CondId, guard: GuardId)`, one row per guard of a condition; `guard(guard: GuardId, kind: u8, var: FlowVariable, path: Path, outcome)`, one row per outcome, where `var` is a parameter (closed) or a call-argument vertex `⟨s⟩:arg_i` (open), and `outcome` is a `CallTargetObject` for `Class` (as `call_target_assign` already saves one), a `Str` for `IndexConst`, nothing for `IndexAlloc`. |
| From | The `Cond`s and `Guard`s of tables 1, 2 and 4 (`cond.rs:297-309`, `:536`). Their in-memory handles are interned in run order (`cond.rs:37-40`), so saved ids must be numbered by content for two runs to write the same tables. |
| Query needs | Yes, to evaluate and translate conditions. |
| Rows | Distinct guards on saved edges: suite 17, Kong 16, apisix 10. With the guards of tables 2 and 4: at most about 120 on the suite, 150 on Kong and 60 on apisix (estimate: table 4's keys, renamings and the tracked guards below, overlapping). Conditions: about as many, since every condition measured has one guard. |
| Change | New. |

### 4. Settlement at each call (new; the index does not compute it today)

| | |
|---|---|
| Columns | `caller: FunctionId, insn_id: InsnId, callee_guard: GuardId, by: Option<GuardId>, cond: CondId`: at call `insn` in `caller`, the callee's guard holds when the caller's condition `cond` holds and, if `by` is set, the caller's own parameter guard `by` holds. |
| From | Nothing in today's run. `guard_alt` (`analysis.rs:1139-1158`) settles only guards that some *published* guarded fact brought into a caller (`open_guard` from `raw`, `:836`); a condition on an edge that never reaches a summary, such as the repro's (the sink is inside `h`), is settled nowhere: in the repro's dump `guard_alt` and `open_guard` are empty. It needs a new derivation after the fixpoint, over the finished `call_site` and `points`, like the report's (`report.rs:46-66`): seeded with the conditions of tables 1 and 2, carried up through every call to their function, each guard settled by the same `guard_rules` (`analysis.rs:1130-1159`), its renamed guards and the conditions of its discharges seeding the next callers up, until the condition holds always or an entry is reached. |
| Query needs | Yes: on a Call, which of the callee's guards hold given the caller's; on a Return from a state that took a conditional edge, what that requires of the caller. One table serves both. |
| Rows | suite 65 (15 renamed, 50 discharged); Kong 73 (35 renamed onto a caller's parameter, 38 discharged); apisix 28 (16 renamed, 12 discharged); repro: 1 (estimate: `main` discharges `x1 : ptr<first>` at its call of `h`). On all three every discharge holds under `{true}` in the caller. |
| Change | New, and new index work: a second, positive fixpoint after the main one. Its size on these inputs: the conditions carried up reach 59 functions on Kong (205 carried rows) and 28 on apisix (75 rows); the suite 132 rows over 62 functions (summed over its indexes). |

Call depth is the point of this table: a condition settled two calls up has a renamed row at
the inner call and a discharge at the outer one, and the query composes them as it descends.
Kong already has 35 renamed rows, so conditions settled more than one call up are common
there, not hypothetical.

## What the query could derive instead (optional tables)

- **Tracked guards per function**: the guards over `f`'s parameters that conditions in or
  below `f` need, which is the domain of the per-state bitset. Derivable from tables 1, 2
  and 4. Kong: 60 over 32 functions, at most 5 in one function; apisix: 20 over 12, at most
  3; suite 39 over 36, at most 2.
- **Feasible** (superseded: the query has no entry-point notion and judges a condition only at
  the calls and returns a path takes, `intent.md` Assumptions; nothing uses this):
  whether a condition of `f` is settled by some chain of callers. A search
  that starts inside `f` (a source there), or reaches it by a Return or a Global step, has
  no entry chain; whether it may report a flow that took a conditional edge depends on it
  (requirements C2). Derivable by walking table 4 up the call graph; saved, it would be at most one
  row per seed condition (the distinct conditions of tables 1 and 2: suite 24, Kong 31,
  apisix 13). Seeds settle (reach `{true}`) in 41, 26 and 11 caller functions.

## What does not change, or is index-only

- **`assign`** (`output.rs:34-41`): unchanged if table 1 is separate.
- **`resolved_call`** (`output.rs:46-53`), **`intent_pair`**: unchanged if table 2 is separate;
  otherwise each gains a condition column.
- **`summary`** (`output.rs:19-28`): the query does not read it. A callee's conditional
  `pub_edge` (suite 22, Kong 64, apisix 7, of 10,519, 146,961 and 157,131) already
  reaches the query as table-1 rows of its callers once instantiated (`analysis.rs:666-672`,
  `:842`). Saving it would matter only to a project that loads another's summaries
  (`ctadl-ascent/src/cli/mod.rs:2004-2005`: "Only unconditional `summary` rows are mapped"):
  index-only, and out of the intent unless the user says otherwise (requirements C6).
- **`global_flow`**, **`deep_summary`**, **`deep_assign`**, **`paths`**: unchanged. The global
  frame is unconditional by design (`analysis.rs:172-186`), deep reads stay unconditional
  (`deep.rs:41-44`), and the path set bounds conditional edges as it does the rest.

## The format bump

Any of tables 1-4, or a column added to `resolved_call` or `intent_pair`, changes what a
saved index holds, so `INDEX_FORMAT_VERSION` goes from 9 to 10
(`ctadl-import/src/project.rs:209`, with a line for 10 in the list above it,
`:89-208`). A version-9 index is then refused by `check_index_config`
(`project.rs:1049-1072`) with the existing "re-run `ctadl index`" error. Option (a) and
(c) bump it too; only the tables differ.
