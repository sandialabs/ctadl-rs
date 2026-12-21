//! What any index engine must save, checked on the `simple` engine's saved tables, and how the
//! engine is chosen.
//!
//! Each test lowers a small C program, indexes it with [`Engine::Simple`], saves the tables as
//! `ctadl index` does and reads them back, and checks one invariant the query relies on: only
//! rows that hold always, `assign` in function order with the global frame last, summaries
//! instantiated between the call's own vertices, no site root, every path in `paths`, every
//! resolution in `resolved_call` whatever its condition, `intent_pair` as the intent sends'
//! resolutions, and `global_flow` as the frame's rows between globals.

use std::collections::BTreeSet;
use std::process::Command;

use ctadl_ascent::cli;
use ctadl_ascent::facts::{
    CallArgId, CallTargetObject, CallTargetObjectKind, CondId, FlowVariable, FormalIndex,
    FunctionId, GLOBAL_FRAME, GlobalId, GuardKind, InsnId, IntentKind, IntentPairKind, Path, Str,
};
use ctadl_ascent::index_engine::source_info::IndexSourceInfo;
use ctadl_ascent::index_engine::{ACTION_PATH, Engine, IndexFacts, IndexResult, unpack_site};
use ctadl_ascent::project::{AnalysisProject, ArtifactImport, ArtifactLanguage, SubImports};

use crate::common::{
    GuardRow, arg, c_fixture, calls, cond_guards, deref, func_id, lower_c, ret, saved_tables,
    store_dir,
};

/// [`lower_c`], then [`saved_tables`].
fn index_c(src: &str) -> (IndexFacts, IndexSourceInfo, IndexResult) {
    let (facts, si) = lower_c(src);
    let result = saved_tables(facts.clone(), &si.sites);
    (facts, si, result)
}

/// The indirect call sites in `caller`, those awaiting resolution.
fn indirect_calls(facts: &IndexFacts, caller: FunctionId) -> Vec<InsnId> {
    let mut insns: Vec<_> = facts
        .callee_info
        .iter()
        .map(|(site, _, _)| unpack_site(site))
        .filter(|s| s.func_id == caller)
        .map(|s| s.insn_id)
        .collect();
    insns.sort();
    insns.dedup();
    insns
}

/// The call whose call-arg vertex `v` is, if it is one.
fn call_of(v: &FlowVariable) -> Option<InsnId> {
    v.as_call_arg()
        .map(|c| CallArgId::try_from(c).unwrap().insn_id)
}

/// `apply` calls the target it is given, so its flow from `x` to its return holds only under
/// the decision of which target `f` holds: under `id`, from `use_id`, it holds; under `zero`,
/// from `use_zero`, it does not.
const APPLY: &str = r"
    int id(int p) { return p; }
    int zero(int p) { return 0; }
    int apply(int (*f)(int), int x) { return f(x); }
    int use_id(int a) { return apply(id, a); }
    int use_zero(int b) { return apply(zero, b); }";

/// A conditional row is in neither `summary` nor `assign`. `apply`'s flow from `x` to its
/// return needs `f` to be `id`, so `apply` publishes no summary row for it and instantiates
/// nothing at `f(x)`. At `use_id`, where the decision holds, the flow is a summary row.
#[test]
fn only_rows_that_hold_always_are_saved() {
    let (facts, si, result) = index_c(APPLY);
    let id = |name| func_id(&si.sites, name);
    let (apply, use_id, use_zero) = (id("apply"), id("use_id"), id("use_zero"));
    let s = &result.summary;
    assert!(
        !s.iter()
            .any(|(f, d, _, src, _)| *f == apply && *d == ret() && *src == arg(1)),
        "apply's flow from x to its return holds only under a decision: {s:#?}"
    );
    assert!(
        s.iter()
            .any(|(f, d, _, src, _)| *f == use_id && *d == ret() && *src == arg(0)),
        "use_id decides f = id, so its flow from a to its return holds always: {s:#?}"
    );
    assert!(
        !s.iter()
            .any(|(f, d, _, src, _)| *f == use_zero && *d == ret() && *src == arg(0)),
        "zero returns a constant: {s:#?}"
    );
    let site = indirect_calls(&facts, apply);
    assert_eq!(site.len(), 1, "apply has one indirect call");
    let instantiated: Vec<_> = result
        .assign_like
        .iter()
        .filter(|(f, dst, _, src, _)| {
            *f == apply && call_of(dst) == Some(site[0]) && call_of(src) == Some(site[0])
        })
        .collect();
    assert!(
        instantiated.is_empty(),
        "f(x)'s callee is decided by apply's callers, so no summary is instantiated there \
         unconditionally: {instantiated:#?}"
    );
}

