//! The shipped Java defaults' deep reads, end to end: from `java-index.ctadl` through codegen
//! and the index to the summaries a caller gets.
//!
//! Each caller stores its parameter `x` in a field of an object and hands the object to a
//! digest. The caller reads `x` through the digest only if the default reads every path under
//! the object, which an ordinary copy does not: it moves the object's own labels, not its
//! fields'.

use ctadl_ascent::codegen::{CallPolicy, CallResolutionStrategy, codegen_program};
use ctadl_ascent::facts as fx;
use ctadl_ascent::index_engine::source_info::IndexSourceInfo;
use ctadl_ascent::index_engine::{IndexFacts, taint_index};
use ctadl_ascent::models::test_vmt;
use ctadl_ascent::models::{
    DispatchKeys, ImportScope, ProgramMatchIndex, ProgramModelMatches, try_load_default_models,
};
use ctadl_ir::Idx;
use ctadl_ir::cir::builder::FunctionBuilder;
use ctadl_ir::cir::call::{
    CallStyle, Dispatch, JavaClass, JavaDispatch, JavaMethod, JavaSignature, JavaSimpleName,
    VirtualMethodTable,
};
use ctadl_ir::cir::{
    Exp, FunctionData, ParameterIdx, ParameterType, PathSegment, Program, ProgramInfo,
};

const GSON: &str = "Lcom/google/gson/Gson;";
const TO_JSON: &str = "(Ljava/lang/Object;)Ljava/lang/String;";
const TO_STRING: &str = "()Ljava/lang/String;";

/// `run(a, x)`: stores `x` at `o.f` and returns `a.<method>(o)`, the call declared on `cls`.
/// Without an `operand`, it returns `o.<method>()`.
fn caller(name: &str, cls: &str, method: &str, desc: &str, operand: bool) -> FunctionData {
    let mut f = FunctionData {
        name: name.to_string(),
        ..Default::default()
    };
    for _ in 0..3 {
        f.params.parameters.push(ParameterType::Shared);
    }
    let mut fb = FunctionBuilder::new(&mut f);
    fb.set_return_arity(1);
    let body = fb.add_block();
    let mut b = fb.at_block(body);
    let x = b.new_param_var(ParameterIdx::new(2));
    let o = b.new_local_var("o");
    b.create_store(o.clone(), PathSegment::field("f"), Exp::variable(x));
    let (receiver, args) = if operand {
        (
            b.new_param_var(ParameterIdx::new(1)),
            vec![Exp::variable(o)],
        )
    } else {
        (o, Vec::new())
    };
    let result = b.new_local_var("result");
    b.create_call(
        CallStyle::JavaCall {
            receiver,
            method: ctadl_ir::cir::JavaMethodRef {
                cls: cls.into(),
                simple_name: method.into(),
                descriptor: desc.into(),
                dispatch: JavaDispatch::Virtual,
                super_start: None,
            }
            .into(),
        },
        vec![result.clone()],
        args,
    );
    b.create_ret(vec![Exp::variable(result)]);
    f
}

/// `run(this, sb)`: returns `sb.toString()`, the call declared on `cls`.
fn to_string_caller(name: &str, cls: &str) -> FunctionData {
    let mut f = FunctionData {
        name: name.to_string(),
        ..Default::default()
    };
    for _ in 0..2 {
        f.params.parameters.push(ParameterType::Shared);
    }
    let mut fb = FunctionBuilder::new(&mut f);
    fb.set_return_arity(1);
    let body = fb.add_block();
    let mut b = fb.at_block(body);
    let receiver = b.new_param_var(ParameterIdx::new(1));
    let result = b.new_local_var("result");
    b.create_call(
        CallStyle::JavaCall {
            receiver,
            method: ctadl_ir::cir::JavaMethodRef {
                cls: cls.into(),
                simple_name: "toString".into(),
                descriptor: TO_STRING.into(),
                dispatch: JavaDispatch::Virtual,
                super_start: None,
            }
            .into(),
        },
        vec![result.clone()],
        Vec::new(),
    );
    b.create_ret(vec![Exp::variable(result)]);
    f
}

/// A library method with no flow of its own: whatever reaches its caller came from a model.
fn library(name: &str, arity: usize) -> FunctionData {
    let mut f = FunctionData {
        name: name.to_string(),
        ..Default::default()
    };
    for _ in 0..arity {
        f.params.parameters.push(ParameterType::Shared);
    }
    let mut fb = FunctionBuilder::new(&mut f);
    fb.set_return_arity(1);
    let body = fb.add_block();
    let mut b = fb.at_block(body);
    let nothing = b.new_local_var("nothing");
    b.create_assign(nothing.clone(), Vec::<Exp>::new());
    b.create_ret(vec![Exp::variable(nothing)]);
    f
}

const EQUALS: &str = "Lcom/example/T;->equalsField(Ljava/lang/Object;Ljava/lang/Object;)Z";
const TO_JSON_FIELD: &str =
    "Lcom/example/T;->toJsonField(Lcom/google/gson/Gson;Ljava/lang/Object;)Ljava/lang/String;";
const DIGEST: &str = "Lcom/example/T;->digest(Ljava/lang/Object;)Ljava/lang/String;";
const COPY: &str = "Lcom/example/T;->copy(Ljava/lang/StringBuilder;)Ljava/lang/String;";

/// What the index derived for the fixture's callers.
struct Indexed {
    source_info: IndexSourceInfo,
    facts: IndexFacts,
    summary: Vec<(fx::FunctionId, fx::Root, fx::Path, fx::Root, fx::Path)>,
    deep_summary: Vec<(fx::FunctionId, fx::Root, fx::Path, fx::Root, fx::Path)>,
}

