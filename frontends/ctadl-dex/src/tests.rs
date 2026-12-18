use super::*;
use dex_reader::DexParser;
use dex_reader::instructions::{
    Format11n, Format21h, Format21s, Format31i, Format51l, Instruction,
};
use dex_reader::types::CodeItem;

fn dummy_parser() -> DexParser<'static> {
    DexParser {
        data: &[],
        header: Default::default(),
        map_list: Default::default(),
        map_items_by_type: std::collections::HashMap::new(),
        strings: dex_reader::types::StringTable::new(&[], vec![]),
        type_ids: vec![],
        proto_ids: vec![],
        field_ids: vec![],
        method_ids: vec![],
        class_defs: vec![],
        call_site_ids: None,
        method_handles: None,
        cache: Default::default(),
    }
}

fn dummy_code_item() -> CodeItem {
    CodeItem {
        registers_size: 1,
        ins_size: 0,
        outs_size: 0,
        tries_size: 0,
        debug_info_off: 0,
        insns: Vec::new(),
        tries: Vec::new(),
        handlers: None,
        code_off: 0,
    }
}

fn assign_from(inst: Instruction) -> (Vec<(VariableRef, Exp)>, Locals) {
    assign_from_in(&dummy_parser(), &mut Context::new(), inst)
}

/// [`assign_from`], against `parser` and in `ctx`.
fn assign_from_in(
    parser: &DexParser<'_>,
    ctx: &mut Context,
    inst: Instruction,
) -> (Vec<(VariableRef, Exp)>, Locals) {
    let mut locals = Locals::default();
    let assigns = ctx
        .dataflow_to_assign(parser, &dummy_code_item(), &inst, &mut locals)
        .unwrap()
        .into_iter()
        .flat_map(|s| match s {
            Statement {
                kind: StatementKind::Assign { dest, sources },
                ..
            } => sources
                .into_iter()
                .map(|s| (dest.base.clone(), s))
                .collect(),
            _ => Vec::new(),
        })
        .collect();
    (assigns, locals)
}

/// The source name of a local variable ref, via the locals table.
fn local_name(locals: &Locals, var: &VariableRef) -> String {
    locals
        .name(var.variable.local().expect("expected a local"))
        .to_string()
}

#[test]
fn const4_assign() {
    let inst = Instruction::Const4(Format11n { a: Reg(0), lit: 5 });
    let (assigns, locals) = assign_from(inst);
    assert_eq!(assigns.len(), 1);
    let (var, exp) = &assigns[0];
    assert_eq!(local_name(&locals, var), "v0");
    assert_eq!(exp, &Exp::new_int(5));
}

#[test]
fn const16_assign() {
    let inst = Instruction::Const16(Format21s {
        a: Reg(1),
        lit: 0x1234,
    });
    let (assigns, locals) = assign_from(inst);
    assert_eq!(assigns.len(), 1);
    let (var, exp) = &assigns[0];
    assert_eq!(local_name(&locals, var), "v1");
    assert_eq!(exp, &Exp::new_int(0x1234));
}

#[test]
fn const_assign() {
    let inst = Instruction::Const(Format31i {
        a: Reg(2),
        lit: 0x7fffffff,
    });
    let (assigns, locals) = assign_from(inst);
    assert_eq!(assigns.len(), 1);
    let (var, exp) = &assigns[0];
    assert_eq!(local_name(&locals, var), "v2");
    assert_eq!(exp, &Exp::new_int(0x7fffffff));
}

#[test]
fn const_wide16_assign() {
    let inst = Instruction::ConstWide16(Format21s {
        a: Reg(3),
        lit: 0x1234,
    });
    let (assigns, locals) = assign_from(inst);
    assert_eq!(assigns.len(), 2);
    for (i, (var, exp)) in assigns.iter().enumerate() {
        let expected_reg = format!("v{}", 3 + i);
        assert_eq!(local_name(&locals, var), expected_reg);
        assert_eq!(exp, &Exp::new_int(0x1234));
    }
}

#[test]
fn const_wide32_assign() {
    let inst = Instruction::ConstWide32(Format31i {
        a: Reg(5),
        lit: 0xdeadbeefu32 as i32,
    });
    let (assigns, locals) = assign_from(inst);
    assert_eq!(assigns.len(), 2);
    for (i, (var, exp)) in assigns.iter().enumerate() {
        let expected_reg = format!("v{}", 5 + i);
        assert_eq!(local_name(&locals, var), expected_reg);
        // The value is sign-extended, not zero-extended, so 0xdeadbeef read as an i32 is
        // negative.
        assert_eq!(exp, &Exp::new_int(0xdeadbeefu32 as i32 as i64));
    }
}

#[test]
fn const_wide_assign() {
    let inst = Instruction::ConstWide(Format51l {
        a: Reg(7),
        lit: 0x1122334455667788,
    });
    let (assigns, locals) = assign_from(inst);
    assert_eq!(assigns.len(), 2);
    for (i, (var, exp)) in assigns.iter().enumerate() {
        let expected_reg = format!("v{}", 7 + i);
        assert_eq!(local_name(&locals, var), expected_reg);
        assert_eq!(exp, &Exp::new_int(0x1122334455667788));
    }
}

#[test]
fn const_wide_high16_assign() {
    let inst = Instruction::ConstWideHigh16(Format21h {
        a: Reg(10),
        lit: 0x1234,
    });
    let (assigns, locals) = assign_from(inst);
    assert_eq!(assigns.len(), 2);
    let shifted = (0x1234i16 as i64) << 48;
    for (i, (var, exp)) in assigns.iter().enumerate() {
        let expected_reg = format!("v{}", 10 + i);
        assert_eq!(local_name(&locals, var), expected_reg);
        assert_eq!(exp, &Exp::new_int(shifted));
    }
}

#[test]
fn const_high16_assign() {
    let inst = Instruction::ConstHigh16(Format21h {
        a: Reg(4),
        lit: 0x8000u16 as i16,
    });
    let (assigns, locals) = assign_from(inst);
    assert_eq!(assigns.len(), 1);
    let (var, exp) = &assigns[0];
    assert_eq!(local_name(&locals, var), "v4");
    assert_eq!(exp, &Exp::new_int(-2147483648));
}

/// This is what `Exp::Int` is for: one value has one representation, no matter which opcode
/// produced it.
#[test]
fn same_value_from_different_opcodes_is_one_constant() {
    let (four, _) = assign_from(Instruction::Const4(Format11n { a: Reg(0), lit: 1 }));
    let (sixteen, _) = assign_from(Instruction::Const16(Format21s { a: Reg(0), lit: 1 }));
    let (wide, _) = assign_from(Instruction::Const(Format31i { a: Reg(0), lit: 1 }));
    assert_eq!(four[0].1, sixteen[0].1);
    assert_eq!(four[0].1, wide[0].1);
    assert_eq!(four[0].1.as_int(), Some(1));
}

