//! Deep reads on the `simple` engine: a callee's deep summary `n1.p1 <-* n2.p2` instantiated at
//! the calls of it whose condition holds always, read over `points`, and summarized into the
//! caller's own deep summaries. The site root a deep read makes flows like a formal inside its
//! function and is never published, so it never reaches a saved table.
//!
//! Each test lowers a small C program, adds deep summaries to its facts, and runs
//! [`ctadl_index_simple::engine::run`] on them. The tests about what the analysis derives
//! (its calls, `points`, `pub_edge`, `pub_points`) build the analysis the way the engine
//! does and read it after its run.

use ctadl_ascent::codegen::{CallPolicy, CallResolutionStrategy, codegen_program};
use ctadl_ascent::facts::{
    FlowVariable, Function, FunctionId, GlobalId, IdMap, InsnId, Path, Root,
};
use ctadl_ascent::index_engine::source_info::IndexSourceInfo;
use ctadl_ascent::index_engine::{
    AssignLikeRow, EngineInput, FunctionSummary, IndexConfig, IndexFacts, IndexResult, unpack_site,
};
use ctadl_index_simple::access_path::{AccessPath, PtVal};
use ctadl_index_simple::analysis::HybridAnalysis;
use ctadl_index_simple::engine;
use ctadl_ir::ProgramInfo;

fn ret() -> Root {
    Root::formal((-1i16).into())
}

fn arg(i: i16) -> Root {
    Root::formal(i.into())
}

fn path(s: &str) -> Path {
    if s.is_empty() {
        Path::EMPTY
    } else {
        Path::parse(s).unwrap()
    }
}

fn func_id(id_map: &IdMap, name: &str) -> FunctionId {
    id_map
        .get_function_id(Function(name.into()))
        .unwrap_or_else(|| panic!("no function named {name:?}"))
}

/// A deep summary of the function named first: `dst.p1 <-* src.p2`.
type Deep<'a> = (&'a str, Root, &'a str, Root, &'a str);