impl Indexed {
    fn id(&self, name: &str) -> fx::FunctionId {
        self.source_info
            .sites
            .get_function_id(fx::Function(name.into()))
            .unwrap_or_else(|| panic!("{name} is not interned"))
    }

    /// Whether `function`'s result value reads parameter `param` and everything under it.
    fn reads_deeply(&self, function: &str, param: i16) -> bool {
        let value = fx::Path::from_accesses([PathSegment::Value]);
        self.deep_summary.contains(&(
            self.id(function),
            (-1i16).into(),
            value,
            param.into(),
            fx::Path::empty(),
        ))
    }

    /// Whether `function`'s result is an ordinary copy of parameter `param`, at any path.
    fn copies(&self, function: &str, param: i16) -> bool {
        let f = self.id(function);
        self.summary
            .iter()
            .any(|(g, dst, _, src, _)| *g == f && *dst == (-1i16).into() && *src == param.into())
    }

    /// Whether some call site has a `call` row to `function`.
    fn called(&self, function: &str) -> bool {
        self.source_info
            .sites
            .get_function_id(fx::Function(function.into()))
            .is_some_and(|f| self.facts.call.iter().any(|(_, callee)| *callee == f))
    }
}

/// Indexes the fixture's callers with the shipped Java defaults and nothing else.
fn index() -> Indexed {
    let to_json = format!("{GSON}->toJson{TO_JSON}");
    let functions = vec![
        caller(
            EQUALS,
            "Ljava/lang/Object;",
            "equals",
            "(Ljava/lang/Object;)Z",
            true,
        ),
        caller(TO_JSON_FIELD, GSON, "toJson", TO_JSON, true),
        caller(DIGEST, "Ljava/lang/Object;", "toString", TO_STRING, false),
        to_string_caller(COPY, "Ljava/lang/StringBuilder;"),
        library(&to_json, 2),
    ];
    let mut program = Program::default();
    for f in functions {
        let idx = program.new_function();
        program[idx] = f;
    }
    let mut info = ProgramInfo {
        program,
        vmt: test_vmt::with_method_names(VirtualMethodTable::new(Dispatch::Java {
            methods: vec![(
                JavaClass(GSON.into()),
                JavaSimpleName("toJson".into()),
                JavaSignature(TO_JSON.into()),
                JavaMethod(to_json.as_str().into()),
            )],
            hierarchy: Default::default(),
            interfaces: Default::default(),
            abstract_methods: Default::default(),
            natives: Vec::new(),
        })),
        ..Default::default()
    };
    let mut matches = ProgramModelMatches::default();
    {
        let keys = DispatchKeys::from_program(&info.program);
        let match_index =
            ProgramMatchIndex::new_with_dispatch(&info, ImportScope::unknown(), Some(&keys));
        try_load_default_models(&match_index, &mut matches).expect("loading the defaults");
    }
    ctadl_ir::ssa::run_pipeline(&mut info.program, ctadl_ir::ssa::Pipeline::index_default());
    let mut facts = IndexFacts::default();
    let mut source_info = IndexSourceInfo::default();
    codegen_program(
        info,
        &mut facts,
        &mut source_info,
        CallResolutionStrategy::Mixed,
        CallPolicy::default(),
        &matches,
    );
    ctadl_ascent::codegen::model_matches::codegen_model_matches(
        &matches,
        &mut facts,
        &mut source_info,
    );
    let result = taint_index(facts.clone());
    Indexed {
        source_info,
        facts,
        summary: result.summary,
        deep_summary: result.deep_summary,
    }
}

/// `a.equals(o)` reads both operands deeply, so a field of the second one reaches the result.
#[test]
fn a_field_of_the_second_equality_operand_reaches_the_result() {
    let indexed = index();
    assert!(
        indexed.reads_deeply(EQUALS, 2),
        "the field of the operand: {:?}",
        indexed.deep_summary
    );
    assert!(indexed.reads_deeply(EQUALS, 1), "the receiver");
    assert!(!indexed.copies(EQUALS, 2), "a deep read is not a copy");
}

/// `gson.toJson(o)` reads the object it serializes deeply.
#[test]
fn a_field_of_the_gson_input_reaches_the_json() {
    let indexed = index();
    assert!(
        indexed.reads_deeply(TO_JSON_FIELD, 2),
        "the field of the input: {:?}",
        indexed.deep_summary
    );
    assert!(!indexed.copies(TO_JSON_FIELD, 2));
}

/// Under a modeled dispatch, a string-like class's `toString` is an exact copy and reads nothing
/// deeply, while `Object.toString` is a digest.
#[test]
fn a_string_like_to_string_is_an_exact_copy_under_modeled_dispatch() {
    let indexed = index();
    assert!(
        indexed.called("ctadl$dispatch$Ljava/lang/StringBuilder;->toString()Ljava/lang/String;"),
        "the dispatch model replaces the site's targets"
    );
    assert!(indexed.copies(COPY, 1), "{:?}", indexed.summary);
    let copy = indexed.id(COPY);
    assert!(
        !indexed.deep_summary.iter().any(|(f, ..)| *f == copy),
        "{:?}",
        indexed.deep_summary
    );

    assert!(
        indexed.reads_deeply(DIGEST, 2),
        "{:?}",
        indexed.deep_summary
    );
    assert!(!indexed.copies(DIGEST, 2));
}
