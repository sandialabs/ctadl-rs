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
use ctadl_ascent::codegen::{CallPolicy, CallResolutionStrategy, codegen_program};
use ctadl_ascent::facts::{
    CallArgId, FlowVariable, FormalIndex, Function, FunctionId, GLOBAL_FRAME, GlobalId, IdMap,
    InsnId, IntentKind, IntentPairKind, Path, Root, Str,
};
use ctadl_ascent::index_engine::source_info::IndexSourceInfo;
use ctadl_ascent::index_engine::{
    ACTION_PATH, Engine, IndexConfig, IndexFacts, IndexResult, taint_index_with_config, unpack_site,
};
use ctadl_ascent::project::{AnalysisProject, ArtifactImport, ArtifactLanguage, SubImports};
use ctadl_ir::ProgramInfo;

use crate::common::{c_fixture, store_dir};

/// The engine the saved-table tests run.
const ENGINE: Engine = Engine::Simple;

/// Lowers one C translation unit through SSA and code generation: the facts the index runs
/// on, and the source info that names their functions.
fn lower_c(src: &str) -> (IndexFacts, IndexSourceInfo) {
    let (program, failed, dump) = ctadl_c::parse_c_program(src).expect("parse the C program");
    assert!(!failed, "the C program failed to parse:\n{dump}");
    let mut program_info = ProgramInfo {
        program,
        ..Default::default()
    };
    program_info.program.verify().unwrap();
    ctadl_ir::ssa::transform_program(&mut program_info.program, true);
    let mut facts = IndexFacts::default();
    let mut source_info = IndexSourceInfo::default();
    codegen_program(
        program_info,
        &mut facts,
        &mut source_info,
        CallResolutionStrategy::Mixed,
        CallPolicy::default(),
        &Default::default(),
    );
    (facts, source_info)
}

/// Indexes `facts` with [`ENGINE`], saves the tables into a temporary directory and reads them
/// back: what the query would read.
fn saved_tables(facts: IndexFacts, id_map: &IdMap) -> IndexResult {
    let config = IndexConfig {
        engine: ENGINE,
        ..IndexConfig::default()
    };
    let result = taint_index_with_config(facts, config, Some(id_map));
    let dir = tempfile::tempdir().unwrap();
    result.try_save(dir.path()).expect("save the tables");
    IndexResult::try_load(dir.path()).expect("load the saved tables")
}

/// [`lower_c`], then [`saved_tables`].
fn index_c(src: &str) -> (IndexFacts, IndexSourceInfo, IndexResult) {
    let (facts, si) = lower_c(src);
    let result = saved_tables(facts.clone(), &si.sites);
    (facts, si, result)
}

fn func_id(id_map: &IdMap, name: &str) -> FunctionId {
    id_map
        .get_function_id(Function(name.into()))
        .unwrap_or_else(|| panic!("no function named {name:?}"))
}

fn ret() -> Root {
    Root::formal((-1i16).into())
}

fn arg(i: i16) -> Root {
    Root::formal(i.into())
}

fn deref() -> Path {
    Path::parse(".deref").unwrap()
}

/// The call sites in `caller` that call `callee` directly.
fn calls(facts: &IndexFacts, caller: FunctionId, callee: FunctionId) -> Vec<InsnId> {
    let mut insns: Vec<_> = facts
        .call
        .iter()
        .filter(|(_, t)| *t == callee)
        .map(|(site, _)| unpack_site(site))
        .filter(|s| s.func_id == caller)
        .map(|s| s.insn_id)
        .collect();
    insns.sort();
    insns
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
#[ignore = "red: phase 16"]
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

/// `assign` is grouped by function, in ascending order, and the global frame's rows, which
/// `b = a` makes, come last.
#[test]
#[ignore = "red: phase 16"]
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
#[ignore = "red: phase 16"]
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
#[ignore = "red: phase 16"]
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
#[ignore = "red: phase 16"]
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
#[ignore = "red: phase 16"]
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
#[ignore = "red: phase 16"]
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
        facts.intent_frame.push((f,));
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
#[ignore = "red: phase 16"]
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
fn recorded_engine(project: &AnalysisProject) -> Option<String> {
    project
        .index_config()
        .and_then(|c| c.engine)
        .expect("an index record with an engine")
        .engine
}

/// The index record names the engine that ran: `legacy`, then `simple`.
#[test]
#[ignore = "red: phase 16"]
fn the_engine_choice_is_recorded_in_index_config() {
    let project = imported_xfer("engine_record_xfer");
    for engine in [Engine::Legacy, Engine::Simple] {
        cli::index(
            &project,
            &[],
            &[c_fixture("xfer.json")],
            false,
            cli::IndexOptions {
                engine,
                ..cli::IndexOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            recorded_engine(&project).as_deref(),
            Some(engine.as_str()),
            "{engine}"
        );
    }
}

/// `ctadl index` runs the legacy engine unless `CTADL_INDEX_ENGINE` or `--index-engine` names
/// another, and the flag wins over the variable. A variable that names no engine fails the run.
/// Run as child processes, so the variable is set on each child and never on this shared
/// process.
#[test]
fn the_default_engine_is_legacy_unless_overridden() {
    assert_eq!("legacy".parse::<Engine>(), Ok(Engine::Legacy));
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
        (Some("legacy"), None),
        (None, Some("legacy")),
        (Some("simple"), Some("legacy")),
    ] {
        let out = index(var, flag);
        assert!(
            out.status.success(),
            "variable {var:?}, flag {flag:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            recorded_engine(&project).as_deref(),
            Some("legacy"),
            "variable {var:?}, flag {flag:?}"
        );
    }
    let out = index(Some("fast"), None);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "an unknown engine ran: {stderr}");
    assert!(
        stderr.contains(Engine::ENV_VAR) && stderr.contains("\"fast\""),
        "{stderr}"
    );
    let out = index(None, Some("fast"));
    assert!(!out.status.success(), "an unknown engine flag was accepted");
}