#[test]
fn new_instance_assign() {
    use dex_reader::instructions::{Format21c, Reg, TypeIdx};
    use dex_reader::types::{StringId, StringTable, TypeId};

    let data: &'static [u8] = b"\x12Ljava/lang/Object;\0";
    let mut parser = dummy_parser();
    parser.data = data;
    parser.type_ids = vec![TypeId { descriptor_idx: 0 }];
    parser.strings = StringTable::new(data, vec![StringId { string_data_off: 0 }]);

    let inst = Instruction::NewInstance(Format21c {
        a: Reg(0),
        idx: TypeIdx(0),
    });

    let mut locals = Locals::default();
    let assigns = {
        let mut ctx = Context::new();
        ctx.dataflow_to_assign(&parser, &dummy_code_item(), &inst, &mut locals)
            .unwrap()
            .into_iter()
            .flat_map(|s| match s {
                Statement {
                    kind: StatementKind::Assign { dest, sources },
                    ..
                } => sources
                    .into_iter()
                    .map(|s| (dest.base.clone(), s))
                    .collect(),
                _ => Vec::new(),
            })
            .collect::<Vec<_>>()
    };

    assert_eq!(assigns.len(), 1);
    let (var, exp) = &assigns[0];
    assert_eq!(local_name(&locals, var), "v0");

    if let Exp::ObjectRef(CallObject::JavaObject(cls)) = exp {
        assert_eq!(&**cls, "Ljava/lang/Object;");
    } else {
        panic!("Expected JavaObject, got {:?}", exp);
    }
}

/// A parser whose constant pool holds one field, `LFoo;->cb:LBar;`, at index 0.
fn parser_with_field() -> DexParser<'static> {
    use dex_reader::types::{FieldId, StringId, StringTable, TypeId};

    // Each string_data_item is a ULEB128 UTF-16 length, the MUTF-8 bytes, then a NUL.
    let data: &'static [u8] = b"\x05LBar;\0\x05LFoo;\0\x02cb\0";
    let mut parser = dummy_parser();
    parser.data = data;
    parser.strings = StringTable::new(
        data,
        vec![
            StringId { string_data_off: 0 },
            StringId { string_data_off: 7 },
            StringId {
                string_data_off: 14,
            },
        ],
    );
    parser.type_ids = vec![TypeId { descriptor_idx: 0 }, TypeId { descriptor_idx: 1 }];
    parser.field_ids = vec![FieldId {
        class_idx: 1,
        type_idx: 0,
        name_idx: 2,
    }];
    parser
}

/// Translates a store and returns the registers that flow into the stored value, and the object
/// (or array) register the value is stored into.
///
/// Stores translate to `temp = assign(values...)` then `store(object.field, temp)`.
fn store_parts(parser: &DexParser<'_>, inst: Instruction) -> (Vec<String>, String) {
    let mut ctx = Context::new();
    let mut locals = Locals::default();
    let stmts = ctx
        .dataflow_to_assign(parser, &dummy_code_item(), &inst, &mut locals)
        .unwrap();
    let [assign, store] = stmts.as_slice() else {
        panic!("expected an assign and a store, got {stmts:?}");
    };
    let StatementKind::Assign {
        dest: temp,
        sources,
    } = &assign.kind
    else {
        panic!("expected an assign, got {assign:?}");
    };
    let StatementKind::Assign {
        dest,
        sources: stored,
    } = &store.kind
    else {
        panic!("expected a store, got {store:?}");
    };
    assert!(!dest.is_pathless(), "expected a store, got {store:?}");
    let value = &stored[0];
    assert_eq!(value, &Exp::from(temp.clone()), "store must write the temp");
    let values = sources
        .iter()
        .map(|s| match s {
            Exp::Path(ap) if ap.is_pathless() => local_name(&locals, &ap.base),
            other => panic!("expected a variable source, got {other:?}"),
        })
        .collect();
    (values, local_name(&locals, &dest.base))
}

#[test]
fn iput_object_stores_value() {
    use dex_reader::instructions::{FieldIdx, Format22c};
    let inst = Instruction::IPutObject(Format22c {
        a: Reg(0),
        b: Reg(1),
        idx: FieldIdx(0),
    });
    assert_eq!(
        store_parts(&parser_with_field(), inst),
        (vec!["v0".to_string()], "v1".to_string())
    );
}

/// `iput-object p0, p0, F` is what `this.f = this` compiles to. The value and the object are
/// the same register, and the value must still flow into the field.
#[test]
fn iput_object_self_alias_stores_value() {
    use dex_reader::instructions::{FieldIdx, Format22c};
    let inst = Instruction::IPutObject(Format22c {
        a: Reg(0),
        b: Reg(0),
        idx: FieldIdx(0),
    });
    assert_eq!(
        store_parts(&parser_with_field(), inst),
        (vec!["v0".to_string()], "v0".to_string())
    );
}

#[test]
fn iput_wide_stores_value_pair() {
    use dex_reader::instructions::{FieldIdx, Format22c};
    let inst = Instruction::IPutWide(Format22c {
        a: Reg(0),
        b: Reg(2),
        idx: FieldIdx(0),
    });
    assert_eq!(
        store_parts(&parser_with_field(), inst),
        (vec!["v0".to_string(), "v1".to_string()], "v2".to_string())
    );
}

/// `aput-object v1, v1, v2` is `a[i] = a`: the value and the array are the same register.
#[test]
fn aput_object_self_alias_stores_value() {
    use dex_reader::instructions::Format23x;
    let inst = Instruction::APutObject(Format23x {
        a: Reg(1),
        b: Reg(1),
        c: Reg(2),
    });
    assert_eq!(
        store_parts(&dummy_parser(), inst),
        (vec!["v1".to_string()], "v1".to_string())
    );
}

/// `aput v0, v1, v0` is `a[i] = i`: the value and the index are the same register.
#[test]
fn aput_value_is_index_stores_value() {
    use dex_reader::instructions::Format23x;
    let inst = Instruction::APut(Format23x {
        a: Reg(0),
        b: Reg(1),
        c: Reg(0),
    });
    assert_eq!(
        store_parts(&dummy_parser(), inst),
        (vec!["v0".to_string()], "v1".to_string())
    );
}

#[test]
fn aput_wide_stores_value_pair() {
    use dex_reader::instructions::Format23x;
    let inst = Instruction::APutWide(Format23x {
        a: Reg(0),
        b: Reg(2),
        c: Reg(3),
    });
    assert_eq!(
        store_parts(&dummy_parser(), inst),
        (vec!["v0".to_string(), "v1".to_string()], "v2".to_string())
    );
}

/// The flows of `inst` as `(dest, source)` names, where every source must be the value of a
/// register (S19).
fn value_flows(inst: Instruction) -> Vec<(String, String)> {
    let (assigns, locals) = assign_from(inst);
    assigns
        .iter()
        .map(|(var, exp)| {
            let Exp::Value(src) = exp else {
                panic!("expected the value of a register, got {exp:?}");
            };
            assert!(src.is_pathless(), "{src:?}");
            (local_name(&locals, var), local_name(&locals, &src.base))
        })
        .collect()
}

/// `shl-long v0, v2, v4` computes `v0:v1 = v2:v3 << v4`. The shift amount is the int in `v4`, so
/// `v5` must not flow into the result.
#[test]
fn shl_long_reads_one_shift_register() {
    use dex_reader::instructions::Format23x;
    let flows = value_flows(Instruction::ShlLong(Format23x {
        a: Reg(0),
        b: Reg(2),
        c: Reg(4),
    }));
    let expected: Vec<(String, String)> = ["v0", "v1"]
        .iter()
        .flat_map(|d| ["v2", "v3", "v4"].map(|s| (d.to_string(), s.to_string())))
        .collect();
    assert_eq!(flows, expected);
}