/// The rows `only_rows_that_hold_always_are_saved` finds missing are saved with their
/// conditions. `apply`'s one conditional edge, `id`'s summary instantiated at `f(x)`, is a
/// `cond_edge` row under the guard `f : id`, closed in `apply`. `use_id` passes `id`, so
/// `settle` discharges that guard at its call, outright; `use_zero` passes `zero`, so nothing
/// settles it there. Every condition a row names is defined in `cond_guard`, none is `true`
/// but a `settle` row's own, and every guard is over a parameter of its function.
#[test]
#[ignore = "red: phase 6"]
fn conditional_rows_are_saved_with_their_conditions() {
    let (facts, si, result) = index_c(APPLY);
    let id = |name| func_id(&si.sites, name);
    let (apply, use_id, use_zero) = (id("apply"), id("use_id"), id("use_zero"));
    let site = indirect_calls(&facts, apply);
    assert_eq!(site.len(), 1, "apply has one indirect call");
    let site = site[0];
    let guards = cond_guards(&result);
    let guards_of = |c: &CondId| guards.get(c).cloned().unwrap_or_default();

    let [(f, dst, dst_path, src, src_path, edge_cond)] = result.cond_edge.as_slice() else {
        panic!(
            "f(x)'s result gets x only if f is id: that is the one conditional edge, \
             and it is in cond_edge: {:#?}",
            result.cond_edge
        );
    };
    assert_eq!(
        (*f, *dst, *dst_path, *src, *src_path),
        (
            apply,
            FlowVariable::call_root(site, ret()),
            Path::EMPTY,
            FlowVariable::call_root(site, arg(0)),
            Path::EMPTY,
        ),
        "the conditional edge is f(x)'s result from its argument, in apply"
    );

    let f_is_id: BTreeSet<GuardRow> = [(
        apply,
        GuardKind::Class,
        FlowVariable::from_root(arg(0)),
        Path::EMPTY,
        Some(CallTargetObject::from(CallTargetObjectKind::FunctionId(
            id("id"),
        ))),
        None,
    )]
    .into();
    assert_eq!(
        guards_of(edge_cond),
        f_is_id,
        "the edge's condition is f : id, over apply's parameter f"
    );

    let call_of_apply = |caller| {
        let c = calls(&facts, caller, apply);
        assert_eq!(c.len(), 1, "one call of apply");
        c[0]
    };
    let settling = |caller| -> Vec<_> {
        let insn = call_of_apply(caller);
        result
            .settle
            .iter()
            .filter(|(q, t, g, _, _)| (*q, *t) == (caller, insn) && guards_of(g) == f_is_id)
            .map(|(.., by, c)| (by.map(|b| guards_of(&b)), guards_of(c)))
            .collect()
    };
    assert_eq!(
        settling(use_id),
        [(None, BTreeSet::new())],
        "use_id's call passes id, which discharges f : id outright (no by guard, under \
         `true`, a condition with no cond_guard rows): {:#?}",
        result.settle
    );
    assert_eq!(
        settling(use_zero),
        [],
        "use_zero's call passes zero, which does not meet f : id: {:#?}",
        result.settle
    );

    // D1's invariants.
    let targets: BTreeSet<(FunctionId, InsnId, FunctionId)> = result
        .final_call(&facts.call)
        .iter()
        .map(|(s, t)| {
            let s = unpack_site(s);
            (s.func_id, s.insn_id, *t)
        })
        .collect();
    let mut named: Vec<(&str, CondId, Option<FunctionId>)> = Vec::new();
    for (f, .., c) in &result.cond_edge {
        named.push(("cond_edge", *c, Some(*f)));
    }
    for (f, .., c) in &result.cond_call {
        named.push(("cond_call", *c, Some(*f)));
    }
    for (caller, insn, g, by, _) in &result.settle {
        let callee = guards_of(g).first().map(|r| r.0);
        assert!(
            callee.is_some_and(|p| targets.contains(&(*caller, *insn, p))),
            "a settle row's guard is a guard of a callee of its call: {:#?}",
            guards_of(g)
        );
        named.push(("settle's callee guard", *g, callee));
        named.extend(by.map(|b| ("settle's by guard", b, Some(*caller))));
    }
    for (caller, .., c) in &result.settle {
        if guards.contains_key(c) {
            named.push(("settle's condition", *c, Some(*caller)));
        }
    }
    for (table, c, func) in named {
        let rows = guards_of(&c);
        assert!(
            !rows.is_empty(),
            "{table} names {c:?}, which has no cond_guard rows: undefined, or `true`"
        );
        assert!(
            rows.iter().all(|r| Some(r.0) == func && r.2.is_formal()),
            "{table}'s {c:?} has a guard that is not over a parameter of its function \
             {func:?}: {rows:#?}"
        );
    }
    for (caller, _, g, by, _) in &result.settle {
        for c in std::iter::once(g).chain(by) {
            let keys: BTreeSet<_> = guards_of(c).iter().map(|r| (r.1, r.2, r.3)).collect();
            assert_eq!(
                keys.len(),
                1,
                "settle names a guard by a one-guard condition, at {caller:?}: {keys:#?}"
            );
        }
    }
}

