//! Models, `--summary` imports and external functions under the `simple` engine.
//!
//! A model summary is a published flow of a function ctadl has no body for. It is seeded as
//! such, holding always, and the analysis instantiates it at each call as it does a body's
//! summary. A `--summary` import is models, plus the imported project's flows between globals,
//! which are edges of the global frame. An external function passes through to its table.
//!
//! The facts are lowered from real programs. The Intent API's models are written by the Android
//! front end from the callee's signature; the others are added as a model file's propagations
//! are, and an import's rows as `--summary` maps them.

use std::collections::BTreeSet;

use ctadl_ascent::codegen::{CallPolicy, CallResolutionStrategy, codegen_program};
use ctadl_ascent::facts::{
    FlowVariable, FormalIndex, FormalType, Function, FunctionId, GLOBAL_FRAME, GlobalId, IdMap,
    InsnId, InsnSiteId, IntentKind, Path, Root, Str,
};
use ctadl_ascent::index_engine::source_info::IndexSourceInfo;
use ctadl_ascent::index_engine::{
    Engine, FunctionSummary, IndexConfig, IndexFacts, IndexResult, taint_index_with_config,
    unpack_site,
};
use ctadl_ascent::languages::android_intent;
use ctadl_ir::ProgramInfo;
use ctadl_ir::Symbol;
use ctadl_ir::cir::builder::FunctionBuilder;
use ctadl_ir::cir::call::{
    CallEdges, CallObject, CallStyle, Dispatch, JavaClass, JavaDispatch, JavaMethod, JavaMethodRef,
    JavaSignature, JavaSimpleName, VirtualMethodTable,
};
use ctadl_ir::cir::{Exp, FunctionData, Functions, ParameterType};

/// Lowers one C translation unit through SSA and code generation: the facts the index runs
/// on, and the source info that names their functions.
fn lower_c(src: &str) -> (IndexFacts, IndexSourceInfo) {
    let (program, failed, dump) = ctadl_c::parse_c_program(src).expect("parse the C program");
    assert!(!failed, "the C program failed to parse:\n{dump}");
    lower(ProgramInfo {
        program,
        ..Default::default()
    })
}

