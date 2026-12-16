use super::*;

use ctadl_ir::cir::call::{FunctionNames, JavaClass, JavaMethod, JavaSignature, JavaSimpleName};

use crate::facts::{Function, InsnSiteId};

// ---------------------------------------------------------------------------
// Mangling
// ---------------------------------------------------------------------------

#[test]
fn mangles_the_four_escapes() {
    assert_eq!(mangle_component("com/example/Crypto"), "com_example_Crypto");
    assert_eq!(mangle_component("my_method"), "my_1method");
    assert_eq!(
        mangle_component("Ljava/lang/String;"),
        "Ljava_lang_String_2"
    );
    assert_eq!(mangle_component("[I"), "_3I");
    assert_eq!(
        mangle_component("[[Ljava/lang/String;"),
        "_3_3Ljava_lang_String_2"
    );
}

#[test]
fn mangles_non_ascii_as_utf16_units() {
    // BMP: one `_0XXXX` escape, lowercase hex.
    assert_eq!(mangle_component("caf\u{e9}"), "caf_000e9");
    // Outside the BMP: one escape per surrogate.
    assert_eq!(mangle_component("\u{1f600}"), "_0d83d_0de00");
    // The dollar sign an inner class name carries is not alphanumeric.
    assert_eq!(mangle_component("Outer$Inner"), "Outer_00024Inner");
}

#[test]
fn builds_the_spec_example_names() {
    let cls = internal_class_name("Lcom/example/Crypto;");
    assert_eq!(cls, "com/example/Crypto");
    let descriptor = "(Ljava/lang/String;)Ljava/lang/String;";
    assert_eq!(
        short_name(cls, "encrypt"),
        "Java_com_example_Crypto_encrypt"
    );
    assert_eq!(
        long_name(cls, "encrypt", &param_descriptor(descriptor).unwrap()),
        "Java_com_example_Crypto_encrypt__Ljava_lang_String_2"
    );
}

#[test]
fn long_name_distinguishes_an_overload() {
    let cls = "Foo";
    let a = param_descriptor("(Ljava/lang/String;)V").unwrap();
    let b = param_descriptor("(I)V").unwrap();
    assert_eq!(short_name(cls, "f"), "Java_Foo_f");
    assert_ne!(long_name(cls, "f", &a), long_name(cls, "f", &b));
    assert_eq!(long_name(cls, "f", &b), "Java_Foo_f__I");
}

#[test]
fn internal_class_name_passes_through_a_bare_name() {
    assert_eq!(internal_class_name("JniFlow"), "JniFlow");
    assert_eq!(internal_class_name("LJniFlow;"), "JniFlow");
}

// ---------------------------------------------------------------------------
// Descriptor parsing
// ---------------------------------------------------------------------------

#[test]
fn splits_descriptor_parameters() {
    assert_eq!(descriptor_params("()V").unwrap(), Vec::<&str>::new());
    assert_eq!(
        descriptor_params("(Ljava/lang/String;[IJ)Ljava/lang/Object;").unwrap(),
        vec!["Ljava/lang/String;", "[I", "J"]
    );
    assert_eq!(
        descriptor_params("([[Ljava/lang/String;ZD)V").unwrap(),
        vec!["[[Ljava/lang/String;", "Z", "D"]
    );
    assert_eq!(
        param_descriptor("(Ljava/lang/String;[IJ)V").unwrap(),
        "Ljava/lang/String;[IJ"
    );
}

#[test]
fn rejects_a_malformed_descriptor() {
    assert!(descriptor_params("Ljava/lang/String;").is_none()); // no leading paren
    assert!(descriptor_params("(Ljava/lang/String").is_none()); // unterminated class name
    assert!(descriptor_params("(Q)V").is_none()); // not a type code
    assert!(descriptor_params("(I").is_none()); // unterminated parameter list
}

// ---------------------------------------------------------------------------
// Port map
// ---------------------------------------------------------------------------

/// `(java, native)` pairs as plain `i16`s, for readable assertions.
fn ports(descriptor: &str, is_static: bool, slots: SlotModel) -> Vec<(i16, i16)> {
    split_ports(descriptor, is_static, slots, NativeSlotModel::Typed)
}

fn split_ports(
    descriptor: &str,
    is_static: bool,
    slots: SlotModel,
    native: NativeSlotModel,
) -> Vec<(i16, i16)> {
    port_map(descriptor, is_static, slots, native)
        .unwrap()
        .into_iter()
        .map(|(j, n)| (*j, *n))
        .collect()
}

#[test]
fn static_method_shifts_arguments_by_two() {
    assert_eq!(
        ports("(Ljava/lang/String;)V", true, SlotModel::Argument),
        vec![(0, 2), (RETURN_INDEX, RETURN_INDEX),]
    );
}

#[test]
fn instance_method_maps_this_onto_the_jobject() {
    assert_eq!(
        ports(
            "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            false,
            SlotModel::Argument
        ),
        vec![(0, 1), (1, 2), (2, 3), (RETURN_INDEX, RETURN_INDEX),]
    );
}

#[test]
fn register_slots_widen_for_long_and_double() {
    // Dex numbers by register, so `J` at slot 0 pushes the next parameter to slot 2 -- while the
    // native side still advances by exactly one.
    assert_eq!(
        ports("(JLjava/lang/String;D)V", true, SlotModel::Register),
        vec![(0, 2), (2, 3), (3, 4), (RETURN_INDEX, RETURN_INDEX),]
    );
    // JVM numbers by argument, so the same descriptor is dense.
    assert_eq!(
        ports("(JLjava/lang/String;D)V", true, SlotModel::Argument),
        vec![(0, 2), (1, 3), (2, 4), (RETURN_INDEX, RETURN_INDEX),]
    );
}

#[test]
fn an_array_of_wides_is_a_reference_and_takes_one_register() {
    assert_eq!(
        ports("([JI)V", true, SlotModel::Register),
        vec![(0, 2), (1, 3), (RETURN_INDEX, RETURN_INDEX),]
    );
}

#[test]
fn return_appears_exactly_once_and_globals_never() {
    for is_static in [true, false] {
        for slots in [SlotModel::Register, SlotModel::Argument] {
            let p = ports("(JJ)J", is_static, slots);
            assert_eq!(
                p.iter()
                    .filter(|(j, n)| *j == RETURN_INDEX && *n == RETURN_INDEX)
                    .count(),
                1
            );
            // Only `-1` is mapped: a Java function's `-2` (exception return) has no native
            // counterpart, and nothing is mapped for globals, which both sides share (G7).
            assert!(
                !p.iter()
                    .any(|(j, n)| *j < RETURN_INDEX || *n < RETURN_INDEX)
            );
        }
    }
}