/// A parser whose string table holds `strings`, in order. Each string must be ASCII.
fn parser_with_strings(strings: &[&str]) -> DexParser<'static> {
    use dex_reader::types::{StringId, StringTable};

    // Each string_data_item is a ULEB128 UTF-16 length, the MUTF-8 bytes, then a NUL.
    let mut data = Vec::new();
    let mut string_ids = Vec::new();
    for s in strings {
        assert!(s.is_ascii() && s.len() < 0x80);
        string_ids.push(StringId {
            string_data_off: data.len() as u32,
        });
        data.push(s.len() as u8);
        data.extend_from_slice(s.as_bytes());
        data.push(0);
    }
    let data: &'static [u8] = Box::leak(data.into_boxed_slice());
    let mut parser = dummy_parser();
    parser.data = data;
    parser.strings = StringTable::new(data, string_ids);
    parser
}

/// A parser whose method 0 is `Ljava/lang/invoke/MethodHandle;->invoke()Ljava/lang/Object;`.
fn parser_with_method_handle_invoke() -> DexParser<'static> {
    use dex_reader::types::{MethodId, ProtoId, TypeId};

    let mut parser = parser_with_strings(&[
        "Ljava/lang/invoke/MethodHandle;",
        "Ljava/lang/Object;",
        "invoke",
        "L",
    ]);
    parser.type_ids = vec![TypeId { descriptor_idx: 0 }, TypeId { descriptor_idx: 1 }];
    parser.proto_ids = vec![ProtoId {
        shorty_idx: 3,
        return_type_idx: 1,
        parameters_off: 0,
    }];
    parser.method_ids = vec![MethodId {
        class_idx: 0,
        proto_idx: 0,
        name_idx: 2,
    }];
    parser
}

fn arg_names(locals: &Locals, args: &[Exp]) -> Vec<String> {
    args.iter()
        .map(|a| {
            local_name(
                locals,
                a.variable_ref().expect("expected a variable argument"),
            )
        })
        .collect()
}

/// `invoke-polymorphic {v0, v1, v2}, MethodHandle.invoke, proto` calls whatever the handle in
/// `v0` refers to: an indirect call through `v0`, passing `v1` and `v2` (S11).
#[test]
fn invoke_polymorphic_is_an_indirect_call_through_the_handle() {
    use dex_reader::instructions::{Format45cc, MethodIdx, ProtoIdx};
    let parser = parser_with_method_handle_invoke();
    let inst = Instruction::InvokePolymorphic(Format45cc {
        method_id: MethodIdx(0),
        args: vec![Reg(0), Reg(1), Reg(2)],
        proto_id: ProtoIdx(0),
    });
    let mut ctx = Context::new();
    let mut locals = Locals::default();
    let stmt = ctx
        .decode_call(&parser, &dummy_code_item(), &inst, &mut locals)
        .expect("invoke-polymorphic should lower to a call");
    let StatementKind::CallAssign { style, args, rets } = &stmt.kind else {
        panic!("expected a call, got {stmt:?}");
    };
    let CallStyle::FuncPtrCall { callee, .. } = style else {
        panic!("expected an indirect call, got {style:?}");
    };
    assert!(callee.segments.is_empty(), "{callee}");
    assert_eq!(local_name(&locals, &callee.base), "v0");
    assert_eq!(arg_names(&locals, args), ["v1", "v2"]);
    assert_eq!(ctx.call_result.as_ref(), Some(&rets[0]));
}

/// invoke-custom has no method to name, so it becomes a call with an unknown target. It must
/// still define the result that the following move-result reads.
#[test]
fn invoke_custom_is_a_call_with_unknown_target() {
    use dex_reader::instructions::{CallIdx, Format35c};
    let inst = Instruction::InvokeCustom(Format35c {
        idx: CallIdx(0),
        args: vec![Reg(1), Reg(2)],
    });
    let mut ctx = Context::new();
    let mut locals = Locals::default();
    let stmt = ctx
        .decode_call(&dummy_parser(), &dummy_code_item(), &inst, &mut locals)
        .expect("invoke-custom should lower to a call");
    let StatementKind::CallAssign { style, args, rets } = &stmt.kind else {
        panic!("expected a call, got {stmt:?}");
    };
    assert!(matches!(style, CallStyle::Unknown), "got {style:?}");
    assert_eq!(arg_names(&locals, args), ["v1", "v2"]);
    assert_eq!(ctx.call_result.as_ref(), Some(&rets[0]));
}

/// const-method-handle and const-method-type define `vAA` as an object of their class.
#[test]
fn const_method_handle_and_type_assign_an_object() {
    use dex_reader::instructions::{Format21c, MethodHandleIdx, ProtoIdx};
    for (inst, cls) in [
        (
            Instruction::ConstMethodHandle(Format21c {
                a: Reg(0),
                idx: MethodHandleIdx(0),
            }),
            "Ljava/lang/invoke/MethodHandle;",
        ),
        (
            Instruction::ConstMethodType(Format21c {
                a: Reg(0),
                idx: ProtoIdx(0),
            }),
            "Ljava/lang/invoke/MethodType;",
        ),
    ] {
        let (assigns, locals) = assign_from(inst);
        assert_eq!(assigns.len(), 1);
        let (var, exp) = &assigns[0];
        assert_eq!(local_name(&locals, var), "v0");
        let Exp::ObjectRef(CallObject::JavaObject(got)) = exp else {
            panic!("expected a JavaObject, got {exp:?}");
        };
        assert_eq!(&**got, cls);
    }
}

/// Arithmetic, conversions, comparisons and `instance-of` supply values only (S19).
#[test]
fn arithmetic_and_comparisons_supply_values_only() {
    use dex_reader::instructions::{Format12x, Format22b, Format22c, Format23x};
    let pair = |d: &str, s: &str| (d.to_string(), s.to_string());
    assert_eq!(
        value_flows(Instruction::AddInt(Format23x {
            a: Reg(0),
            b: Reg(1),
            c: Reg(2),
        })),
        [pair("v0", "v1"), pair("v0", "v2")]
    );
    assert_eq!(
        value_flows(Instruction::AddInt2Addr(Format12x {
            a: Reg(0),
            b: Reg(1),
        })),
        [pair("v0", "v0"), pair("v0", "v1")]
    );
    assert_eq!(
        value_flows(Instruction::AddIntLit8(Format22b {
            a: Reg(0),
            b: Reg(1),
            c: 3,
        })),
        [pair("v0", "v1")]
    );
    assert_eq!(
        value_flows(Instruction::NegInt(Format12x {
            a: Reg(0),
            b: Reg(1),
        })),
        [pair("v0", "v1")]
    );
    // A conversion is a cast: a copy, into both halves of the wide destination.
    let (assigns, locals) = assign_from(Instruction::IntToLong(Format12x {
        a: Reg(0),
        b: Reg(2),
    }));
    let copies: Vec<(String, String)> = assigns
        .iter()
        .map(|(var, exp)| {
            let src = exp
                .variable_ref()
                .expect("a conversion copies its register");
            (local_name(&locals, var), local_name(&locals, src))
        })
        .collect();
    assert_eq!(copies, [pair("v0", "v2"), pair("v1", "v2")]);
    assert_eq!(
        value_flows(Instruction::CmpLong(Format23x {
            a: Reg(0),
            b: Reg(2),
            c: Reg(4),
        })),
        [
            pair("v0", "v2"),
            pair("v0", "v3"),
            pair("v0", "v4"),
            pair("v0", "v5")
        ]
    );
    assert_eq!(
        value_flows(Instruction::InstanceOf(Format22c {
            a: Reg(0),
            b: Reg(1),
            idx: TypeIdx(0),
        })),
        [pair("v0", "v1")]
    );
}

