//! EXPERIMENT (native-index-validation): `ctadl stub-natives`, the skeleton of a flowy file that
//! summarizes the native code behind a Java import's `native` methods.
//!
//! It writes one empty `def` per `native` method, with the parameters laid out as the Java front
//! end numbers them, and a model file of `bridge` rules that joins each Java method to its `def`.
//! Whoever fills in the bodies never works out a slot layout or a name.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use ctadl_import::{SourceInfoMode, load_import};
use ctadl_ir::cir::call::{Dispatch, VirtualMethodTable};
use ctadl_ir::cir::{Exp, PathSegment, ProgramInfo, StatementKind};

use crate::error::Error;
use crate::languages::jni::{self, SlotModel};
use crate::project::{ArtifactImport, ArtifactLanguage};

/// What [`stub_natives`] wrote.
pub struct Stubs {
    /// The flowy file.
    pub flowy: String,
    /// The model file of `bridge` rules, to pass to `ctadl index --models`.
    pub bridge: String,
    /// How many `native` methods the import declares.
    pub natives: usize,
    /// How many were left out because their descriptor could not be read.
    pub skipped: usize,
}

const HEADER: &str = r#"// Data-flow summaries of the native code behind the `native` methods of import '{IMPORT}'.
// Written by `ctadl stub-natives`; fill in the bodies. Check the file as you go:
//
//   ctadl check THIS_FILE          every error, every statement that does nothing, and the
//                                  flows each function ended up with
//
// Each `def` stands for one native method. Its parameters are the Java arguments in the slots
// the Java import uses (`this` first for an instance method; a long or double takes two, `aN`
// and `aN_hi`). Do not rename a `def` or change its parameters: the bridge file joins on them.
//
// An object or array parameter is `shared`: the caller sees a write to its value (`aN.#value`).
// A primitive, a long handle included, is not: it is the callee's own copy, so only a field
// below it (`aN.st`) reaches the caller. `ctadl check` warns about a write that cannot.
//
// Write only the flows a caller can see: between parameters, what is under them, and the return.
//
//   r = value(a0);  return r;              the result is computed from a0
//   r = value(a1), value(a1."[]");         read an array or string: the bare variable and "[]"
//   a2.#value = value(a1), value(a1."[]"); write an output array: assign `.#value`, never `a2 =`
//   a0.st = value(a1);                     keep data in native state behind a handle
//   r = value(a0.st);  return r;           read it back in another function
//   a0."<Lpkg/Cls;->field:J>".st = ...     a Java field of an object argument, quoted, spelled
//                                          as the Java import spells it
//   r.st = value(a0);  return r;           state behind a handle the function returns
//
// A function that moves no data keeps its empty body.
"#;

/// The types of a Java method's slots, `this` included, and whether it returns a value.
struct Signature {
    /// `(parameter name, type descriptor)` per slot.
    slots: Vec<(String, String)>,
    returns: bool,
}

fn signature(descriptor: &str, is_static: bool, slots: SlotModel) -> Option<Signature> {
    let params = jni::descriptor_params(descriptor)?;
    let ret = descriptor.rsplit_once(')')?.1;
    let mut out = Vec::new();
    if !is_static {
        out.push(("this".to_string(), "the receiver".to_string()));
    }
    for (n, ty) in params.iter().enumerate() {
        out.push((format!("a{n}"), ty.to_string()));
        if slots == SlotModel::Register && matches!(*ty, "J" | "D") {
            out.push((format!("a{n}_hi"), format!("{ty}, second slot")));
        }
    }
    Some(Signature {
        slots: out,
        returns: ret != "V",
    })
}

/// A string as a Portcullis literal.
fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The skeleton for the `native` methods of `import`, a Java import.
///
/// The methods are those of `import` and of every Java import under it, so naming an `.xapk`
/// covers its split APKs. A sub-import in another language (a native library) is not read.
pub fn stub_natives(import: &ArtifactImport) -> Result<Stubs, Error> {
    let tables: Vec<_> = java_programs(import)?
        .into_iter()
        .map(|(info, slots)| (info.vmt, slots))
        .collect();
    Ok(stubs_for(&import.name, &tables))
}

/// The programs of `import` and of every Java import under it, each with its front end's slot
/// model.
fn java_programs(import: &ArtifactImport) -> Result<Vec<(ProgramInfo, SlotModel)>, Error> {
    let is_java = |i: &ArtifactImport| {
        use ArtifactLanguage::*;
        matches!(i.language, Jvm | Jar | Dex | Apk | Xapk)
    };
    let mut imports = vec![import.clone()];
    for (_, sub) in super::walk_sub_imports(import) {
        imports.push(sub?);
    }
    let mut programs = Vec::new();
    for i in imports.iter().filter(|i| is_java(i)) {
        // An `.xapk` has no code of its own: its splits hold it.
        if i.language == ArtifactLanguage::Xapk && !i.sub_imports.is_empty() {
            continue;
        }
        let info = load_import(i, SourceInfoMode::Skip)?;
        programs.push((info, SlotModel::for_language(i.language)));
    }
    Ok(programs)
}

