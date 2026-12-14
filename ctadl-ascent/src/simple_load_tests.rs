//! Tests of the simple engine's loader ([`ctadl_index_simple::load`]): how the index facts
//! become the analysis's program, relation by relation. Each test lowers a real program through
//! `codegen`, so the facts are what the engine receives, and asserts on the program's rows. They
//! live in this crate because `codegen` does.

use std::collections::{BTreeMap, BTreeSet};

use ctadl_index_simple::ir::{CALLEE_SLOT, INTENT_SLOT, Program, RECV_SLOT};
use ctadl_index_simple::load::{Rest, load};
use ctadl_ir::ProgramInfo;
use ctadl_ir::cir::builder::{BasicBlockBuilder, FunctionBuilder};
use ctadl_ir::cir::call::{
    CallEdges, CallObject, CallStyle, Dispatch, JavaClass, JavaDispatch, JavaMethod, JavaMethodRef,
    JavaSignature, JavaSimpleName, VirtualMethodTable,
};
use ctadl_ir::cir::{Exp, FunctionData, Functions, ParameterIdx, ParameterType, ReturnType};

use crate::codegen::{CallResolutionStrategy, codegen_program};
use crate::facts::{
    CallDispatchKey, CallDispatchKeyKind, CallTargetObject, CallTargetObjectKind, FlowVariable,
    FlowVertex, FunctionId, GlobalId, IdMap, InsnId, InsnSiteId, IntentKind, PackedInsnSiteId,
    Path, Str,
};
use crate::index_engine::source_info::IndexSourceInfo;
use crate::index_engine::{EngineInput, IndexConfig, IndexFacts, unpack_site};
use crate::index_engine_tests::{index_program, program_from_string};

/// What a test asserts on: the facts as the engine receives them, the program the loader makes
/// of them, what it keeps beside, and the names of the functions.
struct Loaded {
    facts: IndexFacts,
    call: Vec<(FunctionId, InsnId, FunctionId)>,
    program: Program,
    #[allow(dead_code)]
    rest: Rest,
    sites: IdMap,
}

impl Loaded {
    fn func(&self, name: &str) -> FunctionId {
        self.sites
            .get_function_id(crate::facts::Function(name.into()))
            .unwrap_or_else(|| panic!("no function named {name:?}"))
    }

    /// The instructions that have a `callee_info` row.
    fn callee_info_sites(&self) -> BTreeSet<InsnId> {
        self.facts
            .callee_info
            .iter()
            .map(|(s, ..)| site(s).insn_id)
            .collect()
    }
}

/// Unpacks `facts` as the engine does ([`EngineInput::new`]) and loads them.
fn load_facts(facts: IndexFacts, sites: IdMap) -> Loaded {
    let EngineInput { facts, call, .. } = EngineInput::new(facts, IndexConfig::default(), None);
    let (program, rest) = load(facts.clone(), call.clone());
    Loaded {
        facts,
        call,
        program,
        rest,
        sites,
    }
}

/// Lowers one C translation unit and loads its facts.
fn load_c(src: &str) -> Loaded {
    let (facts, si) = index_program(program_from_string(src).0);
    load_facts(facts, si.sites)
}

/// Lowers `program_info` (already in SSA form) under `strategy`.
fn lower(program_info: ProgramInfo, strategy: CallResolutionStrategy) -> (IndexFacts, IdMap) {
    let mut facts = IndexFacts::default();
    let mut si = IndexSourceInfo::default();
    codegen_program(
        program_info,
        &mut facts,
        &mut si,
        strategy,
        Default::default(),
        &Default::default(),
    );
    (facts, si.sites)
}

/// Verifies and lowers built functions, with `vmt`, under `strategy`, and loads their facts.
fn load_functions(
    functions: Vec<FunctionData>,
    vmt: VirtualMethodTable,
    strategy: CallResolutionStrategy,
) -> Loaded {
    let mut info = ProgramInfo {
        program: ctadl_ir::Program::new(Functions::new(functions)),
        vmt,
        ..Default::default()
    };
    info.program.verify().unwrap();
    ctadl_ir::ssa::transform_program(&mut info.program, true);
    let (facts, sites) = lower(info, strategy);
    load_facts(facts, sites)
}