/// A move is a copy, not a value.
#[test]
fn move_is_a_copy() {
    use dex_reader::instructions::Format12x;
    let (assigns, locals) = assign_from(Instruction::MoveObject(Format12x {
        a: Reg(0),
        b: Reg(1),
    }));
    assert_eq!(assigns.len(), 1);
    let (var, exp) = &assigns[0];
    assert_eq!(local_name(&locals, var), "v0");
    let src = exp.variable_ref().expect("a copy of a register");
    assert_eq!(local_name(&locals, src), "v1");
}

/// A `const-method-handle` that invokes a method is a function reference to it, named as its
/// `FunctionData` is, and the method becomes a callee so that it gets a declaration (S11). A
/// constructor or field handle stays a `MethodHandle` object.
#[test]
fn const_method_handle_with_a_method_is_a_function_reference() {
    use dex_reader::instructions::{Format21c, MethodHandleIdx};
    use dex_reader::types::MethodHandle;

    let mut parser = parser_with_method_handle_invoke();
    // (method_handle_type, function reference?)
    let kinds = [
        (0x04, true),  // invoke-static
        (0x05, true),  // invoke-instance
        (0x07, true),  // invoke-direct
        (0x08, true),  // invoke-interface
        (0x06, false), // invoke-constructor
        (0x03, false), // instance-get
    ];
    parser.method_handles = Some(
        kinds
            .iter()
            .map(|&(method_handle_type, _)| MethodHandle {
                method_handle_type,
                field_or_method_id: 0,
            })
            .collect(),
    );
    let method = parser.method_ids[0];
    let name = parser.method_signature(&method).unwrap();
    for (i, (kind, is_ref)) in kinds.into_iter().enumerate() {
        let mut ctx = Context::new();
        let (assigns, _) = assign_from_in(
            &parser,
            &mut ctx,
            Instruction::ConstMethodHandle(Format21c {
                a: Reg(0),
                idx: MethodHandleIdx(i as u32),
            }),
        );
        assert_eq!(assigns.len(), 1);
        let expected = if is_ref {
            CallObject::FunctionPtr(name.as_str().into())
        } else {
            CallObject::JavaObject(JavaClass("Ljava/lang/invoke/MethodHandle;".into()))
        };
        assert_eq!(
            assigns[0].1,
            Exp::new_object_ref(expected),
            "kind {kind:#x}"
        );
        assert_eq!(
            ctx.call_to.iter().any(|(m, _)| *m == method),
            is_ref,
            "kind {kind:#x}"
        );
    }
}

/// A static field is a field of its class's global: `sput-object Foo.cb` is the store
/// `$LFoo;.cb = v`, and `sget-object Foo.cb` the load `x = $LFoo;.cb`, the class declared once
/// by both.
#[test]
fn a_static_field_is_a_field_of_its_class_global() {
    use dex_reader::instructions::{FieldIdx, Format21c};
    let parser = parser_with_field();
    let mut ctx = Context::new();
    let mut locals = Locals::default();
    let mut stmts = Vec::new();
    for inst in [
        Instruction::SPutObject(Format21c {
            a: Reg(0),
            idx: FieldIdx(0),
        }),
        Instruction::SGetObject(Format21c {
            a: Reg(0),
            idx: FieldIdx(0),
        }),
    ] {
        stmts.extend(
            ctx.dataflow_to_assign(&parser, &dummy_code_item(), &inst, &mut locals)
                .unwrap(),
        );
    }
    let foo = ctx.globals.lookup("LFoo;").expect("the class is a global");
    assert_eq!(ctx.globals.len(), 1);
    let field = AccessPath::new(VariableRef::global(foo), [PathSegment::field("cb")]);
    let store = stmts
        .iter()
        .any(|s| matches!(&s.kind, StatementKind::Assign { dest, .. } if *dest == field));
    let load = stmts.iter().any(|s| {
        matches!(&s.kind, StatementKind::Assign { dest, sources }
            if dest.is_pathless() && sources.iter().any(|e| e.access_path() == Some(&field)))
    });
    assert!(store && load, "{stmts:?}");
}

/// A class's global is declared at its `class_def_item`: on the committed APK, every
/// global the program uses that one of its dex files defines has a span of
/// [`dex_reader::types::ClassDef::ITEM_LEN`] bytes in that dex file whose first word is the
/// class's type index.
#[test]
fn a_class_global_is_declared_at_its_class_def_item() {
    let apk = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../xtask/tests/dex/com.noto_54.apk");
    let bytes = std::fs::read(&apk).expect("the APK");
    let dexes = dex_reader::apk::APKParser::new(&bytes).expect("the APK parses");
    let parsers = dexes.dex_parsers_with_filenames();
    let info = crate::import_apk(&apk)
        .expect("the APK imports")
        .program_info;
    info.program.verify().expect("the APK's program verifies");

    let mut located = 0;
    for (_, global) in info.program.globals.iter_enumerated() {
        let Some(span) = global.span else {
            continue;
        };
        let (artifact, span) = info.source_info.resolve(span).expect("the span resolves");
        assert_eq!(
            span.len,
            source_info::SpanLen::ByteLen(dex_reader::types::ClassDef::ITEM_LEN)
        );
        let (_, parser) = &parsers[artifact.sub_artifact_id as usize];
        let at = span.start as usize;
        let class_idx = u32::from_le_bytes(parser.data[at..at + 4].try_into().unwrap());
        let class_def = parser
            .class_defs
            .iter()
            .find(|c| c.class_idx == class_idx)
            .expect("the span is at a class_def_item");
        assert_eq!(class_def.offset, span.start);
        assert_eq!(parser.class_name(class_def).unwrap(), *global.name);
        located += 1;
    }
    // The app's own classes hold statics; the framework's, which it only uses, are not in it.
    assert!(located > 0, "no global is located");
    assert!(
        located < info.program.globals.len(),
        "every global is located"
    );
}

/// Imports a temp file holding `contents`, which must fail; returns the path and error chain.
fn import_apk_of_bytes_fails(name: &str, contents: &[u8]) -> (String, String) {
    let path = std::env::temp_dir().join(format!("ctadl_dex_{name}_{}.apk", std::process::id()));
    std::fs::write(&path, contents).unwrap();
    let result = import_apk(&path);
    let _ = std::fs::remove_file(&path);
    let Err(err) = result else {
        panic!("{name} APK imports");
    };
    (path.display().to_string(), error_text(&err))
}

#[test]
fn import_apk_of_a_missing_file_names_it() {
    let path = std::env::temp_dir().join(format!("ctadl_dex_missing_{}.apk", std::process::id()));
    let Err(err) = import_apk(&path) else {
        panic!("a missing APK imports");
    };
    let chain = error_text(&err);
    assert!(chain.contains("reading APK"), "{chain}");
    assert!(chain.contains(&path.display().to_string()), "{chain}");
}

#[test]
fn import_apk_of_a_non_zip_names_it() {
    let (path, chain) = import_apk_of_bytes_fails("non_zip", b"not a zip at all");
    assert!(chain.contains("parsing APK"), "{chain}");
    assert!(chain.contains(&path), "{chain}");
}