/// Lowers one C translation unit through SSA and code generation, and adds the deep summaries
/// `deep`.
fn lower(src: &str, deep: &[Deep<'_>]) -> (IndexFacts, IndexSourceInfo) {
    let (program, failed, dump) = ctadl_c::parse_c_program(src).expect("parse the C program");
    assert!(!failed, "the C program failed to parse:\n{dump}");
    let mut program_info = ProgramInfo {
        program,
        ..Default::default()
    };
    program_info.program.verify().unwrap();
    ctadl_ir::ssa::transform_program(&mut program_info.program, true);
    let mut facts = IndexFacts::default();
    let mut si = IndexSourceInfo::default();
    codegen_program(
        program_info,
        &mut facts,
        &mut si,
        CallResolutionStrategy::Mixed,
        CallPolicy::default(),
        &Default::default(),
    );
    for (f, dst, p1, s, p2) in deep {
        facts
            .deep_summary
            .push((func_id(&si.sites, f), *dst, path(p1), *s, path(p2)));
    }
    (facts, si)
}

/// Indexes `facts` with the simple engine, to its fixpoint.
fn index(facts: IndexFacts, id_map: &IdMap) -> IndexResult {
    let result = engine::run(EngineInput::new(
        facts,
        IndexConfig::default(),
        Some(id_map),
    ));
    assert!(result.stats.profile.reached_fixpoint);
    result
}

/// The analysis of `facts` after the engine's run, so a test can read the relations the engine
/// does not save.
fn analyze(facts: IndexFacts, id_map: &IdMap) -> HybridAnalysis {
    let (result, h) = engine::run_keeping_analysis(EngineInput::new(
        facts,
        IndexConfig::default(),
        Some(id_map),
    ));
    assert!(result.stats.profile.reached_fixpoint);
    h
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

/// The `deep_assign` row a deep summary `n1.p1 <-* n2.p2` makes at call `insn` of `f`.
fn deep_row(
    f: FunctionId,
    insn: InsnId,
    (n1, p1, n2, p2): (Root, &str, Root, &str),
) -> AssignLikeRow {
    (
        f,
        FlowVariable::call_root(insn, n1),
        path(p1),
        FlowVariable::call_root(insn, n2),
        path(p2),
    )
}

fn sorted<T: Ord>(mut v: Vec<T>) -> Vec<T> {
    v.sort();
    v
}

/// True for a deep-read site root: a root that is no local, formal, call vertex or global.
fn is_site(v: &FlowVariable) -> bool {
    !(v.is_local() || v.is_formal() || v.is_call_arg() || v.is_global())
}

fn is_site_path(w: &AccessPath) -> bool {
    is_site(&w.base)
}

fn is_site_value(v: &PtVal) -> bool {
    matches!(v, PtVal::Path(w) if is_site_path(w))
}

/// The rows of a saved table of summaries that carry a site root.
fn summaries_with_a_site(rows: &[FunctionSummary]) -> Vec<FunctionSummary> {
    rows.iter()
        .filter(|(_, n1, _, n2, _)| n1.is_site() || n2.is_site())
        .copied()
        .collect()
}

/// The rows of a saved table of edges that carry a site root.
fn edges_with_a_site(rows: &[AssignLikeRow]) -> Vec<AssignLikeRow> {
    rows.iter()
        .filter(|(_, v1, _, v2, _)| is_site(v1) || is_site(v2))
        .copied()
        .collect()
}

/// A deep read into the return composes up a chain of calls: `f(o) { r = g(o); return r; }`
/// with `g: ret <-* arg0` reads all of `o`, and so does `h(o) { return f(o); }`. Each call
/// gets a `deep_assign` between its own vertices, which is no `assign` edge, and a deep read
/// is no copy: neither `f` nor `h` has an ordinary summary.
#[test]
fn a_deep_read_into_the_return_is_summarized() {
    let src = r"
        int g(int a);
        int f(int o) { int r = g(o); return r; }
        int h(int o) { return f(o); }";
    let (plain, plain_si) = lower(src, &[]);
    let without = index(plain, &plain_si.sites);
    let (facts, si) = lower(src, &[("g", ret(), "", arg(0), "")]);
    let (g, f, h) = (
        func_id(&si.sites, "g"),
        func_id(&si.sites, "f"),
        func_id(&si.sites, "h"),
    );
    let (fg, hf) = (calls(&facts, f, g), calls(&facts, h, f));
    assert_eq!((fg.len(), hf.len()), (1, 1));
    let result = index(facts, &si.sites);

    let whole = (ret(), "", arg(0), "");
    let expected_assign = vec![deep_row(f, fg[0], whole), deep_row(h, hf[0], whole)];
    assert_eq!(
        sorted(result.deep_assign.clone()),
        sorted(expected_assign.clone())
    );
    let expected_summary: Vec<FunctionSummary> = [g, f, h]
        .into_iter()
        .map(|p| (p, ret(), Path::EMPTY, arg(0), Path::EMPTY))
        .collect();
    assert_eq!(
        sorted(result.deep_summary.clone()),
        sorted(expected_summary)
    );
    assert!(result.summary.is_empty(), "{:?}", result.summary);
    for (p, y, _, x, _) in &expected_assign {
        assert!(
            !result
                .assign_like
                .iter()
                .any(|(q, v1, _, v2, _)| q == p && ((v1, v2) == (y, x) || (v1, v2) == (x, y))),
            "an assign edge between {y} and {x}: {:#?}",
            result.assign_like
        );
    }
    assert_eq!(sorted(result.assign_like), sorted(without.assign_like));
}

/// A call resolved only through hybrid inlining holds under a decision, so a deep summary of
/// its target makes no `deep_assign` there, however the decision is taken. A direct call of
/// the same target does.
#[test]
fn a_conditional_call_makes_no_deep_assign() {
    let src = r"
        int twice(int p) { return p + p; }
        int apply(int (*f)(int), int x) { return f(x); }
        int wrap(int b) { return apply(twice, b); }
        int direct(int b) { return twice(b); }";
    let (facts, si) = lower(src, &[("twice", ret(), "", arg(0), "")]);
    let (twice, apply, direct) = (
        func_id(&si.sites, "twice"),
        func_id(&si.sites, "apply"),
        func_id(&si.sites, "direct"),
    );
    let a = analyze(facts.clone(), &si.sites);
    let conds: Vec<_> = a
        .call_site()
        .iter()
        .filter(|(q, _, callee, _)| (*q, *callee) == (apply, twice))
        .map(|(_, _, _, cs)| cs.holds_always())
        .collect();
    assert!(
        !conds.is_empty() && conds.iter().all(|always| !always),
        "the indirect call is not resolved only under a condition: {conds:?}"
    );

    let result = index(facts.clone(), &si.sites);
    assert!(
        result
            .resolved_call
            .iter()
            .any(|r| (r.0, r.2) == (apply, twice)),
        "the indirect call did not resolve: {:#?}",
        result.resolved_call
    );
    let expected: Vec<_> = calls(&facts, direct, twice)
        .iter()
        .map(|i| deep_row(direct, *i, (ret(), "", arg(0), "")))
        .collect();
    assert_eq!(expected.len(), 1);
    assert_eq!(result.deep_assign, expected);
}

/// The program of the two site-root tests: the site of `g`'s deep read in `f` flows to `r`,
/// to the global `k` and to the return.
const SITE_SRC: &str = r"
    int k;
    int g(int a);
    int f(int o) { int r = g(o); k = r; return r; }";

/// A site root flows like a formal inside its function, but it is no published root: neither
/// `pub_edge` nor `pub_points` holds a row that carries one.
#[test]
fn a_site_root_is_never_published() {
    let (facts, si) = lower(SITE_SRC, &[("g", ret(), "", arg(0), "")]);
    let h = analyze(facts, &si.sites);
    let flowed = h
        .points()
        .iter()
        .filter(|(_, _, v, cs)| is_site_value(v) && cs.holds_always())
        .count();
    assert!(
        flowed > 1,
        "the site root did not flow: {flowed} points rows"
    );

    let edges: Vec<_> = h
        .pub_edge()
        .iter()
        .filter(|(_, sup, sub, _)| is_site_path(sup) || is_site_path(sub))
        .collect();
    assert!(edges.is_empty(), "published edges with a site: {edges:?}");
    let points: Vec<_> = h
        .pub_points()
        .iter()
        .filter(|(_, a, v, _)| is_site_path(a) || is_site_value(v))
        .collect();
    assert!(
        points.is_empty(),
        "published points with a site: {points:?}"
    );
    let roots: Vec<_> = h.pub_root().iter().filter(|(_, b)| is_site(b)).collect();
    assert!(roots.is_empty(), "site roots published: {roots:?}");
}

/// A site root never reaches a saved table: no summary, edge or deep row carries one, and
/// the summaries, edges, global flows and paths are the run's without the deep summary.
#[test]
fn a_site_root_never_reaches_the_output() {
    let (plain, plain_si) = lower(SITE_SRC, &[]);
    let without = index(plain, &plain_si.sites);
    let (facts, si) = lower(SITE_SRC, &[("g", ret(), "", arg(0), "")]);
    let result = index(facts, &si.sites);
    assert_eq!(result.deep_assign.len(), 1, "{:?}", result.deep_assign);

    assert_eq!(summaries_with_a_site(&result.summary), vec![]);
    assert_eq!(summaries_with_a_site(&result.deep_summary), vec![]);
    assert_eq!(edges_with_a_site(&result.assign_like), vec![]);
    assert_eq!(edges_with_a_site(&result.deep_assign), vec![]);
    let IndexResult {
        summary,
        assign_like,
        global_flow,
        paths,
        ..
    } = result;
    assert_eq!(sorted(summary), sorted(without.summary));
    assert_eq!(sorted(assign_like), sorted(without.assign_like));
    assert_eq!(sorted(global_flow), sorted(without.global_flow));
    assert_eq!(sorted(paths), sorted(without.paths));
}

/// A store through a deep read's result, `*r = v` with `r = g(o)`, lands on the site as the
/// store rule lands any store on the symbolic paths its base holds. That edge stays inside the
/// run: no saved table carries it, and the deep summary is still derived.
#[test]
fn a_store_through_a_site_stays_in_the_run() {
    let src = r"
        int *g(int *a);
        void f(int *o, int v) { int *r = g(o); *r = v; }";
    let (facts, si) = lower(src, &[("g", ret(), "", arg(0), "")]);
    let f = func_id(&si.sites, "f");
    let h = analyze(facts.clone(), &si.sites);
    assert!(
        h.edge()
            .iter()
            .any(|(p, sup, ..)| *p == f && is_site_path(sup)),
        "no store landed on the site"
    );
    let result = index(facts, &si.sites);
    assert_eq!(edges_with_a_site(&result.assign_like), vec![]);
    assert_eq!(summaries_with_a_site(&result.summary), vec![]);
    assert_eq!(result.deep_assign.len(), 1, "{:?}", result.deep_assign);
}

/// A deep read keyed at a global composes up a chain of calls even where the caller never
/// names the global: `g: ret <-* k` makes `f(){ return g(); }` and `h(){ return f(); }` read
/// all of `k` too.
#[test]
fn a_deep_read_of_a_global_composes_up_the_calls() {
    let src = r"
        int k;
        int g(void);
        int f(void) { int r = g(); return r; }
        int h(void) { return f(); }";
    let k = Root::global(GlobalId::new("k"));
    let (facts, si) = lower(src, &[("g", ret(), "", k, "")]);
    let (g, f, h) = (
        func_id(&si.sites, "g"),
        func_id(&si.sites, "f"),
        func_id(&si.sites, "h"),
    );
    let result = index(facts, &si.sites);
    let expected: Vec<FunctionSummary> = [g, f, h]
        .into_iter()
        .map(|p| (p, ret(), Path::EMPTY, k, Path::EMPTY))
        .collect();
    assert_eq!(sorted(result.deep_summary), sorted(expected));
}