#[test]
fn port_map_rejects_a_malformed_descriptor() {
    assert!(
        port_map(
            "not-a-descriptor",
            true,
            SlotModel::Argument,
            NativeSlotModel::Typed
        )
        .is_none()
    );
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// `(class descriptor, simple name, method descriptor, is_static)` -> a Java program whose VMT
/// declares exactly those `native` methods. The IR function name is spelled the way both Java
/// frontends spell it, `<class>-><name><descriptor>`.
fn java_program(natives: &[(&str, &str, &str, bool)]) -> ProgramInfo {
    ProgramInfo {
        vmt: VirtualMethodTable::new(Dispatch::Java {
            methods: Vec::new(),
            hierarchy: Default::default(),
            interfaces: Default::default(),
            abstract_methods: Default::default(),
            natives: natives
                .iter()
                .map(|(cls, name, descriptor, is_static)| {
                    (
                        JavaClass((*cls).into()),
                        JavaSimpleName((*name).into()),
                        JavaSignature((*descriptor).into()),
                        JavaMethod(java_method_name(cls, name, descriptor).as_str().into()),
                        *is_static,
                    )
                })
                .collect(),
            instance_fields: Vec::new(),
        }),
        ..Default::default()
    }
}

fn java_method_name(cls: &str, name: &str, descriptor: &str) -> String {
    format!("{cls}->{name}{descriptor}")
}

/// A recovered prototype no port map in these tests outgrows, and varargs, so the prototype
/// check stays quiet. The tests of that check build their own signatures with
/// [`native_program_with`].
const ROOMY: &str = "undefined(_, _, _, _, _, _, _, _, ...)";

/// `(simple name, fully-qualified IR name)` -> a native program whose VMT carries those symbols,
/// each with the [`ROOMY`] prototype.
fn native_program(symbols: &[(&str, &str)]) -> ProgramInfo {
    let with: Vec<(&str, &str, &str)> = symbols
        .iter()
        .map(|(simple, func)| (*simple, *func, ROOMY))
        .collect();
    native_program_with(&with)
}

/// `(simple name, fully-qualified IR name, signature)` -> a native program whose VMT carries
/// those symbols. The signature is spelled as the pcode frontend spells it: `ret(_, _)`, or
/// `()` for no recovered prototype.
fn native_program_with(symbols: &[(&str, &str, &str)]) -> ProgramInfo {
    ProgramInfo {
        vmt: VirtualMethodTable {
            names: symbols
                .iter()
                .map(|(simple, func, sig)| FunctionNames::new(*func, *simple).with_signature(*sig))
                .collect(),
            dispatch: Dispatch::Native,
        },
        ..Default::default()
    }
}

/// Interns `functions` in the order given and returns a fact base in which each has `arity`
/// declared formals, mimicking what codegen leaves behind.
fn fact_base(functions: &[(&str, i16)]) -> (IndexFacts, IndexSourceInfo) {
    let mut facts = IndexFacts::default();
    let mut source_info = IndexSourceInfo::default();
    for (name, arity) in functions {
        let id = source_info
            .sites
            .get_or_add_function(Function((*name).into()));
        for i in 0..*arity {
            facts.formal_param.push((
                id,
                FlowVariable::formal_index(FormalIndex::new(i)),
                FormalType::Shared,
            ));
        }
    }
    (facts, source_info)
}

fn function_id(source_info: &IndexSourceInfo, name: &str) -> FunctionId {
    source_info
        .sites
        .get_function_id(Function(name.into()))
        .unwrap_or_else(|| panic!("{name} was not interned"))
}

/// The `(formal index, java-side variable)` pairs the bridge emitted at `site`.
fn actuals(facts: &IndexFacts, site: PackedInsnSiteId) -> Vec<(i16, i16)> {
    let mut rows: Vec<(i16, i16)> = facts
        .actual_param
        .iter()
        .filter(|(s, _, _)| *s == site)
        .map(|(_, index, FlowVertex(var, path, ..))| {
            assert!(path.is_empty(), "bridge vertices carry no path");
            (**index, *var.as_formal().expect("a formal-index vertex"))
        })
        .collect();
    rows.sort();
    rows
}

// ---------------------------------------------------------------------------
// Emission
// ---------------------------------------------------------------------------

#[test]
fn links_an_instance_native_to_its_implementation() {
    let java = "Lcom/example/Crypto;";
    let descriptor = "(Ljava/lang/String;)Ljava/lang/String;";
    let stub = java_method_name(java, "encrypt", descriptor);

    let mut obs = JniObserver::new();
    obs.observe(
        &java_program(&[(java, "encrypt", descriptor, false)]),
        SlotModel::Register,
        NativeAbi::Unknown,
    );
    obs.observe(
        &native_program(&[(
            "Java_com_example_Crypto_encrypt",
            "Java_com_example_Crypto_encrypt",
        )]),
        SlotModel::Argument,
        NativeAbi::Unknown,
    );

    let (mut facts, mut source_info) =
        fact_base(&[(&stub, 0), ("Java_com_example_Crypto_encrypt", 3)]);
    // A site that already exists in the stub, so "the bridge mints a fresh one" is testable.
    let existing = source_info.add_insn_site(function_id(&source_info, &stub));

    let stats = link(&obs, &mut facts, &mut source_info).stats;
    assert_eq!(
        stats,
        LinkStats {
            natives: 1,
            linked: 1,
            registered: 0,
            unresolved: 0,
            ambiguous: 0,
            unattributed: 0,
            from_summary: 0,
            prototype_mismatch: 0,
            env_labelled: 1
        }
    );

    let java_id = function_id(&source_info, &stub);
    let native_id = function_id(&source_info, "Java_com_example_Crypto_encrypt");
    assert_eq!(facts.call.len(), 1);
    let (site, target) = facts.call[0];
    assert_eq!(target, native_id);

    let unpacked = InsnSiteId::try_from(site).unwrap();
    assert_eq!(unpacked.func_id, java_id, "the site lives in the Java stub");
    assert_ne!(unpacked.insn_id, existing.insn_id, "the site is fresh");

    // `this` -> jobject, argument 0 -> native 2, return -> return.
    assert_eq!(
        actuals(&facts, site),
        vec![(RETURN_INDEX, RETURN_INDEX), (1, 0), (2, 1),]
    );

    // The bodyless stub gets the formals the summary rule joins on.
    let mut declared: Vec<i16> = facts
        .formal_param
        .iter()
        .filter(|(f, _, _)| *f == java_id)
        .map(|(_, var, _)| *var.as_formal().unwrap())
        .collect();
    declared.sort();
    declared.dedup();
    assert_eq!(declared, vec![RETURN_INDEX, 0, 1]);
}

/// The native implementation's `JNIEnv *` formal holds the accessor models, at the slot offsets
/// of its library's ABI, and each model resolves to itself.
#[test]
fn the_native_env_holds_the_function_table() {
    let java = "LJniFlow;";
    let descriptor = "(Ljava/lang/String;)V";
    let stub = java_method_name(java, "nativeStash", descriptor);
    let env_paths = |abi| {
        let mut obs = JniObserver::new();
        obs.observe(
            &java_program(&[(java, "nativeStash", descriptor, true)]),
            SlotModel::Register,
            NativeAbi::Unknown,
        );
        obs.observe(
            &native_program(&[("Java_JniFlow_nativeStash", "Java_JniFlow_nativeStash")]),
            SlotModel::Argument,
            abi,
        );
        let (mut facts, mut source_info) =
            fact_base(&[(&stub, 0), ("Java_JniFlow_nativeStash", 3)]);
        link(&obs, &mut facts, &mut source_info);
        let native = function_id(&source_info, "Java_JniFlow_nativeStash");
        let model = function_id(&source_info, "JNIEnv::GetStringUTFChars");
        let object = crate::facts::CallTargetObjectKind::FunctionId(model).into();
        assert!(facts.callee_resolvents.contains(&(
            object,
            crate::facts::CallDispatchKey::c(),
            model
        )));
        assert!(facts.summary.iter().any(|(f, ..)| *f == model));
        let env = FlowVariable::formal_index(FormalIndex::new(0));
        facts
            .call_target_assign
            .iter()
            .filter(|(s, FlowVertex(v, ..), o)| {
                InsnSiteId::try_from(*s).unwrap().func_id == native && *v == env && *o == object
            })
            .map(|(_, FlowVertex(_, p, ..), _)| p.to_dot_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(env_paths(NativeAbi::Arm64), vec![".deref.[1352].deref"]);
    assert_eq!(env_paths(NativeAbi::X86), vec![".deref.[676].deref"]);
}

#[test]
fn links_a_static_native_without_a_this_port() {
    let java = "LJniFlow;";
    let descriptor = "(Ljava/lang/String;)V";
    let stub = java_method_name(java, "nativeStash", descriptor);

    let mut obs = JniObserver::new();
    obs.observe(
        &java_program(&[(java, "nativeStash", descriptor, true)]),
        SlotModel::Register,
        NativeAbi::Unknown,
    );
    obs.observe(
        &native_program(&[("Java_JniFlow_nativeStash", "Java_JniFlow_nativeStash")]),
        SlotModel::Argument,
        NativeAbi::Unknown,
    );

    let (mut facts, mut source_info) = fact_base(&[(&stub, 0), ("Java_JniFlow_nativeStash", 3)]);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    assert_eq!(stats.linked, 1);

    let site = facts.call[0].0;
    assert_eq!(
        actuals(&facts, site),
        vec![
            (RETURN_INDEX, RETURN_INDEX),
            // Java argument 0 lands on native index 2: past `JNIEnv *` AND past `jclass`.
            (2, 0),
        ]
    );
    assert!(
        !actuals(&facts, site).iter().any(|(n, _)| *n == 1),
        "a static native has no receiver, so nothing maps onto the jclass"
    );
}

#[test]
fn two_natives_get_two_distinct_sites() {
    let java = "LJniFlow;";
    let stash = "(Ljava/lang/String;)V";
    let fetch = "()Ljava/lang/String;";

    let mut obs = JniObserver::new();
    obs.observe(
        &java_program(&[
            (java, "nativeStash", stash, true),
            (java, "nativeFetch", fetch, true),
        ]),
        SlotModel::Register,
        NativeAbi::Unknown,
    );
    obs.observe(
        &native_program(&[
            ("Java_JniFlow_nativeStash", "Java_JniFlow_nativeStash"),
            ("Java_JniFlow_nativeFetch", "Java_JniFlow_nativeFetch"),
        ]),
        SlotModel::Argument,
        NativeAbi::Unknown,
    );

    let (mut facts, mut source_info) = fact_base(&[
        (&java_method_name(java, "nativeStash", stash), 0),
        (&java_method_name(java, "nativeFetch", fetch), 0),
        ("Java_JniFlow_nativeStash", 3),
        ("Java_JniFlow_nativeFetch", 2),
    ]);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    assert_eq!(stats.linked, 2);

    let sites: Vec<_> = facts.call.iter().map(|(s, _)| *s).collect();
    assert_eq!(sites.len(), 2);
    assert_ne!(sites[0], sites[1], "each bridge mints its own site");
}

/// The same method observed from two imports (an app and the library jar declaring it) is one
/// `FunctionId`, so it gets one bridge, not two.
#[test]
fn a_method_observed_twice_is_bridged_once() {
    let java = "LJniFlow;";
    let descriptor = "()V";
    let stub = java_method_name(java, "go", descriptor);
    let program = java_program(&[(java, "go", descriptor, true)]);

    let mut obs = JniObserver::new();
    obs.observe(&program, SlotModel::Register, NativeAbi::Unknown);
    obs.observe(&program, SlotModel::Argument, NativeAbi::Unknown);
    obs.observe(
        &native_program(&[("Java_JniFlow_go", "Java_JniFlow_go")]),
        SlotModel::Argument,
        NativeAbi::Unknown,
    );

    let (mut facts, mut source_info) = fact_base(&[(&stub, 0), ("Java_JniFlow_go", 2)]);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    assert_eq!(
        stats,
        LinkStats {
            natives: 1,
            linked: 1,
            registered: 0,
            unresolved: 0,
            ambiguous: 0,
            unattributed: 0,
            from_summary: 0,
            prototype_mismatch: 0,
            env_labelled: 1
        }
    );
    assert_eq!(facts.call.len(), 1);
}

#[test]
fn emits_nothing_when_there_is_no_native_import() {
    let java = "LJniFlow;";
    let descriptor = "()V";
    let stub = java_method_name(java, "go", descriptor);

    let mut obs = JniObserver::new();
    obs.observe(
        &java_program(&[(java, "go", descriptor, true)]),
        SlotModel::Register,
        NativeAbi::Unknown,
    );
    assert!(obs.is_empty());

    let (mut facts, mut source_info) = fact_base(&[(&stub, 0)]);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    assert_eq!(
        stats,
        LinkStats {
            natives: 1,
            linked: 0,
            registered: 0,
            unresolved: 1,
            ambiguous: 0,
            unattributed: 0,
            from_summary: 0,
            prototype_mismatch: 0,
            env_labelled: 0
        }
    );
    assert!(facts.call.is_empty());
    assert!(facts.actual_param.is_empty());
}

// ---------------------------------------------------------------------------
// Resolution
// ---------------------------------------------------------------------------

/// Runs `link` over one Java native and the given native symbol table, returning the stats plus
/// the IR name of whatever it linked to.
fn resolve_against(
    natives: &[(&str, &str, &str, bool)],
    symbols: &[(&str, &str)],
) -> (LinkStats, Option<String>) {
    let mut obs = JniObserver::new();
    obs.observe(
        &java_program(natives),
        SlotModel::Register,
        NativeAbi::Unknown,
    );
    obs.observe(
        &native_program(symbols),
        SlotModel::Argument,
        NativeAbi::Unknown,
    );

    let mut functions: Vec<(String, i16)> = natives
        .iter()
        .map(|(cls, name, descriptor, _)| (java_method_name(cls, name, descriptor), 0))
        .collect();
    functions.extend(symbols.iter().map(|(_, func)| ((*func).to_string(), 8)));
    let borrowed: Vec<(&str, i16)> = functions.iter().map(|(n, a)| (n.as_str(), *a)).collect();

    let (mut facts, mut source_info) = fact_base(&borrowed);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    let linked = facts.call.first().map(|(_, target)| {
        source_info
            .sites
            .get_function(*target)
            .expect("target is interned")
            .to_string()
    });
    (stats, linked)
}

/// `implementations` answers what `link` would link, per method, with no fact base: found by
/// symbol, ambiguous, or not found.
#[test]
fn implementations_name_what_link_would_link() {
    let mut obs = JniObserver::new();
    obs.observe(
        &java_program(&[
            ("LFoo;", "f", "(I)V", true),
            ("LFoo;", "g", "(I)V", true),
            ("LFoo;", "g", "(J)V", true),
            ("LFoo;", "h", "()V", true),
        ]),
        SlotModel::Register,
        NativeAbi::Unknown,
    );
    obs.observe(
        &native_program(&[
            ("Java_Foo_f", "lib::Java_Foo_f"),
            ("Java_Foo_g", "lib::Java_Foo_g"),
        ]),
        SlotModel::Argument,
        NativeAbi::Unknown,
    );
    let found = implementations(&obs);
    assert_eq!(
        found[&java_method_name("LFoo;", "f", "(I)V")],
        Implementation::Found {
            function: "lib::Java_Foo_f".into(),
            symbol: "Java_Foo_f".into(),
            registered: false,
        }
    );
    assert!(matches!(
        found[&java_method_name("LFoo;", "g", "(J)V")],
        Implementation::Ambiguous { .. }
    ));
    assert_eq!(
        found[&java_method_name("LFoo;", "h", "()V")],
        Implementation::NotFound
    );
}

#[test]
fn prefers_the_long_name_when_both_symbols_exist() {
    let (stats, linked) = resolve_against(
        &[("LFoo;", "f", "(I)V", true)],
        &[
            ("Java_Foo_f", "Java_Foo_f"),
            ("Java_Foo_f__I", "Java_Foo_f__I"),
        ],
    );
    assert_eq!(stats.linked, 1);
    assert_eq!(linked.as_deref(), Some("function(Java_Foo_f__I)"));
}

#[test]
fn falls_back_to_the_short_name_when_unambiguous() {
    let (stats, linked) = resolve_against(
        &[("LFoo;", "f", "(I)V", true)],
        &[("Java_Foo_f", "Java_Foo_f")],
    );
    assert_eq!(stats.linked, 1);
    assert_eq!(linked.as_deref(), Some("function(Java_Foo_f)"));
}

/// An overloaded native whose only symbol is the short form cannot be attributed to either
/// overload. Warn and skip rather than guess.
#[test]
fn skips_an_overloaded_native_with_only_a_short_symbol() {
    let (stats, linked) = resolve_against(
        &[("LFoo;", "f", "(I)V", true), ("LFoo;", "f", "(J)V", true)],
        &[("Java_Foo_f", "Java_Foo_f")],
    );
    assert_eq!(
        stats,
        LinkStats {
            natives: 2,
            linked: 0,
            registered: 0,
            unresolved: 0,
            ambiguous: 2,
            unattributed: 0,
            from_summary: 0,
            prototype_mismatch: 0,
            env_labelled: 1
        }
    );
    assert_eq!(linked, None);
}

/// ... but each overload still links when the implementations use their long names.
#[test]
fn links_each_overload_through_its_long_name() {
    let (stats, _) = resolve_against(
        &[("LFoo;", "f", "(I)V", true), ("LFoo;", "f", "(J)V", true)],
        &[
            ("Java_Foo_f__I", "Java_Foo_f__I"),
            ("Java_Foo_f__J", "Java_Foo_f__J"),
        ],
    );
    assert_eq!(stats.linked, 2);
    assert_eq!(stats.ambiguous, 0);
}

/// Mach-O prefixes every C symbol with `_`, which the pcode frontend strips when it computes the
/// VMT's simple name. Matching against that simple name is what makes the bridge work there, and
/// the *decorated* IR name is what the call edge must target.
#[test]
fn matches_a_macho_underscore_prefixed_symbol() {
    let (stats, linked) = resolve_against(
        &[("LFoo;", "f", "(I)V", true)],
        &[("Java_Foo_f", "_Java_Foo_f")],
    );
    assert_eq!(stats.linked, 1);
    assert_eq!(linked.as_deref(), Some("function(_Java_Foo_f)"));
}

/// Ghidra uniques colliding names, so one simple name can front several IR functions. There is no
/// basis for picking one, so skip.
#[test]
fn skips_a_symbol_carried_by_several_native_functions() {
    let (stats, _) = resolve_against(
        &[("LFoo;", "f", "(I)V", true)],
        &[("Java_Foo_f", "Java_Foo_f"), ("Java_Foo_f", "Java_Foo_f_1")],
    );
    assert_eq!(
        stats,
        LinkStats {
            natives: 1,
            linked: 0,
            registered: 0,
            unresolved: 0,
            ambiguous: 1,
            unattributed: 0,
            from_summary: 0,
            prototype_mismatch: 0,
            env_labelled: 2
        }
    );
}

#[test]
fn reports_a_native_with_no_matching_symbol_as_unresolved() {
    let (stats, _) = resolve_against(
        &[("LFoo;", "f", "(I)V", true)],
        &[("Java_Bar_g", "Java_Bar_g")],
    );
    assert_eq!(
        stats,
        LinkStats {
            natives: 1,
            linked: 0,
            registered: 0,
            unresolved: 1,
            ambiguous: 0,
            unattributed: 0,
            from_summary: 0,
            prototype_mismatch: 0,
            env_labelled: 1
        }
    );
}

#[test]
fn slot_model_follows_the_frontend() {
    assert_eq!(
        SlotModel::for_language(ArtifactLanguage::Dex),
        SlotModel::Register
    );
    assert_eq!(
        SlotModel::for_language(ArtifactLanguage::Apk),
        SlotModel::Register
    );
    assert_eq!(
        SlotModel::for_language(ArtifactLanguage::Jar),
        SlotModel::Argument
    );
    assert_eq!(
        SlotModel::for_language(ArtifactLanguage::Jvm),
        SlotModel::Argument
    );
}

// ---------------------------------------------------------------------------
// Natives bound by `RegisterNatives`
// ---------------------------------------------------------------------------

/// A library's recovered tables, as `observe_registry` would have loaded them: one contiguous
/// ELF64 table of `(name, descriptor, function)` triples.
fn observe_table(obs: &mut JniObserver, import: &str, rows: &[(&str, &str, &str)]) {
    obs.registries.push((
        import.to_string(),
        registry::JniRegistry {
            entry_size: 24,
            entries: rows
                .iter()
                .enumerate()
                .map(
                    |(i, (name, descriptor, function))| registry::RegistryEntry {
                        table_addr: 0x2a000 + 24 * i as u64,
                        fn_addr: 0x1000 + 16 * i as u64,
                        name: (*name).to_string(),
                        descriptor: (*descriptor).to_string(),
                        function: Some((*function).to_string()),
                        veneer_target: None,
                    },
                )
                .collect(),
        },
    ));
}

/// The case the whole registry exists for: the implementation exports no `Java_…` symbol at all,
/// so the symbol convention finds nothing and the binding is only visible in the table.
#[test]
fn links_a_native_bound_by_register_natives() {
    let java = "Lcom/example/Superpack;";
    let descriptor = "(JII[BI)V";
    let stub = java_method_name(java, "readBytesNative", descriptor);

    let mut obs = JniObserver::new();
    obs.observe(
        &java_program(&[(java, "readBytesNative", descriptor, false)]),
        SlotModel::Register,
        NativeAbi::Unknown,
    );
    // The library exports one unrelated symbol; nothing here is a mangled JNI name.
    obs.observe(
        &native_program(&[("stash_impl", "stash_impl")]),
        SlotModel::Argument,
        NativeAbi::Unknown,
    );
    observe_table(
        &mut obs,
        "app__arm64-v8a__libsuperpack-jni",
        &[("readBytesNative", descriptor, "stash_impl")],
    );

    let (mut facts, mut source_info) = fact_base(&[(&stub, 0), ("stash_impl", 7)]);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    assert_eq!(
        stats,
        LinkStats {
            natives: 1,
            linked: 1,
            registered: 1,
            unresolved: 0,
            ambiguous: 0,
            unattributed: 0,
            from_summary: 0,
            prototype_mismatch: 0,
            env_labelled: 1
        }
    );
    assert_eq!(facts.call.len(), 1);
    assert_eq!(facts.call[0].1, function_id(&source_info, "stash_impl"));
}

/// Where a method resolves both ways, the registration wins -- that is what the runtime does --
/// and exactly one bridge is emitted, so `emit_bridge` cannot mint two sites for one method.
#[test]
fn a_registration_wins_over_a_matching_symbol() {
    let java = "LJniFlow;";
    let descriptor = "()V";
    let stub = java_method_name(java, "nativeStash", descriptor);

    let mut obs = JniObserver::new();
    obs.observe(
        &java_program(&[(java, "nativeStash", descriptor, true)]),
        SlotModel::Register,
        NativeAbi::Unknown,
    );
    obs.observe(
        // The library's symbol table lists every function, the registered one included.
        &native_program(&[
            ("Java_JniFlow_nativeStash", "Java_JniFlow_nativeStash"),
            ("stash_impl", "stash_impl"),
        ]),
        SlotModel::Argument,
        NativeAbi::Unknown,
    );
    observe_table(
        &mut obs,
        "lib",
        &[("nativeStash", descriptor, "stash_impl")],
    );

    let (mut facts, mut source_info) = fact_base(&[
        (&stub, 0),
        ("Java_JniFlow_nativeStash", 2),
        ("stash_impl", 2),
    ]);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    assert_eq!(stats.linked, 1);
    assert_eq!(stats.registered, 1);
    assert_eq!(facts.call.len(), 1, "one bridge, not two");
    assert_eq!(facts.call[0].1, function_id(&source_info, "stash_impl"));
}

/// Tier 0 has to run *before* the symbol tiers, not as a fallback: the ambiguous arm `continue`s
/// without ever reaching one, so a fallback-only registry would never rescue an overloaded
/// native -- the case `RegisterNatives` matters most for.
#[test]
fn a_registration_rescues_an_overload_a_short_symbol_cannot_resolve() {
    let java = "LFoo;";
    let mut obs = JniObserver::new();
    obs.observe(
        &java_program(&[(java, "f", "(I)V", true), (java, "f", "(J)V", true)]),
        SlotModel::Register,
        NativeAbi::Unknown,
    );
    // Only the short JNI symbol exists, so both overloads are ambiguous by name alone.
    obs.observe(
        &native_program(&[
            ("Java_Foo_f", "Java_Foo_f"),
            ("f_int", "f_int"),
            ("f_long", "f_long"),
        ]),
        SlotModel::Argument,
        NativeAbi::Unknown,
    );
    observe_table(
        &mut obs,
        "lib",
        &[("f", "(I)V", "f_int"), ("f", "(J)V", "f_long")],
    );

    let (mut facts, mut source_info) = fact_base(&[
        (&java_method_name(java, "f", "(I)V"), 0),
        (&java_method_name(java, "f", "(J)V"), 0),
        ("Java_Foo_f", 3),
        ("f_int", 3),
        ("f_long", 3),
    ]);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    assert_eq!(
        stats,
        LinkStats {
            natives: 2,
            linked: 2,
            registered: 2,
            unresolved: 0,
            ambiguous: 0,
            unattributed: 0,
            from_summary: 0,
            prototype_mismatch: 0,
            env_labelled: 3
        }
    );
    let targets: HashSet<FunctionId> = facts.call.iter().map(|(_, target)| *target).collect();
    assert_eq!(targets.len(), 2, "each overload got its own implementation");
}

/// An entry attribution cannot pin to one class is counted, never guessed at, and emits no link.
#[test]
fn an_unattributed_entry_is_counted_and_not_linked() {
    let java = "Lcom/example/A;";
    let stub = java_method_name(java, "a", "()V");

    let mut obs = JniObserver::new();
    obs.observe(
        &java_program(&[(java, "a", "()V", true)]),
        SlotModel::Register,
        NativeAbi::Unknown,
    );
    obs.observe(
        &native_program(&[("unrelated", "unrelated")]),
        SlotModel::Argument,
        NativeAbi::Unknown,
    );
    // The Java half of this library ships outside `classes.dex`, so nothing matches.
    observe_table(
        &mut obs,
        "lib",
        &[("getBdjoN", "(J)Lorg/videolan/bdjo/Bdjo;", "bdjo_impl")],
    );

    let (mut facts, mut source_info) = fact_base(&[(&stub, 0), ("bdjo_impl", 3)]);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    assert_eq!(stats.linked, 0);
    assert_eq!(stats.registered, 0);
    assert_eq!(stats.unattributed, 1);
    assert_eq!(stats.unresolved, 1);
    assert!(facts.call.is_empty());
}

/// The registry half counts as a native half on its own: a library that exports not one `Java_…`
/// symbol and binds everything through `RegisterNatives` is the ordinary case.
#[test]
fn a_registry_alone_is_not_an_empty_observer() {
    let mut obs = JniObserver::new();
    obs.observe(
        &java_program(&[("LA;", "a", "()V", true)]),
        SlotModel::Register,
        NativeAbi::Unknown,
    );
    assert!(obs.is_empty(), "no native half at all");
    observe_table(&mut obs, "lib", &[("a", "()V", "a_impl")]);
    assert!(!obs.is_empty());
}

// ---------------------------------------------------------------------------
// Native prototypes and ABIs
// ---------------------------------------------------------------------------

#[test]
fn parses_a_native_signature() {
    assert_eq!(NativeProto::parse("()"), NativeProto::Unknown);
    assert_eq!(
        NativeProto::parse("void()"),
        NativeProto::Known {
            params: 0,
            vararg: false
        }
    );
    assert_eq!(
        NativeProto::parse("undefined8(_, _, _)"),
        NativeProto::Known {
            params: 3,
            vararg: false
        }
    );
    assert_eq!(
        NativeProto::parse("int(_, ...)"),
        NativeProto::Known {
            params: 1,
            vararg: true
        }
    );
    // A return type with parentheses of its own: the parameter list is the last group.
    assert_eq!(
        NativeProto::parse("void (*)(int)(_, _)"),
        NativeProto::Known {
            params: 2,
            vararg: false
        }
    );
    assert_eq!(NativeProto::parse(""), NativeProto::Unknown);
    assert_eq!(NativeProto::parse("garbage"), NativeProto::Unknown);
    assert_eq!(NativeProto::parse("int(_, _"), NativeProto::Unknown);
}

/// The first 20 bytes of an ELF file: the ident, `e_type`, and `e_machine`.
fn elf_header(class: u8, little_endian: bool, machine: u16) -> Vec<u8> {
    let mut header = vec![
        0x7f,
        b'E',
        b'L',
        b'F',
        class,
        if little_endian { 1 } else { 2 },
        1,
    ];
    header.resize(16, 0);
    header.extend_from_slice(&3u16.to_le_bytes()); // ET_DYN
    if little_endian {
        header.extend_from_slice(&machine.to_le_bytes());
    } else {
        header.extend_from_slice(&machine.to_be_bytes());
    }
    header
}

#[test]
fn reads_the_abi_from_an_elf_header() {
    use object::elf;
    let abi = |class, machine| NativeAbi::from_elf_header(&elf_header(class, true, machine));
    assert_eq!(abi(elf::ELFCLASS64, elf::EM_AARCH64), NativeAbi::Arm64);
    assert_eq!(abi(elf::ELFCLASS64, elf::EM_X86_64), NativeAbi::X86_64);
    assert_eq!(abi(elf::ELFCLASS32, elf::EM_ARM), NativeAbi::Arm32);
    assert_eq!(abi(elf::ELFCLASS32, elf::EM_386), NativeAbi::X86);
    // x32: an x86-64 machine in a 32-bit class is none of the four.
    assert_eq!(abi(elf::ELFCLASS32, elf::EM_X86_64), NativeAbi::Unknown);
    assert_eq!(
        NativeAbi::from_elf_header(&elf_header(elf::ELFCLASS32, false, elf::EM_ARM)),
        NativeAbi::Arm32,
        "e_machine is read in the file's byte order"
    );
    assert!(NativeAbi::Arm32.is_32bit() && NativeAbi::X86.is_32bit());
    assert!(!NativeAbi::Arm64.is_32bit() && !NativeAbi::Unknown.is_32bit());
}

#[test]
fn a_non_elf_file_has_an_unknown_abi() {
    assert_eq!(NativeAbi::from_elf_header(b""), NativeAbi::Unknown);
    assert_eq!(
        NativeAbi::from_elf_header(b"\x7fELF\x02"),
        NativeAbi::Unknown
    );
    assert_eq!(
        NativeAbi::from_elf_header(b"PK\x03\x04 a zip under lib/ with a .so name"),
        NativeAbi::Unknown
    );
    assert_eq!(
        NativeAbi::from_elf_header(b"\xcf\xfa\xed\xfe a Mach-O dylib, long enough"),
        NativeAbi::Unknown
    );
}

/// `NativeAbi::of` reads the import's artifact, and gives up quietly when it cannot.
#[test]
fn reads_the_abi_of_an_import() {
    let dir = tempfile::tempdir().unwrap();
    let import = |artifact: std::path::PathBuf| ArtifactImport {
        name: "lib".into(),
        language: ArtifactLanguage::Pcode,
        artifact_path: artifact,
        import_dir: "imports/lib".into(),
        version: crate::project::IMPORT_FORMAT_VERSION.into(),
        image_base: None,
        hash: None,
        sub_imports: Vec::new(),
        status: None,
        conventions: Default::default(),
    };

    let so = dir.path().join("libx.so");
    let mut bytes = elf_header(object::elf::ELFCLASS32, true, object::elf::EM_ARM);
    bytes.extend_from_slice(&[0; 64]);
    std::fs::write(&so, bytes).unwrap();
    assert_eq!(NativeAbi::of(&import(so)), NativeAbi::Arm32);

    assert_eq!(
        NativeAbi::of(&import(dir.path().join("missing.so"))),
        NativeAbi::Unknown
    );
    assert_eq!(
        NativeAbi::of(&import("ghidra://host/repo/libx.so".into())),
        NativeAbi::Unknown
    );
}

/// A summary project's import contributes its symbols and nothing else: a Java `native` it
/// declares is not observed, since its stub is not in this fact base.
#[test]
fn the_native_only_path_ignores_java_natives() {
    let mut obs = JniObserver::new();
    obs.observe_native_vmt(
        &java_program(&[("LA;", "a", "()V", true)]).vmt,
        NativeAbi::Unknown,
        Origin::Summary("xproj".into()),
    );
    assert!(obs.natives.is_empty());
    obs.observe_native_vmt(
        &native_program(&[("Java_A_a", "Java_A_a")]).vmt,
        NativeAbi::Arm64,
        Origin::Summary("xproj".into()),
    );
    assert_eq!(
        obs.symbols["Java_A_a"],
        [NativeTarget {
            function: "Java_A_a".into(),
            proto: NativeProto::parse(ROOMY),
            abi: NativeAbi::Arm64,
            origin: Origin::Summary("xproj".into()),
        }]
    );
}

/// A library indexed on its own, as a `--summary` project is, has no Java half to link, and its
/// entry points get the `JNIEnv` models all the same: a `Java_…` export, and a function a
/// `RegisterNatives` table names. Its other functions do not.
#[test]
fn a_library_alone_labels_its_entry_points() {
    let mut obs = JniObserver::new();
    obs.observe_native_vmt(
        &native_program(&[("Java_A_a", "Java_A_a"), ("helper", "helper")]).vmt,
        NativeAbi::Arm64,
        Origin::Current,
    );
    let (mut facts, mut source_info) = fact_base(&[("Java_A_a", 3), ("helper", 3)]);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    assert_eq!(stats.env_labelled, 1);
    let labelled: HashSet<FunctionId> = facts
        .call_target_assign
        .iter()
        .map(|(s, ..)| InsnSiteId::try_from(*s).unwrap().func_id)
        .collect();
    assert_eq!(
        labelled,
        HashSet::from_iter([function_id(&source_info, "Java_A_a")])
    );
}

// ---------------------------------------------------------------------------
// Targets observed in a summary project
// ---------------------------------------------------------------------------

/// A target known only from a summary project is not in the fact base: its library's code was
/// never loaded. The bridge interns it, so the summaries mapped in afterwards have an id to
/// land on.
#[test]
fn a_summary_target_links_and_is_interned() {
    let java = "LJniFlow;";
    let descriptor = "(Ljava/lang/String;)V";
    let stub = java_method_name(java, "nativeStash", descriptor);

    let mut obs = JniObserver::new();
    obs.observe_java(
        &java_program(&[(java, "nativeStash", descriptor, true)]).vmt,
        SlotModel::Register,
    );
    obs.observe_native_vmt(
        &native_program(&[("Java_JniFlow_nativeStash", "Java_JniFlow_nativeStash")]).vmt,
        NativeAbi::Arm64,
        Origin::Summary("xproj".into()),
    );

    // Only the stub: the native function is nowhere in this index.
    let (mut facts, mut source_info) = fact_base(&[(&stub, 0)]);
    assert!(
        source_info
            .sites
            .get_function_id(Function("Java_JniFlow_nativeStash".into()))
            .is_none()
    );

    let outcome = link(&obs, &mut facts, &mut source_info);
    assert_eq!(
        outcome.stats,
        LinkStats {
            natives: 1,
            linked: 1,
            registered: 0,
            unresolved: 0,
            ambiguous: 0,
            unattributed: 0,
            from_summary: 1,
            prototype_mismatch: 0,
            env_labelled: 0
        }
    );
    let native_id = function_id(&source_info, "Java_JniFlow_nativeStash");
    assert_eq!(facts.call.len(), 1);
    assert_eq!(facts.call[0].1, native_id);
    assert_eq!(
        actuals(&facts, facts.call[0].0),
        vec![(RETURN_INDEX, RETURN_INDEX), (2, 0),],
        "the same bridge a co-indexed target gets"
    );
    assert_eq!(
        outcome.targets[&native_id].origin,
        Origin::Summary("xproj".into())
    );
}

/// A registration recovered from a summary project's library links the same way.
#[test]
fn a_summary_registration_links() {
    let java = "Lcom/example/Superpack;";
    let descriptor = "(J)Z";
    let stub = java_method_name(java, "usable", descriptor);

    let mut obs = JniObserver::new();
    obs.observe_java(
        &java_program(&[(java, "usable", descriptor, true)]).vmt,
        SlotModel::Register,
    );
    obs.observe_native_vmt(
        &native_program(&[("usable_impl", "usable_impl")]).vmt,
        NativeAbi::Arm64,
        Origin::Summary("xproj".into()),
    );
    observe_table(
        &mut obs,
        "app__arm64-v8a__libx",
        &[("usable", descriptor, "usable_impl")],
    );

    let (mut facts, mut source_info) = fact_base(&[(&stub, 0)]);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    assert_eq!(
        (stats.linked, stats.registered, stats.from_summary),
        (1, 1, 1)
    );
    assert_eq!(facts.call[0].1, function_id(&source_info, "usable_impl"));
}

/// Why `cli::index` observes an import at most once: two observations put two targets under
/// every symbol, and the bridge cannot pick one.
#[test]
fn an_import_observed_twice_makes_its_symbols_ambiguous() {
    let java = "LJniFlow;";
    let stub = java_method_name(java, "go", "()V");
    let lib = native_program(&[("Java_JniFlow_go", "Java_JniFlow_go")]);

    let mut obs = JniObserver::new();
    obs.observe(
        &java_program(&[(java, "go", "()V", true)]),
        SlotModel::Register,
        NativeAbi::Unknown,
    );
    obs.observe(&lib, SlotModel::Argument, NativeAbi::Unknown);
    obs.observe_native_vmt(
        &lib.vmt,
        NativeAbi::Unknown,
        Origin::Summary("xproj".into()),
    );

    let (mut facts, mut source_info) = fact_base(&[(&stub, 0), ("Java_JniFlow_go", 2)]);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    assert_eq!((stats.linked, stats.ambiguous), (0, 1));
}

/// A Java `native` declared in a summary project is never observed, so it is never linked, even
/// when the implementation is right there.
#[test]
fn a_summary_projects_java_native_is_not_linked() {
    let java = "LJniFlow;";
    let stub = java_method_name(java, "go", "()V");
    let mut obs = JniObserver::new();
    for program in [
        java_program(&[(java, "go", "()V", true)]),
        native_program(&[("Java_JniFlow_go", "Java_JniFlow_go")]),
    ] {
        obs.observe_native_vmt(
            &program.vmt,
            NativeAbi::Unknown,
            Origin::Summary("xproj".into()),
        );
    }
    let (mut facts, mut source_info) = fact_base(&[(&stub, 0)]);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    assert_eq!(stats, LinkStats::default());
    assert!(facts.call.is_empty());
}

// ---------------------------------------------------------------------------
// ABI-aware port map and the prototype check
// ---------------------------------------------------------------------------

/// On a 32-bit ABI with no recovered types, a `long` arrives in two native parameters and its
/// one Java slot is mapped to both.
#[test]
fn split_wide_maps_a_long_to_both_halves() {
    let r = (RETURN_INDEX, RETURN_INDEX);
    let split = |d, is_static| {
        split_ports(
            d,
            is_static,
            SlotModel::Register,
            NativeSlotModel::SplitWide,
        )
    };

    assert_eq!(split("(J)V", true), vec![(0, 2), (0, 3), r]);
    assert_eq!(split("(J)V", false), vec![(0, 1), (1, 2), (1, 3), r]);

    assert_eq!(split("(IJ)V", true), vec![(0, 2), (1, 3), (1, 4), r]);
    assert_eq!(
        split("(IJ)V", false),
        vec![(0, 1), (1, 2), (2, 3), (2, 4), r]
    );

    // Dex register slots: `D` takes Java slots 0-1 and `J` 2-3, so the `int` is at 4.
    assert_eq!(
        split("(DJI)J", true),
        vec![(0, 2), (0, 3), (2, 4), (2, 5), (4, 6), r]
    );
    assert_eq!(
        split("(DJI)J", false),
        vec![(0, 1), (1, 2), (1, 3), (3, 4), (3, 5), (5, 6), r]
    );
}

#[test]
fn split_wide_follows_the_jvm_argument_slots_too() {
    assert_eq!(
        split_ports(
            "(DJI)J",
            true,
            SlotModel::Argument,
            NativeSlotModel::SplitWide
        ),
        vec![
            (0, 2),
            (0, 3),
            (1, 4),
            (1, 5),
            (2, 6),
            (RETURN_INDEX, RETURN_INDEX),
        ]
    );
}

fn known(params: usize) -> NativeProto {
    NativeProto::Known {
        params,
        vararg: false,
    }
}

#[test]
fn choose_layout_takes_typed_when_the_count_matches() {
    // `(IJ)V` is `env, cls, int, long`: four under Typed, five split.
    for abi in [
        NativeAbi::Arm64,
        NativeAbi::Arm32,
        NativeAbi::X86,
        NativeAbi::Unknown,
    ] {
        assert_eq!(
            choose_layout(&["I", "J"], known(4), abi),
            (NativeSlotModel::Typed, ProtoCheck::Match),
            "{abi:?}"
        );
    }
}

#[test]
fn choose_layout_takes_split_wide_on_a_32_bit_abi() {
    for abi in [NativeAbi::Arm32, NativeAbi::X86] {
        assert_eq!(
            choose_layout(&["I", "J"], known(5), abi),
            (NativeSlotModel::SplitWide, ProtoCheck::Match),
            "{abi:?}"
        );
        assert_eq!(
            choose_layout(&["D", "J", "I"], known(7), abi),
            (NativeSlotModel::SplitWide, ProtoCheck::Match),
            "{abi:?}"
        );
    }
}

/// A 64-bit ABI never splits, so a split-looking count there is a mismatch.
#[test]
fn choose_layout_never_splits_on_a_64_bit_abi() {
    for abi in [NativeAbi::Arm64, NativeAbi::X86_64, NativeAbi::Unknown] {
        assert_eq!(
            choose_layout(&["I", "J"], known(5), abi),
            (
                NativeSlotModel::Typed,
                ProtoCheck::TooMany {
                    recovered: 5,
                    typed: 4,
                    split: None
                }
            ),
            "{abi:?}"
        );
    }
}

#[test]
fn choose_layout_reports_no_prototype() {
    assert_eq!(
        choose_layout(&["I"], NativeProto::Unknown, NativeAbi::Arm64),
        (NativeSlotModel::Typed, ProtoCheck::NoPrototype)
    );
}

#[test]
fn choose_layout_reports_too_few() {
    assert_eq!(
        choose_layout(&["I", "J"], known(2), NativeAbi::Arm32),
        (
            NativeSlotModel::Typed,
            ProtoCheck::TooFew {
                recovered: 2,
                expected: 4
            }
        )
    );
}

#[test]
fn choose_layout_reports_too_many_unless_vararg() {
    assert_eq!(
        choose_layout(&["I", "J"], known(6), NativeAbi::Arm32),
        (
            NativeSlotModel::Typed,
            ProtoCheck::TooMany {
                recovered: 6,
                typed: 4,
                split: Some(5)
            }
        )
    );
    assert_eq!(
        choose_layout(
            &["I", "J"],
            NativeProto::Known {
                params: 6,
                vararg: true
            },
            NativeAbi::Arm32
        ),
        (NativeSlotModel::Typed, ProtoCheck::Match)
    );
}

/// Links one static native of `descriptor` to an implementation with signature `sig`, observed
/// as `origin`, and returns the stats and the bridge's `(native index, java slot)` rows.
fn link_one(
    descriptor: &str,
    sig: &str,
    abi: NativeAbi,
    origin: Origin,
) -> (LinkStats, Vec<(i16, i16)>) {
    let java = "LW;";
    let stub = java_method_name(java, "w", descriptor);
    let mut obs = JniObserver::new();
    obs.observe_java(
        &java_program(&[(java, "w", descriptor, true)]).vmt,
        SlotModel::Register,
    );
    obs.observe_native_vmt(
        &native_program_with(&[("Java_W_w", "Java_W_w", sig)]).vmt,
        abi,
        origin.clone(),
    );
    // A co-indexed target is in the fact base with the formals codegen gave it; a summary one
    // is not there at all. Neither is where the check reads the count from.
    let mut functions = vec![(stub.as_str(), 0)];
    if origin == Origin::Current {
        functions.push(("Java_W_w", 1));
    }
    let (mut facts, mut source_info) = fact_base(&functions);
    let stats = link(&obs, &mut facts, &mut source_info).stats;
    let rows = facts
        .call
        .first()
        .map(|(site, _)| actuals(&facts, *site))
        .unwrap_or_default();
    (stats, rows)
}

/// Each warning row counts one mismatch, and the link is emitted anyway.
#[test]
fn each_prototype_warning_counts_a_mismatch_and_still_links() {
    for (sig, abi) in [
        // No prototype recovered.
        ("()", NativeAbi::Arm64),
        // Fewer than the layout needs: `(IJ)V` needs four.
        ("void(_, _, _)", NativeAbi::Arm64),
        // More than any layout implies.
        ("void(_, _, _, _, _, _)", NativeAbi::Arm32),
    ] {
        let (stats, rows) = link_one("(IJ)V", sig, abi, Origin::Current);
        assert_eq!(
            (stats.linked, stats.prototype_mismatch),
            (1, 1),
            "{sig} on {abi:?}"
        );
        assert!(!rows.is_empty(), "{sig}: the bridge is emitted anyway");
    }
    let (stats, _) = link_one(
        "(IJ)V",
        "void(_, _, _, _)",
        NativeAbi::Arm64,
        Origin::Current,
    );
    assert_eq!(stats.prototype_mismatch, 0);
}

/// The 32-bit layout reaches the emitted bridge: the long's Java slot feeds both halves.
#[test]
fn a_split_prototype_links_with_split_wide() {
    let (stats, rows) = link_one(
        "(IJ)V",
        "void(_, _, _, _, _)",
        NativeAbi::X86,
        Origin::Current,
    );
    assert_eq!((stats.linked, stats.prototype_mismatch), (1, 0));
    assert_eq!(
        rows,
        vec![(RETURN_INDEX, RETURN_INDEX), (2, 0), (3, 1), (4, 1)]
    );
}

/// The check reads the count off the VMT signature, not off `formal_param`, so a target that
/// came from a summary project, with no formals in this fact base, is checked the same way.
#[test]
fn co_indexed_and_summary_targets_are_checked_alike() {
    for (sig, abi) in [
        ("()", NativeAbi::Arm64),
        ("void(_, _, _)", NativeAbi::Arm64),
        ("void(_, _, _, _)", NativeAbi::Arm64),
        ("void(_, _, _, _, _)", NativeAbi::Arm32),
        ("void(_, _, _, _, _, _)", NativeAbi::Arm32),
    ] {
        let (current, current_rows) = link_one("(IJ)V", sig, abi, Origin::Current);
        let (summary, summary_rows) = link_one("(IJ)V", sig, abi, Origin::Summary("x".into()));
        assert_eq!(
            current.prototype_mismatch, summary.prototype_mismatch,
            "{sig} on {abi:?}"
        );
        assert_eq!(current_rows, summary_rows, "{sig} on {abi:?}");
        assert_eq!((current.from_summary, summary.from_summary), (0, 1));
    }
}