#[test]
fn import_apk_of_an_empty_file_fails() {
    let (path, chain) = import_apk_of_bytes_fails("empty", b"");
    assert!(chain.contains(&path), "{chain}");
}

/// The noto APK, a real multi-dex app.
fn noto_apk() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../xtask/tests/dex/com.noto_54.apk")
}

/// The bytes of `entry` in the noto APK.
fn noto_entry(entry: &str) -> Vec<u8> {
    dex_reader::apk::read_bundle_entry(&noto_apk(), entry).expect("the noto APK has the entry")
}

/// Writes `contents` to a temp file named after `name`, and returns its path.
fn temp_file(name: &str, contents: &[u8]) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("ctadl_dex_{name}_{}", std::process::id()));
    std::fs::write(&path, contents).unwrap();
    path
}

/// Imports `contents` as a dex file.
fn import_dex_bytes(name: &str, contents: &[u8]) -> Result<DexImport, Error> {
    let path = temp_file(&format!("{name}.dex"), contents);
    let result = import_dex(&path);
    let _ = std::fs::remove_file(&path);
    result
}

/// The encoded methods with code of every readable class in `parser`, in file order.
fn methods_with_code<'p>(
    parser: &'p DexParser<'_>,
) -> Vec<(
    &'p dex_reader::types::ClassDef,
    dex_reader::types::EncodedMethod,
    CodeItem,
)> {
    let mut out = Vec::new();
    for class_def in parser.classes() {
        // A class a test has already broken is skipped.
        let Ok(data) = parser.class_data(class_def) else {
            continue;
        };
        for enc in data.direct_methods.iter().chain(&data.virtual_methods) {
            if let Some(code) = parser.method_code(enc).unwrap() {
                out.push((class_def, enc.clone(), code));
            }
        }
    }
    out
}

/// The offset in `dex` of the field index of the first field access in `code`, if it has one.
fn first_field_index(dex: &[u8], code: &CodeItem) -> Option<usize> {
    // iget* .. sput*: 0x52..=0x6d, each with the field index in its second code unit.
    decode_code_item(code)
        .unwrap()
        .into_iter()
        .find_map(|item| {
            let at = code.absolute_offset(&item);
            (0x52..=0x6d).contains(&dex[at]).then_some(at + 2)
        })
}

/// Gives the first field access in a method of `dex` that another method calls directly a field
/// index past the end of `field_ids`. Returns the signatures of that method and of a caller.
fn break_a_called_method(dex: &mut [u8]) -> (String, String) {
    let parser = DexParser::new(dex).unwrap();
    assert!(
        parser.field_ids.len() < 0xffff,
        "0xffff is a valid field index"
    );
    let methods = methods_with_code(&parser);
    // Who calls each method, by method index, with invoke-static or invoke-direct.
    let mut callers: HashMap<u32, u32> = HashMap::new();
    for (_, enc, code) in &methods {
        for item in decode_code_item(code).unwrap() {
            if let DecodedCodeItem::Instruction {
                inst: Instruction::InvokeStatic(f) | Instruction::InvokeDirect(f),
                ..
            } = item
                && f.idx.0 != enc.method_idx
            {
                callers.entry(f.idx.0).or_insert(enc.method_idx);
            }
        }
    }
    let (at, victim, caller) = methods
        .iter()
        .find_map(|(_, enc, code)| {
            let caller = *callers.get(&enc.method_idx)?;
            let at = first_field_index(dex, code)?;
            Some((at, enc.method_idx, caller))
        })
        .expect("some called method accesses a field");
    let sig = |idx: u32| {
        parser
            .method_signature(parser.get_method(idx as usize).unwrap())
            .unwrap()
    };
    let names = (sig(victim), sig(caller));
    dex[at..at + 2].copy_from_slice(&0xffffu16.to_le_bytes());
    names
}

/// Points the `class_data_off` of the first class of `dex` with code (other than `except`)
/// past the end of the file. Returns the class's name and the signatures of its methods.
fn break_a_class(dex: &mut [u8], except: &[String]) -> (String, Vec<String>) {
    let parser = DexParser::new(dex).unwrap();
    let (class_def, _, _) = methods_with_code(&parser)
        .into_iter()
        .find(|(c, _, _)| !except.contains(&parser.class_name(c).unwrap()))
        .expect("a class with code");
    let name = parser.class_name(class_def).unwrap();
    let data = parser.class_data(class_def).unwrap();
    let sigs = data
        .direct_methods
        .iter()
        .chain(&data.virtual_methods)
        .map(|enc| {
            parser
                .method_signature(parser.get_method(enc.method_idx as usize).unwrap())
                .unwrap()
        })
        .collect();
    let at = class_def.offset as usize + 24;
    let past = u32::try_from(dex.len()).unwrap() + 16;
    dex[at..at + 4].copy_from_slice(&past.to_le_bytes());
    (name, sigs)
}

/// Gives the first class of `dex` with code (other than `except`) a new `class_data_item` at
/// the end of the file, with one direct method whose index is past the end of `method_ids`.
/// Returns the class's name.
fn give_a_class_a_bad_method_index(dex: &mut Vec<u8>, except: &[String]) -> String {
    let parser = DexParser::new(dex).unwrap();
    let (class_def, _, _) = methods_with_code(&parser)
        .into_iter()
        .find(|(c, _, _)| !except.contains(&parser.class_name(c).unwrap()))
        .expect("a class with code");
    let name = parser.class_name(class_def).unwrap();
    let at = class_def.offset as usize + 24;
    let data_off = u32::try_from(dex.len()).unwrap();
    // static, instance, direct, virtual counts; then method_idx_diff 0x0fff_ffff (ULEB128),
    // access flags 0, code_off 0.
    dex.extend_from_slice(&[0, 0, 1, 0, 0xff, 0xff, 0xff, 0x7f, 0, 0]);
    dex[at..at + 4].copy_from_slice(&data_off.to_le_bytes());
    let file_size = u32::try_from(dex.len()).unwrap();
    dex[0x20..0x24].copy_from_slice(&file_size.to_le_bytes());
    name
}

/// The statement count of each function with a body, by name.
fn bodies(program: &Program) -> std::collections::BTreeMap<String, usize> {
    program
        .functions
        .iter()
        .filter(|f| !f.blocks.is_empty())
        .map(|f| (f.name.clone(), statement_count(f)))
        .collect()
}

/// The names in the `CTADL0112.code-dropped` notification for `kind`, which must be the
/// only one of its kind.
fn dropped_names(notifications: &Notifications, kind: &str) -> Vec<String> {
    use ctadl_import::notifications::{descriptor_id, property, property_u64};
    let found: Vec<_> = notifications
        .notifications()
        .iter()
        .filter(|n| descriptor_id(n) == Some("CTADL0112.code-dropped"))
        .filter(|n| n.message.id.as_deref() == Some(kind))
        .collect();
    assert_eq!(found.len(), 1, "one notification of dropped {kind}");
    let names: Vec<String> = property(found[0], "dropped")
        .and_then(|d| d.as_array())
        .expect("a dropped list")
        .iter()
        .map(|d| d["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(property_u64(found[0], "count"), Some(names.len() as u64));
    names
}

/// The function named `name`.
fn function<'p>(program: &'p Program, name: &str) -> &'p FunctionData {
    program
        .functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("no function {name}"))
}