/// The `def` [`stub_natives`] writes for one `native` method.
pub struct NativeStub {
    /// The `def`'s name: the method's JNI symbol.
    pub def: String,
    /// The Java method's full name.
    pub method: String,
    pub is_static: bool,
    /// `(parameter name, type descriptor)` per slot.
    pub slots: Vec<(String, String)>,
    pub returns: bool,
}

/// What `ctadl check --against` compares a flowy file with.
pub struct AppFacts {
    /// Every field the Java code loads or stores through.
    pub fields: HashSet<String>,
    /// The `def` each `native` method should have.
    pub stubs: Vec<NativeStub>,
}

/// The fields and the expected stubs of `import` and of every Java import under it.
pub fn app_facts(import: &ArtifactImport) -> Result<AppFacts, Error> {
    let programs = java_programs(import)?;
    let mut fields = HashSet::new();
    for (info, _) in &programs {
        for function in info.program.functions.iter() {
            for block in function.blocks.iter() {
                for statement in block.statements.iter() {
                    let StatementKind::Assign { dest, sources } = &statement.kind else {
                        continue;
                    };
                    let reads = sources.iter().filter_map(|e| match e {
                        Exp::Path(ap) => Some(ap),
                        _ => None,
                    });
                    for ap in std::iter::once(dest).chain(reads) {
                        for segment in &ap.segments {
                            if let PathSegment::Field(name) = segment {
                                let name: &str = name.as_ref();
                                if !fields.contains(name) {
                                    fields.insert(name.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let tables: Vec<_> = programs
        .into_iter()
        .map(|(info, slots)| (info.vmt, slots))
        .collect();
    let (stubs, _) = native_stubs(&tables);
    Ok(AppFacts { fields, stubs })
}

/// The stubs for the `native` methods of some method tables, in the order they are written, and
/// how many methods were left out because their descriptor could not be read. A method two
/// tables declare is stubbed once.
fn native_stubs(tables: &[(VirtualMethodTable, SlotModel)]) -> (Vec<NativeStub>, usize) {
    let mut rows: Vec<(&str, &str, &str, &str, bool, SlotModel)> = Vec::new();
    for (vmt, slot_model) in tables {
        let Dispatch::Java { natives, .. } = &vmt.dispatch else {
            continue;
        };
        for (cls, name, sig, method, is_static) in natives {
            rows.push((cls, name, sig, method, *is_static, *slot_model));
        }
    }
    rows.sort_by_key(|r| (r.0, r.1, r.2, r.3));
    rows.dedup_by_key(|r| r.3);
    // A method whose class has another native of its name takes the long JNI name.
    let mut overloads: HashMap<(&str, &str), usize> = HashMap::new();
    for (cls, name, ..) in &rows {
        *overloads.entry((cls, name)).or_default() += 1;
    }
    let mut stubs = Vec::new();
    let mut skipped = 0;
    for (cls, name, sig, method, is_static, slot_model) in &rows {
        let class_internal = jni::internal_class_name(cls);
        let Some(signature) = signature(sig, *is_static, *slot_model) else {
            skipped += 1;
            continue;
        };
        let def = match (overloads[&(*cls, *name)], jni::param_descriptor(sig)) {
            (n, Some(params)) if n > 1 => jni::long_name(class_internal, name, &params),
            _ => jni::short_name(class_internal, name),
        };
        stubs.push(NativeStub {
            def,
            method: method.to_string(),
            is_static: *is_static,
            slots: signature.slots,
            returns: signature.returns,
        });
    }
    (stubs, skipped)
}

/// [`stub_natives`] for the method tables of the imports under one named `import_name`, each
/// with its front end's slot model. A method two tables declare is stubbed once.
fn stubs_for(import_name: &str, tables: &[(VirtualMethodTable, SlotModel)]) -> Stubs {
    let (stubs, skipped) = native_stubs(tables);
    let mut flowy = HEADER.replace("{IMPORT}", import_name);
    let mut bridge = format!(
        "// Joins the `native` methods of import '{}' to their flowy summaries.\n\
         // Written by `ctadl stub-natives`; pass it to `ctadl index --models`.\n",
        import_name
    );
    for NativeStub {
        def,
        method,
        is_static,
        slots,
        returns,
    } in &stubs
    {
        let _ = writeln!(
            flowy,
            "\n// {method}{}",
            if *is_static { "  (static)" } else { "" }
        );
        for (param, ty) in slots {
            let _ = writeln!(flowy, "//   {param}: {ty}");
        }
        let params: Vec<String> = slots
            .iter()
            .map(|(param, ty)| {
                // A reference is shared whole, so a write to its `.#value` reaches the caller.
                if ty.starts_with(['L', '[']) || param == "this" {
                    format!("{param} shared")
                } else {
                    param.clone()
                }
            })
            .collect();
        let _ = writeln!(
            flowy,
            "def {def}({}){} {{\ns:\n  return{};\n}}",
            params.join(", "),
            if *returns { ": 1" } else { "" },
            if *returns { " 0" } else { "" },
        );
        let mut heads: Vec<String> = (0..slots.len())
            .map(|i| format!("bridge(F::arg({i}) <-> G::arg({i}))"))
            .collect();
        if *returns {
            heads.push("bridge(F::return <- G::return)".to_string());
        }
        if !heads.is_empty() {
            let _ = writeln!(
                bridge,
                "\n{} :-\n  fun(F), F = {},\n  fun(G), G = {};",
                heads.join(",\n  "),
                quoted(method),
                quoted(def)
            );
        }
    }
    Stubs {
        flowy,
        bridge,
        natives: stubs.len() + skipped,
        skipped,
    }
}

#[cfg(test)]
mod tests {
    use ctadl_ir::cir::call::{JavaClass, JavaMethod, JavaSignature, JavaSimpleName};

    use super::*;

    fn java(natives: &[(&str, &str, &str, bool)]) -> VirtualMethodTable {
        VirtualMethodTable::new(Dispatch::Java {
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
                        JavaMethod(format!("{cls}->{name}{descriptor}").as_str().into()),
                        *is_static,
                    )
                })
                .collect(),
        })
    }

    /// The stub file compiles as flowy with no error or warning, and each `def` has the slots
    /// the front end gives the method: a wide parameter is two under Dex and one under the JVM,
    /// an instance method starts with `this`, and an overloaded name takes the long JNI name.
    #[test]
    fn stubs_compile_and_follow_the_slot_model() {
        let vmt = java(&[
            ("Lp/C;", "f", "(J[B)I", true),
            ("Lp/C;", "g", "(Ljava/lang/String;)V", false),
            ("Lp/C;", "h", "(I)V", true),
            ("Lp/C;", "h", "(D)V", true),
        ]);
        let dex = stubs_for("app", &[(vmt.clone(), SlotModel::Register)]);
        assert_eq!((dex.natives, dex.skipped), (4, 0));
        for def in [
            "def Java_p_C_f(a0, a0_hi, a1 shared): 1 {",
            "def Java_p_C_g(this shared, a0 shared) {",
            "def Java_p_C_h__I(a0) {",
            "def Java_p_C_h__D(a0, a0_hi) {",
        ] {
            assert!(
                dex.flowy.contains(def),
                "missing `{def}` in:\n{}",
                dex.flowy
            );
        }
        let check = ctadl_flowy::check::check_source("stubs", &dex.flowy);
        assert!(check.diagnostics.is_empty(), "{:?}", check.diagnostics);
        assert_eq!(check.functions.len(), 4);
        assert!(dex.bridge.contains(
            "bridge(F::arg(0) <-> G::arg(0)),\n  bridge(F::arg(1) <-> G::arg(1)),\n  \
             bridge(F::arg(2) <-> G::arg(2)),\n  bridge(F::return <- G::return) :-\n  \
             fun(F), F = \"Lp/C;->f(J[B)I\",\n  fun(G), G = \"Java_p_C_f\";"
        ));

        let jvm = stubs_for("app", &[(vmt.clone(), SlotModel::Argument)]);
        assert!(jvm.flowy.contains("def Java_p_C_f(a0, a1 shared): 1 {"));

        // Two splits: a method both declare is stubbed once, and an overload in another split
        // still gives both the long name.
        let split = java(&[("Lp/C;", "f", "(J[B)I", true), ("Lp/C;", "g", "(I)V", true)]);
        let both = stubs_for(
            "app",
            &[(vmt, SlotModel::Register), (split, SlotModel::Register)],
        );
        assert_eq!(both.natives, 5);
        assert_eq!(both.flowy.matches("def Java_p_C_f(").count(), 1);
        assert!(both.flowy.contains("def Java_p_C_g__Ljava_lang_String_2("));
        assert!(both.flowy.contains("def Java_p_C_g__I(a0) {"));
    }
}