/// `assign` is grouped by function, in ascending order, and the global frame's rows, which
/// `b = a` makes, come last.
#[test]
fn assign_is_sorted_by_function_with_the_frame_last() {
    let (_, _, result) = index_c(
        r"
        int a; int b;
        void copy(void) { b = a; }
        int id(int p) { return p; }
        int f(int x) { copy(); return id(x); }
        int g(int y) { return f(y) + id(y); }",
    );
    let functions: Vec<FunctionId> = result.assign_like.iter().map(|r| r.0).collect();
    let distinct: BTreeSet<_> = functions.iter().copied().collect();
    assert!(
        distinct.len() > 2,
        "the fixture must have assign rows in several functions: {functions:?}"
    );
    assert!(
        functions.is_sorted(),
        "assign rows are not in function order: {functions:?}"
    );
    assert_eq!(
        functions.last(),
        Some(&GLOBAL_FRAME),
        "the frame's rows come last: {functions:?}"
    );
}

/// A summary is instantiated at a call as an edge between two of the call's own vertices: the
/// call's return vertex gets the actual's, and the variable bound to the result never gets the
/// variable bound to the actual directly.
#[test]
fn an_instantiated_summary_joins_two_call_arg_vertices_of_one_insn() {
    let (facts, si, result) = index_c(
        r"
        int id(int p) { return p; }
        int f(int a) { return id(a); }",
    );
    let (f, id) = (func_id(&si.sites, "f"), func_id(&si.sites, "id"));
    let insn = calls(&facts, f, id);
    assert_eq!(insn.len(), 1, "f calls id once");
    let insn = insn[0];
    let ret_vertex = FlowVariable::call_root(insn, ret());
    let arg_vertex = FlowVariable::call_root(insn, arg(0));
    let rows: Vec<_> = result.assign_like.iter().filter(|r| r.0 == f).collect();
    assert!(
        rows.iter()
            .any(|(_, dst, _, src, _)| *dst == ret_vertex && *src == arg_vertex),
        "id's summary is not instantiated between the call's vertices: {rows:#?}"
    );
    // The variables bound to the call's actual and to its result: a summary rebased onto them
    // would be an edge from one to the other.
    let actuals: BTreeSet<_> = rows
        .iter()
        .filter(|(_, dst, _, src, _)| *dst == arg_vertex && !src.is_call_arg())
        .map(|(_, _, _, src, _)| *src)
        .collect();
    let results: BTreeSet<_> = rows
        .iter()
        .filter(|(_, dst, _, src, _)| *src == ret_vertex && !dst.is_call_arg())
        .map(|(_, dst, _, _, _)| *dst)
        .collect();
    assert!(
        !actuals.is_empty() && !results.is_empty(),
        "the call's vertices are bound to no variable: {rows:#?}"
    );
    let rebased: Vec<_> = rows
        .iter()
        .filter(|(_, dst, _, src, _)| results.contains(dst) && actuals.contains(src))
        .collect();
    assert!(
        rebased.is_empty(),
        "the summary is instantiated onto the actual's variable: {rebased:#?}"
    );
}