/// Whether `f` calls `callee` directly.
fn calls(f: &FunctionData, callee: &str) -> bool {
    f.blocks.iter_enumerated().any(|(_, b)| {
        b.statements.iter().any(|s| {
            matches!(&s.kind, StatementKind::CallAssign {
                style: CallStyle::DirectCall { call_edges: CallEdges::Explicit(edges) },
                ..
            } if edges.iter().any(|e| e == callee))
        })
    })
}

/// A method whose lowering fails is imported without a body, calls to it still reach it, every
/// other method is lowered as without the error, and one notification names it.
#[test]
fn one_bad_method_drops_only_its_body() {
    let clean = noto_entry("classes2.dex");
    let mut dex = clean.clone();
    let (victim, caller) = break_a_called_method(&mut dex);
    let clean = import_dex_bytes("clean", &clean).expect("the clean dex imports");
    let broken = import_dex_bytes("bad_method", &dex).expect("the dex imports");
    let program = &broken.program_info.program;
    program.verify().expect("the program verifies");

    let f = function(program, &victim);
    assert_eq!(f.blocks.len(), 1, "{victim} has empty_body's one block");
    assert_eq!(statement_count(f), 0);
    assert!(
        calls(function(program, &caller), &victim),
        "{caller} calls {victim}"
    );

    let mut expected = bodies(&clean.program_info.program);
    expected.insert(victim.clone(), 0);
    assert_eq!(bodies(program), expected);
    assert_eq!(dropped_names(&broken.notifications, "methods"), [victim]);
}

/// A class that cannot be read is left out, and so is a method whose index is out of bounds;
/// the rest of the dex file imports as without the errors.
#[test]
fn a_bad_class_is_left_out_and_the_rest_imports() {
    let clean = noto_entry("classes2.dex");
    let mut dex = clean.clone();
    let (bad_class, sigs) = break_a_class(&mut dex, &[]);
    let bad_index = give_a_class_a_bad_method_index(&mut dex, std::slice::from_ref(&bad_class));
    let bad_index_sigs: Vec<String> = {
        let parser = DexParser::new(&clean).unwrap();
        let class_def = parser
            .classes()
            .find(|c| parser.class_name(c).unwrap() == bad_index)
            .unwrap();
        let data = parser.class_data(class_def).unwrap();
        data.direct_methods
            .iter()
            .chain(&data.virtual_methods)
            .map(|enc| {
                parser
                    .method_signature(parser.get_method(enc.method_idx as usize).unwrap())
                    .unwrap()
            })
            .collect()
    };
    let clean = import_dex_bytes("clean2", &clean).expect("the clean dex imports");
    let broken = import_dex_bytes("bad_class", &dex).expect("the dex imports");
    let program = &broken.program_info.program;
    program.verify().expect("the program verifies");

    let mut expected = bodies(&clean.program_info.program);
    for sig in sigs.iter().chain(&bad_index_sigs) {
        expected.remove(sig);
    }
    assert_eq!(bodies(program), expected);
    assert_eq!(dropped_names(&broken.notifications, "classes"), [bad_class]);
    let methods = dropped_names(&broken.notifications, "methods");
    assert_eq!(methods.len(), 1);
    assert!(
        methods[0].starts_with("method_ids[268435455]"),
        "{methods:?}"
    );
}

/// Methods dropped in an order that is not sorted are reported with the smallest names as
/// examples.
#[test]
fn dropped_methods_are_reported_smallest_first() {
    use ctadl_import::notifications::{CODE_DROPPED, text};
    let mut dex = noto_entry("classes2.dex");
    // Gives every method with a field access a field index past the end of `field_ids`, and
    // collects their signatures in file order, the order the import meets them.
    let met: Vec<String> = {
        let parser = DexParser::new(&dex).unwrap();
        assert!(
            parser.field_ids.len() < 0xffff,
            "0xffff is a valid field index"
        );
        let mut met = Vec::new();
        let mut at = Vec::new();
        for (_, enc, code) in methods_with_code(&parser) {
            if let Some(i) = first_field_index(&dex, &code) {
                met.push(
                    parser
                        .method_signature(parser.get_method(enc.method_idx as usize).unwrap())
                        .unwrap(),
                );
                at.push(i);
            }
        }
        for i in at {
            dex[i..i + 2].copy_from_slice(&0xffffu16.to_le_bytes());
        }
        met
    };
    let mut sorted = met.clone();
    sorted.sort_unstable();
    assert_ne!(met[..3], sorted[..3], "the import meets them unsorted");

    let broken = import_dex_bytes("unsorted_drops", &dex).expect("the dex imports");
    let found: Vec<_> = broken.notifications.of(&CODE_DROPPED).collect();
    assert_eq!(
        text(found[0]),
        format!(
            "{} method(s) could not be lowered and were imported without a body, such as {}, ...",
            sorted.len(),
            sorted[..3].join(", ")
        )
    );
    assert_eq!(dropped_names(&broken.notifications, "methods"), sorted);
}

/// In a multi-dex APK, a bad method in the first dex file neither stops the second nor loses
/// the first's other methods.
#[test]
fn a_bad_method_in_one_dex_of_an_apk_keeps_the_others() {
    use std::io::Write;
    let first = noto_entry("classes2.dex");
    let second = noto_entry("classes.dex");
    let mut broken_first = first.clone();
    let (victim, _) = break_a_called_method(&mut broken_first);
    let write = |name: &str, first: &[u8]| {
        let path =
            std::env::temp_dir().join(format!("ctadl_dex_{name}_{}.apk", std::process::id()));
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (entry, contents) in [("classes.dex", first), ("classes2.dex", &second[..])] {
            zip.start_file(entry, options).unwrap();
            zip.write_all(contents).unwrap();
        }
        zip.finish().unwrap();
        path
    };
    let import = |name: &str, first: &[u8]| {
        let path = write(name, first);
        let result = import_apk(&path);
        let _ = std::fs::remove_file(&path);
        result
    };
    let clean = import("clean_apk", &first).expect("the clean APK imports");
    let broken = import("bad_method_apk", &broken_first).expect("the APK imports");
    assert_eq!(broken.dex_count, 2);
    broken
        .program_info
        .program
        .verify()
        .expect("the program verifies");

    let mut expected = bodies(&clean.program_info.program);
    expected.insert(victim.clone(), 0);
    assert_eq!(bodies(&broken.program_info.program), expected);
    assert_eq!(dropped_names(&broken.notifications, "methods"), [victim]);
}

/// A body of the code units `prefix`, `sites` `invoke-custom {}`s, then `return-void`.
fn invoke_custom_code(prefix: &[u16], sites: usize) -> CodeItem {
    let mut insns = prefix.to_vec();
    for _ in 0..sites {
        insns.extend([0x00fc, 0, 0]);
    }
    insns.push(0x000e);
    CodeItem {
        insns,
        ..dummy_code_item()
    }
}