/// Verifies `program_info`, puts it in SSA form and lowers it.
fn lower(mut program_info: ProgramInfo) -> (IndexFacts, IndexSourceInfo) {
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

/// Indexes `facts` with the `simple` engine, saves the tables into a temporary directory and
/// reads them back: what the query would read.
fn saved_tables(facts: IndexFacts, id_map: &IdMap) -> IndexResult {
    let config = IndexConfig {
        engine: Engine::Simple,
        ..IndexConfig::default()
    };
    let result = taint_index_with_config(facts, config, Some(id_map));
    let dir = tempfile::tempdir().unwrap();
    result.try_save(dir.path()).expect("save the tables");
    IndexResult::try_load(dir.path()).expect("load the saved tables")
}

fn func_id(id_map: &IdMap, name: &str) -> FunctionId {
    id_map
        .get_function_id(Function(name.into()))
        .unwrap_or_else(|| panic!("no function named {name:?}"))
}

fn arg(i: i16) -> Root {
    Root::formal(i.into())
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

/// The saved summary rows of `f`.
fn summary_of(result: &IndexResult, f: FunctionId) -> BTreeSet<FunctionSummary> {
    result
        .summary
        .iter()
        .filter(|r| r.0 == f)
        .copied()
        .collect()
}

fn deref() -> Path {
    Path::parse(".deref").unwrap()
}

/// What a model file's propagation becomes in the facts: a `formal_param` row for each formal
/// the row names, and the row itself.
fn add_model(facts: &mut IndexFacts, row: FunctionSummary) {
    let (f, dst, _, src, _) = row;
    for root in [dst, src] {
        if let Some(i) = root.as_formal() {
            facts
                .formal_param
                .push((f, FlowVariable::formal_index(i), FormalType::Shared));
        }
    }
    facts.summary.push(row);
}

/// `put` stores `v` at `*p`; `f` hands it its own parameters.
const PUT: &str = "void put(int **p, int *v) { *p = v; }";
const F: &str = "void f(int **o, int *x) { put(o, x); }";

/// A model summary is instantiated at the call as a body's summary is. With `put`'s body, `f`
/// publishes `*o ⊇ x`. With only `put`'s prototype and the model `*p ⊇ v`, which is the
/// summary the body publishes, `f` publishes the same rows, and the call's own vertices are
/// joined by the model's instance.
#[test]
#[ignore = "red: phase 20"]
fn a_model_summary_is_instantiated_like_a_body() {
    let (facts, si) = lower_c(&format!("{PUT}\n{F}"));
    let body = saved_tables(facts, &si.sites);
    let f = func_id(&si.sites, "f");
    let expected: BTreeSet<_> = [(f, arg(0), deref(), arg(1), Path::EMPTY)].into();
    assert_eq!(
        summary_of(&body, f),
        expected,
        "with put's body, f publishes *o ⊇ x"
    );

    let (mut facts, si) = lower_c(&format!("void put(int **p, int *v);\n{F}"));
    let (f, put) = (func_id(&si.sites, "f"), func_id(&si.sites, "put"));
    let insn = calls(&facts, f, put);
    assert_eq!(insn.len(), 1, "f calls put once");
    let insn = insn[0];
    add_model(&mut facts, (put, arg(0), deref(), arg(1), Path::EMPTY));
    let model = saved_tables(facts, &si.sites);
    let expected: BTreeSet<_> = [(f, arg(0), deref(), arg(1), Path::EMPTY)].into();
    assert_eq!(
        summary_of(&model, f),
        expected,
        "with put's model, f publishes what it does with put's body: {:#?}",
        model.summary
    );
    let instance = (
        f,
        FlowVariable::call_root(insn, arg(0)),
        deref(),
        FlowVariable::call_root(insn, arg(1)),
        Path::EMPTY,
    );
    assert!(
        model.assign_like.contains(&instance),
        "put's model is not instantiated between the call's vertices: {:#?}",
        model.assign_like
    );
}

const MAIN: &str = "Lcom/x/Main;";
const RECV: &str = "Lcom/x/Recv;";
const GO: &str = "Lcom/x/Main;->go()V";
const ON_CREATE: &str = "Lcom/x/Recv;->onCreate(Landroid/os/Bundle;)V";
const INTENT: &str = "Landroid/content/Intent;";
const SET_COMPONENT: &str = "(Landroid/content/ComponentName;)Landroid/content/Intent;";

fn func(name: &str, n: usize, body: impl FnOnce(&mut FunctionBuilder<'_>)) -> FunctionData {
    let mut f = FunctionData::default();
    let mut b = FunctionBuilder::new(&mut f);
    b.set_name(name);
    for _ in 0..n {
        b.add_param(ParameterType::Shared);
    }
    b.set_return_arity(0);
    b.add_block();
    body(&mut b);
    f
}

fn jcall(
    cls: &str,
    name: &str,
    desc: &str,
    dispatch: JavaDispatch,
    recv: ctadl_ir::VariableRef,
) -> CallStyle {
    CallStyle::JavaCall {
        receiver: recv,
        method: JavaMethodRef {
            cls: Symbol::from(cls),
            simple_name: Symbol::from(name),
            descriptor: Symbol::from(desc),
            dispatch,
            super_start: None,
        }
        .into(),
    }
}

/// A dex `invoke-direct`: a constructor, its receiver as argument 0.
fn direct(callee: &str) -> CallStyle {
    CallStyle::DirectCall {
        call_edges: CallEdges::Explicit(ctadl_ir::thin_vec![callee.to_string()]),
    }
}

fn java_vmt(rows: &[(&str, &str, &str, &str)]) -> VirtualMethodTable {
    let mut vmt = VirtualMethodTable::new_java();
    let Dispatch::Java { methods, .. } = &mut vmt.dispatch else {
        unreachable!()
    };
    for (cls, name, desc, imp) in rows {
        methods.push((
            JavaClass(Symbol::from(*cls)),
            JavaSimpleName(Symbol::from(*name)),
            JavaSignature(Symbol::from(*desc)),
            JavaMethod(Symbol::from(*imp)),
        ));
    }
    vmt
}

/// The intent sends among `facts`' Java calls, `startActivity(i)`, as the Android front end
/// writes them: a fresh bridge instruction after each, whose decision is the receiver, with
/// the call's argument 1 as the intent.
fn add_activity_sends(facts: &mut IndexFacts, si: &mut IndexSourceInfo) -> Vec<InsnSiteId> {
    let sends: Vec<InsnSiteId> = facts
        .android_call_site
        .iter()
        .filter(|(_, _, name, _)| name.as_ref() == "startActivity")
        .map(|(site, ..)| unpack_site(site))
        .collect();
    let mut bridges = Vec::new();
    for send in sends {
        let bridge = si.add_insn_site(send.func_id);
        facts.intent_frame.push((send.func_id,));
        facts.intent_send.push((
            send.func_id,
            bridge.insn_id,
            send.insn_id,
            FormalIndex::new(1),
            IntentKind::Activity,
        ));
        bridges.push(bridge);
    }
    bridges
}

/// ```text
/// class Main { void go() {
///     ComponentName cn = new ComponentName(this, "com.x.Recv");
///     Intent k = new Intent(); k.setComponent(cn); startActivity(k);
///     Intent k2 = new Intent(k); startActivity(k2);
/// } }
/// ```
/// The Intent API models write the name into the `ComponentName` (`par_0 ⊇ par_2`) and the
/// copy into the new intent (`par_0 ⊇ par_1`) as whole-parameter rows. Each lands on the
/// call's argument vertex and reaches the caller's actual through its back edge, so both sends
/// start `Recv`.
#[test]
#[ignore = "red: phase 20"]
fn a_model_summary_writing_a_whole_parameter_reaches_the_caller_actual() {
    const CN: &str = "Landroid/content/ComponentName;";
    let mut fns = Vec::new();
    fns.push(func(GO, 1, |f| {
        let mut bb = f.at_block(0u32.into());
        let this = bb.new_param_var(0u16.into());
        let obj = |c: &str| Exp::ObjectRef(CallObject::JavaObject(JavaClass(Symbol::from(c))));
        let cn = bb.new_local_var("cn");
        bb.create_assign(cn.clone(), [obj(CN)]);
        bb.create_call(
            direct(&format!(
                "{CN}-><init>(Landroid/content/Context;Ljava/lang/String;)V"
            )),
            [],
            [
                Exp::variable(cn.clone()),
                Exp::variable(this.clone()),
                Exp::new_str("com.x.Recv"),
            ],
        );
        let k = bb.new_local_var("k");
        bb.create_assign(k.clone(), [obj(INTENT)]);
        bb.create_call(
            direct(&format!("{INTENT}-><init>()V")),
            [],
            [Exp::variable(k.clone())],
        );
        bb.create_call(
            jcall(
                INTENT,
                "setComponent",
                SET_COMPONENT,
                JavaDispatch::Virtual,
                k.clone(),
            ),
            [],
            [Exp::variable(cn)],
        );
        let send = "(Landroid/content/Intent;)V";
        bb.create_call(
            jcall(
                MAIN,
                "startActivity",
                send,
                JavaDispatch::Virtual,
                this.clone(),
            ),
            [],
            [Exp::variable(k.clone())],
        );
        let k2 = bb.new_local_var("k2");
        bb.create_assign(k2.clone(), [obj(INTENT)]);
        bb.create_call(
            direct(&format!("{INTENT}-><init>(Landroid/content/Intent;)V")),
            [],
            [Exp::variable(k2.clone()), Exp::variable(k)],
        );
        bb.create_call(
            jcall(MAIN, "startActivity", send, JavaDispatch::Virtual, this),
            [],
            [Exp::variable(k2)],
        );
        bb.create_ret([]);
    }));
    fns.push(func(ON_CREATE, 2, |f| {
        let mut bb = f.at_block(0u32.into());
        bb.create_ret([]);
    }));
    // `setComponent` is the framework's, which the import names but has no body for.
    let vmt = java_vmt(&[
        (RECV, "onCreate", "(Landroid/os/Bundle;)V", ON_CREATE),
        (
            INTENT,
            "setComponent",
            SET_COMPONENT,
            &format!("{INTENT}->setComponent{SET_COMPONENT}"),
        ),
    ]);
    let (mut facts, mut si) = lower(ProgramInfo {
        program: ctadl_ir::Program::new(Functions::new(fns)),
        vmt,
        ..Default::default()
    });
    android_intent::emit_phase2_facts(&mut facts, &si.sites);
    let (go, on_create) = (func_id(&si.sites, GO), func_id(&si.sites, ON_CREATE));
    for model in [
        (
            "Landroid/content/ComponentName;-><init>(Landroid/content/Context;Ljava/lang/String;)V",
            (arg(0), Path::EMPTY, arg(2), Path::EMPTY),
        ),
        (
            "Landroid/content/Intent;-><init>(Landroid/content/Intent;)V",
            (arg(0), Path::EMPTY, arg(1), Path::EMPTY),
        ),
    ] {
        let (name, (dst, dp, src, sp)) = model;
        let row = (func_id(&si.sites, name), dst, dp, src, sp);
        assert!(facts.summary.contains(&row), "{name} has no model {row:?}");
    }
    // The manifest names `Recv` as an activity, by descriptor and by its dotted name.
    for name in [RECV, "com.x.Recv"] {
        facts
            .intent_component
            .push((Str::from(name), IntentKind::Activity, on_create));
    }
    let bridges = add_activity_sends(&mut facts, &mut si);
    assert_eq!(bridges.len(), 2, "go sends twice");
    let result = saved_tables(facts, &si.sites);
    for bridge in bridges {
        let callees: BTreeSet<FunctionId> = result
            .resolved_call
            .iter()
            .filter(|(f, s, _)| *f == go && *s == bridge.insn_id)
            .map(|(.., callee)| *callee)
            .collect();
        assert_eq!(
            callees,
            [on_create].into(),
            "the send at {bridge:?} does not start Recv: {:#?}",
            result.resolved_call
        );
    }
}

/// A `--summary` import of a project where `lib` stores `v` at `*p` and copies `g1` into
/// `g2`. In the importing project `lib` has no body: its summary is a model, instantiated at
/// `use`'s call, and the flow between the globals is an edge of the global frame, saved again
/// as `global_flow`.
#[test]
#[ignore = "red: phase 20"]
fn a_summary_import_seeds_frame_edges_and_pub_edge() {
    let (facts, lib_si) = lower_c(
        r"
        int g1; int g2;
        void lib(int **p, int *v) { *p = v; g2 = g1; }",
    );
    let imported = saved_tables(facts, &lib_si.sites);
    let copy = (GlobalId::new("g2"), deref(), GlobalId::new("g1"), deref());
    assert!(
        imported.global_flow.contains(&copy),
        "the imported project has no flow g2 ⊇ g1: {:#?}",
        imported.global_flow
    );

    let (mut facts, si) = lower_c(
        r"
        int g1; int g2;
        void lib(int **p, int *v);
        void use(int **q, int *w) { lib(q, w); }",
    );
    // As the import maps them: each summary row of a function this project has, by name, under
    // its id here, and the flows between globals as they are.
    for (f, dst, dp, src, sp) in &imported.summary {
        let name = lib_si.sites.get_function(*f).unwrap();
        if let Some(here) = si.sites.get_function_id(name.clone()) {
            facts.summary.push((here, *dst, *dp, *src, *sp));
        }
    }
    facts
        .global_flow
        .extend(imported.global_flow.iter().copied());
    let use_ = func_id(&si.sites, "use");
    let result = saved_tables(facts, &si.sites);
    let expected: BTreeSet<_> = [(use_, arg(0), deref(), arg(1), Path::EMPTY)].into();
    assert_eq!(
        summary_of(&result, use_),
        expected,
        "lib's imported summary is not instantiated at use's call: {:#?}",
        result.summary
    );
    let (dst, dp, src, sp) = copy;
    let frame = (
        GLOBAL_FRAME,
        FlowVariable::global(dst),
        dp,
        FlowVariable::global(src),
        sp,
    );
    assert!(
        result.assign_like.contains(&frame),
        "the imported g2 ⊇ g1 is not a frame edge: {:#?}",
        result.assign_like
    );
    assert!(
        result.global_flow.contains(&(dst, dp, src, sp)),
        "the imported g2 ⊇ g1 is not saved: {:#?}",
        result.global_flow
    );
}

/// `Lib.put` has no body, only a model: an external function. It is saved as one, and its
/// model is its summary, as a body's would be.
#[test]
#[ignore = "red: phase 20"]
fn an_external_function_passes_through() {
    const PUT_J: &str = "Lcom/x/Lib;->put(Ljava/lang/Object;Ljava/lang/Object;)V";
    const RUN: &str = "Lcom/x/Main;->run(Ljava/lang/Object;Ljava/lang/Object;)V";
    let mut put = FunctionData::default();
    let mut b = FunctionBuilder::new(&mut put);
    b.set_name(PUT_J);
    b.add_param(ParameterType::Shared);
    b.add_param(ParameterType::Shared);
    b.set_return_arity(0);
    let run = func(RUN, 2, |f| {
        let mut bb = f.at_block(0u32.into());
        let o = bb.new_param_var(0u16.into());
        let x = bb.new_param_var(1u16.into());
        bb.create_call(direct(PUT_J), [], [Exp::variable(o), Exp::variable(x)]);
        bb.create_ret([]);
    });
    let (mut facts, si) = lower(ProgramInfo {
        program: ctadl_ir::Program::new(Functions::new(vec![put, run])),
        vmt: java_vmt(&[]),
        ..Default::default()
    });
    let (put, run) = (func_id(&si.sites, PUT_J), func_id(&si.sites, RUN));
    assert_eq!(
        facts.external_function,
        vec![(put,)],
        "put is the one external function"
    );
    let f = Path::parse(".f").unwrap();
    add_model(&mut facts, (put, arg(0), f, arg(1), Path::EMPTY));
    let result = saved_tables(facts, &si.sites);
    assert_eq!(result.external_function, vec![(put,)]);
    assert_eq!(
        summary_of(&result, put),
        [(put, arg(0), f, arg(1), Path::EMPTY)].into(),
        "put's model is not its summary: {:#?}",
        result.summary
    );
    assert!(
        summary_of(&result, run).contains(&(run, arg(0), f, arg(1), Path::EMPTY)),
        "put's model is not instantiated in run: {:#?}",
        result.summary
    );
}