/// A deep read makes a site root inside `f`; it flows there like a formal, but no saved table
/// holds it. The encoder refuses one, so the save itself checks `summary`.
#[test]
fn no_site_root_reaches_disk() {
    let (mut facts, si) = lower_c(
        r"
        int k;
        int g(int a);
        int h(int x) { k = x; return x; }
        int f(int o) { int r = g(o); k = r; return h(r); }",
    );
    facts.deep_summary.push((
        func_id(&si.sites, "g"),
        ret(),
        Path::EMPTY,
        arg(0),
        Path::EMPTY,
    ));
    let result = saved_tables(facts, &si.sites);
    assert!(!result.summary.is_empty(), "the fixture has a summary");
    for (table, rows) in [
        ("summary", &result.summary),
        ("deep_summary", &result.deep_summary),
    ] {
        let sites: Vec<_> = rows
            .iter()
            .filter(|(_, n1, _, n2, _)| n1.is_site() || n2.is_site())
            .collect();
        assert!(sites.is_empty(), "{table} has a site root: {sites:#?}");
    }
}

/// Every path in `assign`, `summary`, `deep_assign` and `deep_summary` is in `paths`, which
/// gates every step of the query.
#[test]
fn every_saved_path_is_in_paths() {
    let (_, _, result) = index_c(
        r"
        struct s { int a; int b; };
        void put(struct s *p, int x) { p->a = x; }
        int get(struct s *p) { return p->a; }
        int f(int x) { struct s v; put(&v, x); return get(&v); }",
    );
    let paths: BTreeSet<Path> = result.paths.iter().map(|(p,)| *p).collect();
    let saved: Vec<(&str, Path)> = result
        .assign_like
        .iter()
        .chain(&result.deep_assign)
        .flat_map(|(_, _, p1, _, p2)| [("assign", *p1), ("assign", *p2)])
        .chain(
            result
                .summary
                .iter()
                .chain(&result.deep_summary)
                .flat_map(|(_, _, p1, _, p2)| [("summary", *p1), ("summary", *p2)]),
        )
        .collect();
    assert!(
        saved.iter().any(|(_, p)| !p.is_empty()),
        "the fixture must save a field path: {saved:?}"
    );
    let missing: Vec<_> = saved.iter().filter(|(_, p)| !paths.contains(p)).collect();
    assert!(missing.is_empty(), "paths not in `paths`: {missing:?}");
}

/// `apply`'s call `f(x)` resolves to `id` and to `zero`, each only under the decision its
/// caller makes; both resolutions are in `resolved_call`, and so in the query's call graph.
#[test]
fn resolved_call_includes_conditional_resolutions() {
    let (facts, si, result) = index_c(APPLY);
    let id = |name| func_id(&si.sites, name);
    let apply = id("apply");
    let site = indirect_calls(&facts, apply);
    assert_eq!(site.len(), 1, "apply has one indirect call");
    let final_call: BTreeSet<_> = result
        .final_call(&facts.call)
        .iter()
        .map(|(s, t)| {
            let s = unpack_site(s);
            (s.func_id, s.insn_id, *t)
        })
        .collect();
    for target in ["id", "zero"] {
        let row = (apply, site[0], id(target));
        assert!(
            result.resolved_call.contains(&row),
            "f(x) -> {target} is not in resolved_call: {:#?}",
            result.resolved_call
        );
        assert!(final_call.contains(&row), "f(x) -> {target}");
    }
}

/// An intent whose action is the constant `7` resolves its send to `recv`, the receiver the
/// filter for `7` names: when the constant is local to the sender, and when it arrives through
/// the sender's parameter, from its caller. Each resolution is an `intent_pair` row, and a
/// resolved call.
#[test]
fn intent_pair_is_the_projection_of_intent_decisions() {
    let (mut facts, si) = lower_c(
        r"
        void set_action(void *i, int a);
        void send(void *i);
        void recv(void) {}
        void local_send(void *i) { int s = 7; set_action(i, s); send(i); }
        void param_send(void *i, int s) { set_action(i, s); send(i); }
        void caller(void *i) { param_send(i, 7); }",
    );
    let id = |name| func_id(&si.sites, name);
    facts
        .summary
        .push((id("set_action"), arg(0), *ACTION_PATH, arg(1), Path::EMPTY));
    facts.intent_filter.push((
        Str::from("7"),
        Str::from(""),
        IntentKind::Activity,
        id("recv"),
    ));
    let mut sends = Vec::new();
    for sender in ["local_send", "param_send"] {
        let f = id(sender);
        let send = calls(&facts, f, id("send"));
        assert_eq!(send.len(), 1, "{sender} sends once");
        facts.intent_send.push((
            f,
            send[0],
            send[0],
            FormalIndex::new(0),
            IntentKind::Activity,
        ));
        sends.push((sender, f, send[0]));
    }
    let result = saved_tables(facts, &si.sites);
    let pairs = &result.intent_pair;
    for (sender, f, insn) in sends {
        assert!(
            pairs.contains(&(f, insn, id("recv"), IntentPairKind::Implicit)),
            "{sender}'s send is not paired with recv: {pairs:#?}"
        );
    }
    for (f, insn, receiver, _) in pairs {
        assert!(
            result.resolved_call.contains(&(*f, *insn, *receiver)),
            "an intent pair is not a resolved call: {:#?}",
            result.resolved_call
        );
    }
}