/// Imports `files` through [`Importer::finish`], dex file after dex file, lowering each method on
/// its own [`Context`] as [`Importer::process`] does. Each file is a list of methods `()V`, as
/// their class, name and count of `invoke-custom`s; each body begins with the code units
/// `prefix`.
fn import_invoke_custom(
    merged: merged::MergedClasses,
    prefix: &[u16],
    files: &[Vec<(&str, &str, usize)>],
) -> Notifications {
    let mut importer = Importer::new(merged, Default::default(), Default::default());
    let mut builders = ProgramInfoBuilder::new(VirtualMethodTable::new_java());
    for (i, methods) in files.iter().enumerate() {
        let key = ArtifactKey {
            path: format!("classes{i}.dex"),
            sub_artifact_id: i.try_into().unwrap(),
            hash: Vec::new(),
            encoding: source_info::ArtifactEncoding::Binary,
        };
        let mut batch = Vec::new();
        for &(class, name, sites) in methods {
            let sig = format!("{class}->{name}()V");
            let fidx = builders.program.new_function();
            builders.program[fidx].name = sig.clone();
            let clones = importer.plan_clones(&mut builders, &sig, (class, name, "()V"));
            let job = Job {
                fidx,
                empty_union: importer
                    .merged
                    .class(class)
                    .is_some_and(|c| c.empties_union(&sig)),
                sig,
                class: class.to_string(),
                code: invoke_custom_code(prefix, sites),
                params: Default::default(),
                enclosing: Default::default(),
                clones,
                specializations: Vec::new(),
            };
            let mut ctx = Context::for_file(
                Arc::clone(&importer.merged),
                Arc::clone(&importer.keyed),
                Arc::clone(&importer.resolution),
            );
            let lowered = ctx
                .lower_job(&dummy_parser(), &job)
                .expect("the job lowers");
            batch.push((Ok(lowered), HashSet::new()));
        }
        importer.place(batch, &key, &mut None, &mut builders, &mut HashSet::new());
    }
    importer.finish(builders).unwrap().1
}

/// The one invoke-custom notification in `notes`: its text and its `calls` and `methods`.
fn invoke_custom_notification(notes: &Notifications) -> (String, u64, u64) {
    use ctadl_import::notifications::{self, INVOKE_CUSTOM_WITHOUT_TARGET};
    let found: Vec<_> = notes.of(&INVOKE_CUSTOM_WITHOUT_TARGET).collect();
    assert_eq!(found.len(), 1, "{notes:?}");
    let n = found[0];
    assert_eq!(serde_json::to_value(n).unwrap()["level"], "warning");
    (
        notifications::text(n).to_string(),
        notifications::property_u64(n, "calls").unwrap(),
        notifications::property_u64(n, "methods").unwrap(),
    )
}

/// The invoke-custom call sites of every dex file of an import make one warning, with their
/// totals and the three smallest signatures among the methods that hold them, whatever the order
/// the methods and the files are lowered in. Without any there is no notification.
#[test]
fn invoke_custom_sites_make_one_notification_per_import() {
    let files = vec![
        vec![("La;", "b", 2), ("La;", "a", 0)],
        vec![("Lc;", "d", 1), ("Lb;", "x", 3), ("Lz;", "z", 1)],
    ];
    let expected = (
        "7 invoke-custom call(s) in 4 method(s), such as La;->b()V, Lb;->x()V, Lc;->d()V, have \
         no target; each does nothing"
            .to_string(),
        7,
        4,
    );
    let notes = import_invoke_custom(Default::default(), &[], &files);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(invoke_custom_notification(&notes), expected);

    let reversed: Vec<Vec<_>> = files
        .iter()
        .rev()
        .map(|f| f.iter().rev().copied().collect())
        .collect();
    let notes = import_invoke_custom(Default::default(), &[], &reversed);
    assert_eq!(invoke_custom_notification(&notes), expected);

    let none = vec![vec![("La;", "a", 0)], vec![("Lb;", "b", 0)]];
    let notes = import_invoke_custom(Default::default(), &[], &none);
    assert!(notes.is_empty(), "{notes:?}");
}

/// A merged method's clones lower its body again, once per class id; its call sites still count
/// once, whether or not the merged method itself is emptied, and whether the clones are copied
/// from one lowering of the body or each lowered in full.
#[test]
fn invoke_custom_in_a_merged_method_counts_once() {
    // `new-instance v0, type@0`: the type cannot be read, so the clones are lowered in full.
    let unreadable_new_instance: &[u16] = &[0x0022, 0x0000];
    for closed in [false, true] {
        for prefix in [&[][..], unreadable_new_instance] {
            let merged =
                merged::MergedClasses::one_switching("Lm;", "Lm;->f()V", &[0, 1, 2], closed);
            let notes = import_invoke_custom(merged, prefix, &[vec![("Lm;", "f", 2)]]);
            let (text, calls, methods) = invoke_custom_notification(&notes);
            assert_eq!(
                (calls, methods),
                (2, 1),
                "closed: {closed}, prefix: {prefix:?}: {text}"
            );
            assert!(text.contains("such as Lm;->f()V,"), "{text}");
        }
    }
}

/// Each instruction's span covers the whole instruction, the one before a payload too.
#[test]
fn an_instruction_span_is_as_long_as_the_instruction() {
    let parser = parser_with_method_handle_invoke();
    let code = CodeItem {
        code_off: 0x100,
        insns: vec![
            0x001a, 0x0002, // 0: const-string v0, "invoke" (4 bytes)
            0x106e, 0x0000, 0x0000, // 2: invoke-virtual {v0}, method 0 (6 bytes)
            0x002b, 0x0005, 0x0000, // 5: packed-switch v0, +5 (6 bytes)
            0x000e, // 8: return-void (2 bytes)
            0x0000, // 9: nop, aligning the payload (2 bytes)
            0x0100, 0x0000, 0x0000, 0x0000, // 10: packed-switch-payload, no targets
        ],
        ..dummy_code_item()
    };
    let mut ctx = Context::new();
    ctx.lower_code(
        &parser,
        &code,
        &mut FunctionData::default(),
        &HashMap::new(),
    )
    .unwrap();
    let insns = 0x100 + 16;
    assert_eq!(
        ctx.spans,
        [
            (insns, 4),
            (insns + 4, 6),
            (insns + 10, 6),
            (insns + 16, 2),
            (insns + 18, 2),
        ]
    );
}

/// The keyed-lookup fixture (`tests/fixtures/keyed`): each function's printed body, by name, and
/// the import's notifications.
fn keyed_fixture() -> (std::collections::BTreeMap<String, String>, Notifications) {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/keyed/keyed.dex");
    let import = import_dex(&path).expect("the fixture imports");
    let bodies = import
        .program_info
        .program
        .functions
        .iter()
        .map(|f| (f.name.clone(), f.to_string()))
        .collect();
    (bodies, import.notifications)
}