/// Lowers a Lua module under `strategy` and loads its facts.
fn load_lua(src: &str, strategy: CallResolutionStrategy) -> Loaded {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.lua");
    std::fs::write(&path, src).unwrap();
    let mut info = ctadl_lua::import_lua(&path).unwrap();
    ctadl_ir::ssa::transform_program(&mut info.program, true);
    let (facts, sites) = lower(info, strategy);
    load_facts(facts, sites)
}

fn site(s: &PackedInsnSiteId) -> InsnSiteId {
    unpack_site(s)
}

fn sorted<T: Ord + Clone>(rows: &[T]) -> BTreeSet<T> {
    rows.iter().cloned().collect()
}

fn java_object(cls: &str) -> CallTargetObject {
    CallTargetObjectKind::Symbol(cls.into()).into()
}

fn java_key(name: &str, desc: &str) -> CallDispatchKey {
    CallDispatchKeyKind::Java(name.into(), desc.into()).into()
}

/// A function with `params` parameters of the types given, returning `arity` values, whose
/// body `body` builds.
fn function(
    name: &str,
    params: &[ParameterType],
    arity: u8,
    body: impl FnOnce(&mut BasicBlockBuilder<'_>, &[ParameterIdx]),
) -> FunctionData {
    let mut f = FunctionData {
        name: name.to_string(),
        return_type: ReturnType { arity },
        ..Default::default()
    };
    let mut fb = FunctionBuilder::new(&mut f);
    let ps: Vec<_> = params.iter().map(|t| fb.add_param(*t)).collect();
    let block = fb.add_block();
    let mut b = fb.at_block(block);
    body(&mut b, &ps);
    f
}

/// `LA;` declares an abstract `m()V`, which `LB;` and `LC;` implement. `Lmain;->run(LA;)V`
/// is `{ Lmain;->helper()V(); x = new LB; x.m(); s = "hello"; }`. Only `LB;->m()V`,
/// `LC;->m()V`, `run` and `helper` have bodies.
fn java_fixture(strategy: CallResolutionStrategy) -> Loaded {
    let m = |cls: &str| {
        (
            JavaClass(cls.into()),
            JavaSimpleName("m".into()),
            JavaSignature("()V".into()),
            JavaMethod(format!("{cls}->m()V").as_str().into()),
        )
    };
    let vmt = VirtualMethodTable::new(Dispatch::Java {
        methods: vec![m("LA;"), m("LB;"), m("LC;")],
        hierarchy: [("LB;", "LA;"), ("LC;", "LA;")]
            .into_iter()
            .map(|(sub, sup)| {
                (
                    JavaClass(sub.into()),
                    smallvec::smallvec![JavaClass(sup.into())],
                )
            })
            .collect(),
        interfaces: Vec::new(),
        abstract_methods: vec![(
            JavaClass("LA;".into()),
            JavaSimpleName("m".into()),
            JavaSignature("()V".into()),
        )],
        natives: Vec::new(),
    });
    let shared = [ParameterType::Shared];
    let leaf = |name: &str| {
        function(name, &shared, 0, |b, _| {
            b.create_ret(Vec::<Exp>::new());
        })
    };
    let run = function("Lmain;->run(LA;)V", &shared, 0, |b, ps| {
        let (x, y, s, r) = (
            b.new_param_var(ps[0]),
            b.new_local_var("y"),
            b.new_local_var("s"),
            b.new_local_var("r"),
        );
        b.create_call(
            CallStyle::DirectCall {
                call_edges: CallEdges::Explicit(ctadl_ir::thin_vec![
                    "Lmain;->helper(LA;)V".to_string()
                ]),
            },
            vec![r],
            vec![x.clone().into()],
        );
        b.create_assign(
            y.clone(),
            vec![Exp::ObjectRef(CallObject::JavaObject(JavaClass(
                "LB;".into(),
            )))],
        );
        b.create_call(
            CallStyle::JavaCall {
                receiver: x,
                method: JavaMethodRef {
                    cls: "LA;".into(),
                    simple_name: "m".into(),
                    descriptor: "()V".into(),
                    dispatch: JavaDispatch::Virtual,
                    super_start: None,
                }
                .into(),
            },
            Vec::new(),
            Vec::new(),
        );
        b.create_assign(s, vec![Exp::Str("hello".into())]);
        b.create_ret(Vec::<Exp>::new());
    });
    load_functions(
        vec![
            run,
            leaf("Lmain;->helper(LA;)V"),
            leaf("LB;->m()V"),
            leaf("LC;->m()V"),
        ],
        vmt,
        strategy,
    )
}

/// Function pointers stored in a local, in a struct field and passed as arguments, called
/// through a formal and through a field.
const SRC: &str = r"
    struct ops { int (*f)(int); int tag; };
    int id(int p) { return p; }
    int twice(int p) { return p + p; }
    int apply(int (*f)(int), int x) { return f(x); }
    int through(struct ops *o, int x) { return o->f(x); }
    int local(int x) { int (*fp)(int) = id; return fp(x); }
    int wrap(int a, int b) {
        struct ops o;
        o.f = id;
        o.tag = a;
        int r = apply(twice, b);
        int s = through(&o, r);
        return s + apply(id, a) + o.tag + local(a);
    }";

/// Only `Acct` defines `get`, so `o:get()` has one CHA target, and under the mixed strategy
/// its site has both that `call` row and a `callee_info` row.
const TWO_CLASSES_LUA: &str = r#"
local Acct = {}
Acct.__index = Acct
function Acct:get() return self end
local Plain = {}
Plain.__index = Plain
local function read(o) return o:get() end
read(setmetatable({}, Acct))
read(setmetatable({}, Plain))
"#;

/// Every `actual_param` row with a parameter's index is an `actual_arg` row, path and all, and
/// the parameter slots hold nothing else. Its wiring to the call's argument vertex, both ways,
/// is the analysis's rule: the loader adds no `assign` row for it, so `assign` is the facts'
/// own, apart from the stores of loader temporaries. The special slots (`CALLEE_SLOT`, `INTENT_SLOT`) come from other facts and have their
/// own tests.
#[test]
#[ignore = "red: phase 14"]
fn actual_param_wires_both_ways_onto_arg_vertices() {
    let l = load_c(SRC);
    let expected: BTreeSet<_> = l
        .facts
        .actual_param
        .iter()
        .filter(|(_, i, _)| **i >= 0)
        .map(|(s, i, FlowVertex(v, p))| (site(s).insn_id, **i, *v, *p))
        .collect();
    assert!(!expected.is_empty(), "the fixture passes no argument");
    let params: BTreeSet<_> = sorted(&l.program.actual_arg)
        .into_iter()
        .filter(|r| r.1 < INTENT_SLOT)
        .collect();
    assert_eq!(params, expected);
    // A tag or string stored at a path has no `alloc` or `const_assign` of its own: it goes
    // into a loader temporary, which this statement then stores. Those stores are the only
    // `assign` rows the loader adds.
    let from_temp = |v: &FlowVariable| {
        v.as_local()
            .is_some_and(|s| s.to_string().starts_with("<tmp:"))
    };
    let added = l.program.assign.iter().filter(|r| from_temp(&r.3)).count();
    assert_eq!(l.program.assign.len() - added, l.facts.assign.len());
}

/// An `actual_param` row with a negative index `-(i+1)` binds result slot `i`, and a
/// `formal_param` row with one is return slot `i`. Neither is an argument or a formal.
#[test]
#[ignore = "red: phase 14"]
fn negative_formals_are_return_slots() {
    let sf = [ParameterType::SharedFields];
    // `thrower(x) -> (normal, exception) { return ((), x); }`.
    let thrower = function("thrower", &sf, 2, |b, ps| {
        let x = b.new_param_var(ps[0]);
        b.create_ret(vec![Exp::new_bytes(Vec::new()), x.into()]);
    });
    // `catcher(a) { r, e = thrower(a); return (e, r); }`.
    let catcher = function("catcher", &sf, 2, |b, ps| {
        let (r, e, a) = (
            b.new_local_var("r"),
            b.new_local_var("e"),
            b.new_param_var(ps[0]),
        );
        b.create_call(
            CallStyle::DirectCall {
                call_edges: CallEdges::Explicit(ctadl_ir::thin_vec!["thrower".to_string()]),
            },
            vec![r.clone(), e.clone()],
            vec![a.into()],
        );
        b.create_ret(vec![e.into(), r.into()]);
    });
    let l = load_functions(
        vec![thrower, catcher],
        VirtualMethodTable::default(),
        CallResolutionStrategy::Mixed,
    );
    let results: Vec<_> = l
        .facts
        .actual_param
        .iter()
        .filter(|(_, i, _)| **i < 0)
        .collect();
    assert!(
        results.iter().all(|(_, _, FlowVertex(_, p))| p.is_empty()),
        "a result is bound to a path: {results:?}"
    );
    let bind_ret: BTreeSet<_> = results
        .iter()
        .map(|(s, i, FlowVertex(v, _))| (site(s).insn_id, -**i - 1, *v))
        .collect();
    assert_eq!(
        bind_ret.iter().map(|r| r.1).collect::<BTreeSet<_>>(),
        [0, 1].into(),
        "both results of `thrower` are bound"
    );
    assert_eq!(sorted(&l.program.bind_ret), bind_ret);
    let ret: BTreeSet<_> = l
        .facts
        .formal_param
        .iter()
        .filter_map(|(f, v, _)| {
            let i = *v.as_formal()?;
            (i < 0).then_some((*f, -i - 1, *v))
        })
        .collect();
    let thrower = l.func("thrower");
    assert!(ret.iter().any(|r| r.0 == thrower && r.1 == 1));
    assert_eq!(sorted(&l.program.ret), ret);
    assert!(l.program.actual_arg.iter().all(|r| r.1 >= 0));
    assert!(l.program.formal.iter().all(|r| r.1 >= 0));
}

/// A parameter's `formal_param` row is its `formal` row, the variable being the formal itself,
/// and its `FormalType` is its `formal_type` row.
#[test]
#[ignore = "red: phase 14"]
fn formal_types_carry_over() {
    use crate::facts::FormalType;
    let types = [
        ParameterType::Copied,
        ParameterType::SharedFields,
        ParameterType::Shared,
    ];
    let f = function("three", &types, 1, |b, ps| {
        let x = b.new_param_var(ps[2]);
        b.create_ret(vec![x.into()]);
    });
    let l = load_functions(
        vec![f],
        VirtualMethodTable::default(),
        CallResolutionStrategy::Mixed,
    );
    let params: Vec<_> = l
        .facts
        .formal_param
        .iter()
        .filter_map(|(f, v, t)| {
            let i = *v.as_formal()?;
            (i >= 0).then_some((*f, i, *v, *t))
        })
        .collect();
    let formal: BTreeSet<_> = params.iter().map(|(f, i, v, _)| (*f, *i, *v)).collect();
    let mut formal_type: Vec<_> = params.iter().map(|(f, i, _, t)| (*f, *i, *t)).collect();
    formal_type.sort_by_key(|r| (r.0, r.1));
    let three = l.func("three");
    assert_eq!(
        formal_type,
        [
            (three, 0, FormalType::Copied),
            (three, 1, FormalType::SharedFields),
            (three, 2, FormalType::Shared),
        ]
    );
    assert_eq!(sorted(&l.program.formal), formal);
    let mut loaded: Vec<_> = l
        .program
        .formal_type
        .iter()
        .filter(|r| r.1 >= 0)
        .cloned()
        .collect();
    loaded.sort_by_key(|r| (r.0, r.1));
    assert_eq!(loaded, formal_type);
}

/// `assign` is the facts' own, row for row, and a global is the global root `$g`, on either
/// side.
#[test]
#[ignore = "red: phase 14"]
fn globals_are_global_roots() {
    let l = load_c(
        r"
        int g;
        void put(int x) { g = x; }
        int get(void) { return g; }",
    );
    let expected: BTreeSet<_> = l
        .facts
        .assign
        .iter()
        .map(|(s, FlowVertex(y, d), FlowVertex(x, src))| (site(s).insn_id, *y, *d, *x, *src))
        .collect();
    assert_eq!(sorted(&l.program.assign), expected);
    assert_eq!(l.program.assign.len(), l.facts.assign.len());
    let g = FlowVariable::global(GlobalId::new("g"));
    let deref = Path::parse(".deref").unwrap();
    let (put, get) = (l.func("put"), l.func("get"));
    let in_proc: BTreeMap<_, _> = l.program.in_proc.iter().map(|r| (r.0, r.1)).collect();
    assert!(
        l.program
            .assign
            .iter()
            .any(|r| r.1 == g && r.2 == deref && in_proc.get(&r.0) == Some(&put)),
        "`put` stores into `$g.deref`: {:?}",
        l.program.assign
    );
    assert!(
        l.program
            .assign
            .iter()
            .any(|r| r.3 == g && r.4 == deref && in_proc.get(&r.0) == Some(&get)),
        "`get` reads `$g.deref`: {:?}",
        l.program.assign
    );
}

/// Every `call` row is a `direct_call`: codegen already resolved it. Every `callee_info` row
/// with a language's dispatch key is a `virtual_call`, which is critical, with its receiver,
/// path and all, on the receiver's slot.
#[test]
#[ignore = "red: phase 14"]
fn call_is_direct_and_callee_info_is_critical() {
    let l = java_fixture(CallResolutionStrategy::Hi);
    let deferred = l.callee_info_sites();
    let direct: BTreeSet<_> = l
        .call
        .iter()
        .filter(|(_, s, _)| !deferred.contains(s))
        .map(|(_, s, t)| (*s, *t))
        .collect();
    let helper = l.func("Lmain;->helper(LA;)V");
    assert!(direct.iter().any(|r| r.1 == helper), "{:?}", l.call);
    assert_eq!(sorted(&l.program.direct_call), direct);
    let virtual_call: BTreeSet<_> = l
        .facts
        .callee_info
        .iter()
        .filter(|(.., k)| *k != CallDispatchKey::c())
        .map(|(s, FlowVertex(v, _), k)| (site(s).insn_id, *v, *k))
        .collect();
    assert!(
        virtual_call.iter().any(|r| r.2 == java_key("m", "()V")),
        "{:?}",
        l.facts.callee_info
    );
    assert_eq!(sorted(&l.program.virtual_call), virtual_call);
    for (s, FlowVertex(v, p), _) in &l.facts.callee_info {
        let row = (site(s).insn_id, RECV_SLOT, *v, *p);
        assert!(l.program.actual_arg.contains(&row), "no receiver {row:?}");
    }
    assert!(l.program.indirect_call.is_empty());
}

/// A `callee_info` row with the function-pointer key `C` is an `indirect_call`, and its callee
/// operand, path and all, is the call's actual on the callee's slot.
#[test]
#[ignore = "red: phase 14"]
fn a_function_pointer_call_puts_its_callee_on_callee_slot() {
    let l = load_c(SRC);
    let fp: Vec<_> = l
        .facts
        .callee_info
        .iter()
        .filter(|(.., k)| *k == CallDispatchKey::c())
        .map(|(s, FlowVertex(v, p), _)| (site(s).insn_id, *v, *p))
        .collect();
    assert_eq!(fp.len(), 3, "{:?}", l.facts.callee_info);
    assert_eq!(
        sorted(&l.program.indirect_call),
        fp.iter().map(|(s, v, _)| (*s, *v)).collect()
    );
    for (s, v, p) in &fp {
        let row = (*s, CALLEE_SLOT, *v, *p);
        assert!(l.program.actual_arg.contains(&row), "no callee {row:?}");
    }
    assert!(l.program.virtual_call.is_empty());
}

/// A `call_target_assign` row is an `alloc` of its tag, which is also the type the tag
/// allocates: a Java class, and a C function's pointer.
#[test]
#[ignore = "red: phase 14"]
fn call_target_assign_is_an_alloc_of_its_tag() {
    for l in [java_fixture(CallResolutionStrategy::Hi), load_c(SRC)] {
        let rows: Vec<_> = l
            .facts
            .call_target_assign
            .iter()
            .filter(|(_, FlowVertex(_, p), _)| p.is_empty())
            .map(|(s, FlowVertex(v, _), t)| (site(s).insn_id, *v, *t))
            .collect();
        assert!(!rows.is_empty(), "{:?}", l.facts.call_target_assign);
        for row in &rows {
            assert!(l.program.alloc.contains(row), "no alloc {row:?}");
            assert!(
                l.program.alloc_type.contains(&(row.2, row.2)),
                "no alloc_type of {:?}",
                row.2
            );
        }
    }
    let java = java_fixture(CallResolutionStrategy::Hi);
    assert!(java.program.alloc.iter().any(|r| r.2 == java_object("LB;")));
    let c = load_c(SRC);
    let id: CallTargetObject = CallTargetObjectKind::FunctionId(c.func("id")).into();
    assert!(c.program.alloc.iter().any(|r| r.2 == id));
}

/// A `const_str_assign` row is a `const_assign` of its string.
#[test]
#[ignore = "red: phase 14"]
fn const_str_assign_is_a_constant() {
    let l = java_fixture(CallResolutionStrategy::Hi);
    let rows: BTreeSet<_> = l
        .facts
        .const_str_assign
        .iter()
        .map(|(s, FlowVertex(v, p), c)| {
            assert!(p.is_empty(), "a constant at a path: {p}");
            (site(s).insn_id, *v, *c)
        })
        .collect();
    assert!(rows.iter().any(|r| r.2 == Str::from("hello")), "{rows:?}");
    assert_eq!(sorted(&l.program.const_assign), rows);
}

/// Every `callee_resolvents` row whose target has a body is a `lookup` row: the identity rows of
/// C function pointers, and the Lua classes' methods.
#[test]
#[ignore = "red: phase 14"]
fn callee_resolvents_are_lookups() {
    for l in [
        load_c(SRC),
        load_lua(TWO_CLASSES_LUA, CallResolutionStrategy::Mixed),
    ] {
        assert!(!l.facts.callee_resolvents.is_empty());
        assert_eq!(
            sorted(&l.program.lookup),
            sorted(&l.facts.callee_resolvents)
        );
    }
}

/// `LA;->m()V` is abstract: codegen lists it as what an `LA;` runs, but it has no body, so it
/// is no `lookup` row. Its implementations are.
#[test]
#[ignore = "red: phase 14"]
fn a_bodiless_resolvent_is_dropped() {
    let l = java_fixture(CallResolutionStrategy::Hi);
    let key = java_key("m", "()V");
    let abstract_m = (java_object("LA;"), key, l.func("LA;->m()V"));
    assert!(
        l.facts.callee_resolvents.contains(&abstract_m),
        "{:?}",
        l.facts.callee_resolvents
    );
    assert!(
        !l.facts.formal_param.iter().any(|r| r.0 == abstract_m.2),
        "the abstract method has a body"
    );
    let expected: BTreeSet<_> = l
        .facts
        .callee_resolvents
        .iter()
        .filter(|r| **r != abstract_m)
        .cloned()
        .collect();
    for cls in ["LB;", "LC;"] {
        let row = (java_object(cls), key, l.func(&format!("{cls}->m()V")));
        assert!(expected.contains(&row), "{row:?}");
    }
    assert_eq!(sorted(&l.program.lookup), expected);
}

/// Under the mixed strategy a Lua method call has both CHA `call` rows and a `callee_info`
/// row. It keeps the second, as a critical `virtual_call`, and loses the first; every other
/// `call` row stays.
#[test]
#[ignore = "red: phase 14"]
fn a_lua_mixed_site_keeps_callee_info_and_loses_its_cha_calls() {
    let l = load_lua(TWO_CLASSES_LUA, CallResolutionStrategy::Mixed);
    let deferred = l.callee_info_sites();
    let get = l.func("m.Acct.get");
    let mixed: Vec<_> = l
        .call
        .iter()
        .filter(|(_, s, t)| deferred.contains(s) && *t == get)
        .collect();
    assert!(!mixed.is_empty(), "no site has both: {:?}", l.call);
    for (_, s, _) in &mixed {
        assert!(l.program.virtual_call.iter().any(|r| r.0 == *s));
        assert!(!l.program.direct_call.iter().any(|r| r.0 == *s));
    }
    let kept: BTreeSet<_> = l
        .call
        .iter()
        .filter(|(_, s, _)| !deferred.contains(s))
        .map(|(_, s, t)| (*s, *t))
        .collect();
    assert!(!kept.is_empty());
    assert_eq!(sorted(&l.program.direct_call), kept);
}

/// An intent send, `this.startActivity(intent)`, is an `intent_send` at the bridge statement
/// codegen adds beside the call, with the call's intent actual on the intent's slot. The
/// manifest's components and filters carry over as they are.
#[test]
#[ignore = "red: phase 14"]
fn intents_become_intent_send_component_and_filter() {
    let shared = [ParameterType::Shared, ParameterType::Shared];
    let send = function(
        "Lmain;->send(Landroid/content/Intent;)V",
        &shared,
        0,
        |b, ps| {
            let (this, intent) = (b.new_param_var(ps[0]), b.new_param_var(ps[1]));
            b.create_call(
                CallStyle::JavaCall {
                    receiver: this,
                    method: JavaMethodRef {
                        cls: "Landroid/app/Activity;".into(),
                        simple_name: "startActivity".into(),
                        descriptor: "(Landroid/content/Intent;)V".into(),
                        dispatch: JavaDispatch::Virtual,
                        super_start: None,
                    }
                    .into(),
                },
                Vec::new(),
                vec![intent.into()],
            );
            b.create_ret(Vec::<Exp>::new());
        },
    );
    let on_create = function(
        "Lrecv;->onCreate(Landroid/os/Bundle;)V",
        &shared,
        0,
        |b, _| {
            b.create_ret(Vec::<Exp>::new());
        },
    );
    let mut info = ProgramInfo {
        program: ctadl_ir::Program::new(Functions::new([send, on_create])),
        ..Default::default()
    };
    info.program.verify().unwrap();
    ctadl_ir::ssa::transform_program(&mut info.program, true);
    let mut facts = IndexFacts::default();
    let mut si = IndexSourceInfo::default();
    codegen_program(
        info,
        &mut facts,
        &mut si,
        CallResolutionStrategy::Mixed,
        Default::default(),
        &Default::default(),
    );
    let mut stats = Default::default();
    crate::languages::android_intent::emit_send_sites(&mut facts, &mut si, &mut stats);
    let recv = si
        .sites
        .get_function_id(crate::facts::Function(
            "Lrecv;->onCreate(Landroid/os/Bundle;)V".into(),
        ))
        .unwrap();
    facts
        .intent_component
        .push((Str::from("Lrecv;"), IntentKind::Activity, recv));
    facts
        .intent_filter
        .push((Str::from("act"), Str::from(""), IntentKind::Activity, recv));
    let l = load_facts(facts, si.sites);
    let send = l.func("Lmain;->send(Landroid/content/Intent;)V");

    assert_eq!(l.facts.intent_send.len(), 1, "{:?}", l.facts.intent_send);
    let (f, bridge, insn, arg, kind) = l.facts.intent_send[0];
    assert_eq!((f, kind), (send, IntentKind::Activity));
    assert_ne!(bridge, insn, "the bridge is a statement of its own");
    assert_eq!(sorted(&l.program.intent_send), [(bridge, kind)].into());
    let FlowVertex(v, p) = l
        .facts
        .actual_param
        .iter()
        .find(|(s, i, _)| {
            site(s)
                == InsnSiteId {
                    func_id: f,
                    insn_id: insn,
                }
                && *i == arg
        })
        .map(|r| r.2)
        .expect("the send's intent actual");
    let intent: Vec<_> = l
        .program
        .actual_arg
        .iter()
        .filter(|r| r.1 == INTENT_SLOT)
        .cloned()
        .collect();
    assert_eq!(intent, vec![(bridge, INTENT_SLOT, v, p)]);
    assert!(
        l.program
            .in_proc
            .iter()
            .any(|r| r.0 == bridge && r.1 == send)
    );
    assert_eq!(
        sorted(&l.program.intent_component),
        sorted(&l.facts.intent_component)
    );
    assert_eq!(
        sorted(&l.program.intent_filter),
        sorted(&l.facts.intent_filter)
    );
}

/// Every statement a relation names has exactly one `in_proc` row, naming the function whose
/// facts hold it.
#[test]
#[ignore = "red: phase 14"]
fn every_statement_has_one_in_proc_row() {
    for l in [
        load_c(SRC),
        java_fixture(CallResolutionStrategy::Hi),
        load_lua(TWO_CLASSES_LUA, CallResolutionStrategy::Mixed),
    ] {
        let mut holder: BTreeMap<InsnId, FunctionId> = BTreeMap::new();
        let f = &l.facts;
        for s in f
            .actual_param
            .iter()
            .map(|r| &r.0)
            .chain(f.call.iter().map(|r| &r.0))
            .chain(f.assign.iter().map(|r| &r.0))
            .chain(f.call_target_assign.iter().map(|r| &r.0))
            .chain(f.const_str_assign.iter().map(|r| &r.0))
            .chain(f.callee_info.iter().map(|r| &r.0))
        {
            let InsnSiteId { func_id, insn_id } = site(s);
            assert_eq!(*holder.entry(insn_id).or_insert(func_id), func_id);
        }
        let p = &l.program;
        let stmts: BTreeSet<InsnId> = p
            .assign
            .iter()
            .map(|r| r.0)
            .chain(p.alloc.iter().map(|r| r.0))
            .chain(p.const_assign.iter().map(|r| r.0))
            .chain(p.direct_call.iter().map(|r| r.0))
            .chain(p.virtual_call.iter().map(|r| r.0))
            .chain(p.indirect_call.iter().map(|r| r.0))
            .chain(p.actual_arg.iter().map(|r| r.0))
            .chain(p.bind_ret.iter().map(|r| r.0))
            .chain(p.intent_send.iter().map(|r| r.0))
            .chain(p.load_index_var.iter().map(|r| r.0))
            .chain(p.store_index_var.iter().map(|r| r.0))
            .collect();
        assert!(!stmts.is_empty());
        let mut in_proc: BTreeMap<InsnId, Vec<FunctionId>> = BTreeMap::new();
        for (s, f, _) in &p.in_proc {
            in_proc.entry(*s).or_default().push(*f);
        }
        for s in &stmts {
            assert_eq!(
                in_proc.get(s),
                Some(&vec![holder[s]]),
                "statement {s:?} has in_proc rows {:?}",
                in_proc.get(s)
            );
        }
    }
}

/// An `assign` destination is never an address, as ctadl's verifier asserts: the loader
/// panics on one, as [`Program::validate`] reports it.
#[test]
#[ignore = "red: phase 14"]
#[should_panic(expected = "is an address")]
fn an_address_assign_destination_is_rejected() {
    let (mut facts, si) = index_program(program_from_string(SRC).0);
    let (s, _, src) = facts.assign[0];
    let address = Path::parse(".deref.[8]").unwrap();
    facts.assign.push((
        s,
        FlowVertex::new(FlowVariable::local(Str::from("x")), address),
        src,
    ));
    let _ = load_facts(facts, si.sites);
}

/// The facts of a flowy file, as `flowy::check` lowers it: with its sibling models, if any.
fn tnt_facts(file: &std::path::Path) -> (IndexFacts, IdMap) {
    let program = ctadl_flowy::compile_program(file).unwrap();
    let match_index = crate::models::ProgramMatchIndex::new(
        &program.program_info,
        crate::models::ImportScope {
            language: Some(crate::project::ArtifactLanguage::Flowy),
            import: None,
        },
    );
    let mut model_matches = crate::models::ProgramModelMatches::default();
    for models in [
        file.with_extension("models.jsonl"),
        file.with_extension("models.ctadl"),
    ] {
        if models.exists() {
            crate::models::try_load_models(&match_index, &models, &mut model_matches).unwrap();
        }
    }
    drop(match_index);
    let mut facts = IndexFacts::default();
    let mut si = IndexSourceInfo::default();
    codegen_program(
        program.program_info,
        &mut facts,
        &mut si,
        CallResolutionStrategy::Mixed,
        Default::default(),
        &model_matches,
    );
    crate::codegen::model_matches::codegen_model_matches(&model_matches, &mut facts, &mut si);
    (facts, si.sites)
}

/// Every `tests/tnt` program, lowered by flowy's codegen and loaded, is a program the analysis
/// accepts.
#[test]
#[ignore = "red: phase 14"]
fn every_loaded_tnt_program_validates() {
    let dir: std::path::PathBuf = [env!("CARGO_MANIFEST_DIR"), "tests", "tnt"]
        .iter()
        .collect();
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("tnt"))
        .collect();
    files.sort();
    assert!(files.len() > 50, "{} tnt files", files.len());
    for file in files {
        let (facts, sites) = tnt_facts(&file);
        let l = load_facts(facts, sites);
        if let Err(e) = l.program.validate() {
            panic!("{}: {e}", file.display());
        }
    }
}