/// `global_flow` is the global frame's `assign` rows between two globals: `b = a` in `copy`,
/// and `d = c` through `set`, which `run` calls through a pointer that `main1` decides.
#[test]
fn global_flow_is_the_frame_rows_between_globals() {
    let (_, _, result) = index_c(
        r"
        int a; int b; int c; int d;
        void copy(void) { b = a; }
        void set(int *dst, int v) { *dst = v; }
        void run(void (*f)(int *, int)) { f(&d, c); }
        void main1(void) { run(set); }",
    );
    let frame: BTreeSet<_> = result
        .assign_like
        .iter()
        .filter(|r| r.0 == GLOBAL_FRAME)
        .filter_map(|(_, dst, p1, src, p2)| Some((dst.as_global()?, *p1, src.as_global()?, *p2)))
        .collect();
    let global_flow: BTreeSet<_> = result.global_flow.iter().copied().collect();
    assert_eq!(global_flow, frame, "global_flow is not the frame's rows");
    for (dst, src) in [("b", "a"), ("d", "c")] {
        let edge = (GlobalId::new(dst), deref(), GlobalId::new(src), deref());
        assert!(
            global_flow.contains(&edge),
            "{dst} = {src} is not in global_flow: {global_flow:#?}"
        );
    }
}

/// Imports `xfer.c` as `name`, into a project `<name>_proj` that is not indexed yet.
fn imported_xfer(name: &str) -> AnalysisProject {
    store_dir();
    let import =
        ArtifactImport::try_create(name, ArtifactLanguage::C, &c_fixture("xfer.c")).unwrap();
    cli::import(&import, cli::ImportOptions::default()).unwrap();
    AnalysisProject::try_create(&format!("{name}_proj"), &[name], SubImports::All).unwrap()
}

/// The engine `project`'s index record names.
fn recorded_engine(project: &AnalysisProject) -> String {
    project
        .index_config()
        .and_then(|c| c.engine)
        .expect("an index record with an engine")
        .engine
}

/// `ctadl index` runs the simple engine, the only one; `CTADL_INDEX_ENGINE` and `--index-engine`
/// may name it, and the flag wins over the variable. A variable that names no engine, `legacy`
/// included, fails the run, and the error names only `simple`.
/// Run as child processes, so the variable is set on each child and never on this shared
/// process.
#[test]
fn the_default_engine_is_simple_unless_overridden() {
    assert!("legacy".parse::<Engine>().is_err());
    assert_eq!("simple".parse::<Engine>(), Ok(Engine::Simple));
    assert!("Simple".parse::<Engine>().is_err());

    let project = imported_xfer("engine_default_xfer");
    let index = |var: Option<&str>, flag: Option<&str>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ctadl"));
        cmd.arg("--store")
            .arg(store_dir())
            .args(["index", &project.name, "engine_default_xfer", "-m"])
            .arg(c_fixture("xfer.json"))
            .env_remove(Engine::ENV_VAR);
        if let Some(var) = var {
            cmd.env(Engine::ENV_VAR, var);
        }
        if let Some(flag) = flag {
            cmd.args(["--index-engine", flag]);
        }
        cmd.output().unwrap()
    };
    for (var, flag) in [
        (None, None),
        (Some(""), None),
        (Some("simple"), None),
        (None, Some("simple")),
        (Some("legacy"), Some("simple")),
    ] {
        let out = index(var, flag);
        assert!(
            out.status.success(),
            "variable {var:?}, flag {flag:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            recorded_engine(&project),
            "simple",
            "variable {var:?}, flag {flag:?}"
        );
    }
    for var in ["fast", "legacy"] {
        let out = index(Some(var), None);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "an unknown engine ran: {stderr}");
        assert!(
            stderr.contains(Engine::ENV_VAR)
                && stderr.contains(&format!("\"{var}\""))
                && stderr.contains("expected `simple`, not"),
            "{stderr}"
        );
    }
    let out = index(None, Some("fast"));
    assert!(!out.status.success(), "an unknown engine flag was accepted");
}