/// A constant-key call reaches a specialization narrowed to its key, all the way down the
/// lookup; an unknown key still reaches the general lookup.
#[test]
fn constant_key_calls_reach_specializations() {
    let (bodies, _) = keyed_fixture();
    let body = |name: &str| {
        bodies
            .get(name)
            .unwrap_or_else(|| panic!("no function {name}: {:#?}", bodies.keys()))
            .as_str()
    };
    assert!(
        body("Lkeyed/Di;->useB()Ljava/lang/String;")
            .contains("direct-call Lkeyed/Di;->get$key1(I)Ljava/lang/Object;")
    );
    assert!(
        body("Lkeyed/Di;->get$key1(I)Ljava/lang/Object;")
            .contains("direct-call Lkeyed/Di;->dispatch$key1(I)Ljava/lang/Object;")
    );
    assert!(
        body("Lkeyed/Di;->dispatch$key1(I)Ljava/lang/Object;")
            .contains("direct-call Lkeyed/Di;->table0$key1(I)Ljava/lang/Object;")
    );
    let case = body("Lkeyed/Di;->table0$key1(I)Ljava/lang/Object;");
    assert!(case.contains("Lkeyed/B;"), "{case}");
    assert!(
        !case.contains("Lkeyed/A;") && !case.contains("get"),
        "{case}"
    );
    // Key 2 is an alias: its case looks up key 0x100, in table 1.
    assert!(
        body("Lkeyed/Di;->table0$key2(I)Ljava/lang/Object;")
            .contains("direct-call Lkeyed/Di;->get$key256(I)Ljava/lang/Object;")
    );
    assert!(
        body("Lkeyed/Di;->dispatch$key256(I)Ljava/lang/Object;")
            .contains("direct-call Lkeyed/Di;->table1$key256(I)Ljava/lang/Object;")
    );
    // An unknown key: the general lookup, whose body is unchanged.
    assert!(
        body("Lkeyed/Di;->useUnknown(I)Ljava/lang/String;")
            .contains("direct-call Lkeyed/Di;->get(I)Ljava/lang/Object;")
    );
    let general = body("Lkeyed/Di;->table0(I)Ljava/lang/Object;");
    assert!(
        general.contains("Lkeyed/A;") && general.contains("Lkeyed/B;"),
        "{general}"
    );
}

/// A key function that passes on a value computed from its key, as a recursive encoder does, is
/// specialized for the constant it is called with, but its recursive call stays general: each
/// level would otherwise ask for a new specialization.
#[test]
fn a_computed_key_is_not_followed() {
    let (bodies, _) = keyed_fixture();
    let enc = &bodies["Lkeyed/Di;->enc$key1000(I)V"];
    assert!(enc.contains("direct-call Lkeyed/Di;->enc(I)V"), "{enc}");
    let specialized: Vec<_> = bodies.keys().filter(|n| n.contains("enc$key")).collect();
    assert_eq!(specialized, ["Lkeyed/Di;->enc$key1000(I)V"]);
}

/// The assembler pads a switch payload to a 4-byte boundary with a `nop`, which can land after
/// a `return` in the same basic block. The block still returns what the `return` returns.
#[test]
fn a_return_before_payload_padding_keeps_its_value() {
    let (bodies, _) = keyed_fixture();
    // The overflow table's last case, B, is the one the padding follows.
    let overflow = &bodies["Lkeyed/Di;->overflow(II)Ljava/lang/Object;"];
    assert!(
        overflow.contains("java<Lkeyed/B;>")
            && !overflow.contains("return <const: []>, <const: []>"),
        "{overflow}"
    );
}

/// A call to a massive dispatcher with an unknown key is dropped -- lowered with no target --
/// rather than bringing every object the dispatcher builds to its result; a constant key still
/// reaches its specialization. The import warns once per dispatcher, with the count of dropped
/// calls and the smallest caller.
#[test]
fn an_unknown_key_call_to_a_massive_dispatcher_is_dropped() {
    use ctadl_import::notifications::{self, MASSIVE_DISPATCHER_CALLS_DROPPED};
    let (bodies, notes) = keyed_fixture();
    for caller in [
        "Lkeyed/Di;->useBigUnknown(I)Ljava/lang/Object;",
        "Lkeyed/Di;->twiceBigUnknown(I)Ljava/lang/Object;",
    ] {
        let unknown = &bodies[caller];
        assert!(!unknown.contains("Lkeyed/Di;->big"), "{unknown}");
    }
    assert!(
        bodies["Lkeyed/Di;->useBig()Ljava/lang/Object;"]
            .contains("direct-call Lkeyed/Di;->big$key1(I)Ljava/lang/Object;")
    );
    // A small dispatcher's unknown-key call stays.
    assert!(
        bodies["Lkeyed/Di;->useUnknown(I)Ljava/lang/String;"]
            .contains("direct-call Lkeyed/Di;->get(I)Ljava/lang/Object;")
    );

    let found: Vec<_> = notes.of(&MASSIVE_DISPATCHER_CALLS_DROPPED).collect();
    assert_eq!(found.len(), 1, "{notes:?}");
    let n = found[0];
    assert_eq!(serde_json::to_value(n).unwrap()["level"], "warning");
    assert_eq!(
        notifications::text(n),
        "Lkeyed/Di;->big(I)Ljava/lang/Object; is a massive key dispatcher; 3 call(s) to it with \
         an unknown key, or one it is not specialized for, were dropped (unsound by design) and \
         do nothing, such as the one in Lkeyed/Di;->twiceBigUnknown(I)Ljava/lang/Object;"
    );
    assert_eq!(notifications::property_u64(n, "calls"), Some(3));
}

/// An extern stub's formals line up with the actuals of every call to it, as a defined method's
/// do: the receiver first unless the call is `invoke-static`, two for a `long` or `double`, and
/// `Shared` for every reference, arrays included. Models name formals by index and obey their
/// types, so a stub whose formals are shifted gives a model the wrong parameter's type.
#[test]
fn an_extern_stub_has_a_formal_per_argument_register() {
    use std::collections::{BTreeMap, HashSet};
    let dex = noto_entry("classes.dex");
    let parser = DexParser::new(&dex).unwrap();
    let defined: HashSet<String> = parser
        .classes()
        .map(|c| parser.class_name(c).unwrap())
        .collect();
    let imported = import_dex_bytes("externs", &dex).expect("the dex imports");
    let program = &imported.program_info.program;

    // Every call of a method no class here defines, with the number of actuals it passes.
    let mut actuals: BTreeMap<String, HashSet<usize>> = BTreeMap::new();
    for f in program.functions.iter() {
        for (_, b) in f.blocks.iter_enumerated() {
            for s in &b.statements {
                let StatementKind::CallAssign { style, args, .. } = &s.kind else {
                    continue;
                };
                let (name, n) = match style {
                    CallStyle::DirectCall {
                        call_edges: CallEdges::Explicit(edges),
                    } if edges.len() == 1 => (edges.iter().next().unwrap().to_string(), args.len()),
                    CallStyle::JavaCall { method, .. } => (
                        format!(
                            "{}->{}{}",
                            method.cls, method.simple_name, method.descriptor
                        ),
                        args.len() + 1,
                    ),
                    _ => continue,
                };
                let cls = name.split("->").next().unwrap();
                if !defined.contains(cls) {
                    actuals.entry(name).or_default().insert(n);
                }
            }
        }
    }
    assert!(!actuals.is_empty(), "the dex calls externs");
    for (name, ns) in &actuals {
        let params = function(program, name).params.parameters.len();
        assert_eq!(
            ns.iter().copied().collect::<Vec<_>>(),
            [params],
            "{name}: formals vs actuals"
        );
    }

    // The check above covers both: an instance method with a `long` or `double` argument.
    assert!(
        actuals.keys().any(|n| {
            let args = n.split(['(', ')']).nth(1).unwrap();
            !function(program, n).params.parameters.is_empty()
                && (args.starts_with('J') || args.starts_with('D'))
                && actuals[n].iter().all(|k| *k > 2)
        }),
        "the dex calls an instance extern whose first argument is wide"
    );
    // An array argument is a reference.
    let array = actuals
        .keys()
        .find(|n| n.contains("([B)"))
        .expect("the dex calls an extern taking a byte array");
    let f = function(program, array);
    assert!(
        f.params
            .parameters
            .iter()
            .all(|p| *p == ParameterType::Shared),
        "{array}: {:?}",
        f.params.parameters
    );
}
