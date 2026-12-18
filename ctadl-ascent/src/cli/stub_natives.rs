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
    /// How many were left out because no absorbing result names them, when results were read.
    pub unreached: Option<usize>,
    /// How many stubs name the library function that implements them, when libraries were read.
    pub implemented: Option<usize>,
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

const REACHED_NOTE: &str = r#"//
// Only the methods an absorbing query's taint reaches are here, those the results of
// `ctadl stub-natives --absorbed` name. Check the file against the import with --partial:
//
//   ctadl check THIS_FILE --against {IMPORT} --partial
"#;

const NATIVE_NOTE: &str = r#"//
// A `native:` line names the library function that implements the method, found the way the
// JVM finds it: a `RegisterNatives` table, or an exported `Java_...` symbol. Read its code with
//
//   ctadl inspect IMPORT --dump-ir --function NAME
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
///
/// `libs` are native library imports to read, beside the native imports under `import`: each
/// `def` is commented with the library function that implements its method, if one does.
///
/// `reached`, when given, keeps only the methods it holds (see [`absorbed_callees`]).
pub fn stub_natives(
    import: &ArtifactImport,
    libs: &[ArtifactImport],
    reached: Option<&HashSet<String>>,
) -> Result<Stubs, Error> {
    let tables: Vec<_> = java_programs(import)?
        .into_iter()
        .map(|(info, slots)| (info.vmt, slots))
        .collect();
    let natives = native_imports(import, libs)?;
    let implemented = if natives.is_empty() {
        None
    } else {
        Some(implementations(&tables, &natives)?)
    };
    Ok(stubs_for(
        &import.name,
        &tables,
        implemented.as_ref(),
        reached,
    ))
}

/// The callees the absorbing results of a SARIF file name, the functions whose argument the
/// taint of the query's sources reached and stopped at, from the `C0007.absorbing-function`
/// results of `ctadl query` with `query(source -> each absorbing)`.
///
/// It is an error when no run of the file records an absorbing query: the results of a sink
/// query name no absorption, so a file of them would leave every method out.
pub fn absorbed_callees(sarif: &[u8]) -> Result<HashSet<String>, String> {
    let doc: serde_json::Value =
        serde_json::from_slice(sarif).map_err(|e| format!("not JSON: {e}"))?;
    let runs = doc["runs"]
        .as_array()
        .ok_or("not SARIF: it has no `runs` array")?;
    let mut absorbing = false;
    let mut callees = HashSet::new();
    for run in runs {
        let text = run["properties"]["query"]["text"].as_str().unwrap_or("");
        if ctadl_query_diff::right_relation(text) != "absorbing" {
            continue;
        }
        absorbing = true;
        for result in run["results"].as_array().into_iter().flatten() {
            if result["ruleId"] != ctadl_query_diff::ABSORBING_RULE {
                continue;
            }
            if let Some(callee) = result["properties"]["absorbed"]["callee"].as_str() {
                callees.insert(callee.to_string());
            }
        }
    }
    if !absorbing {
        return Err(
            "no run records an absorbing query; write it with a model file that says \
             `query(source -> each absorbing);`"
                .to_string(),
        );
    }
    Ok(callees)
}

/// The native imports under `import` and among `libs` (and under them), once each.
fn native_imports(
    import: &ArtifactImport,
    libs: &[ArtifactImport],
) -> Result<Vec<ArtifactImport>, Error> {
    let mut all = Vec::new();
    for root in std::iter::once(import).chain(libs) {
        all.push(root.clone());
        for (_, sub) in super::walk_sub_imports(root) {
            all.push(sub?);
        }
    }
    let mut seen = HashSet::new();
    Ok(all
        .into_iter()
        .filter(|i| {
            matches!(i.language, ArtifactLanguage::Pcode | ArtifactLanguage::C)
                && seen.insert(i.name.clone())
        })
        .collect())
}

/// What implements each method, by its full name: a `native:` comment line, and whether it names
/// a function.
fn implementations(
    tables: &[(VirtualMethodTable, SlotModel)],
    natives: &[ArtifactImport],
) -> Result<HashMap<String, (String, bool)>, Error> {
    let mut obs = jni::JniObserver::new();
    for (vmt, slots) in tables {
        obs.observe_java(vmt, *slots);
    }
    // IR function name -> (import, the name to look it up by).
    let mut owner: HashMap<String, (String, String)> = HashMap::new();
    for import in natives {
        let vmt = ctadl_import::load_vmt(import)?;
        for n in &vmt.names {
            owner
                .entry(n.fq.to_string())
                .or_insert_with(|| (import.name.clone(), n.simple.to_string()));
        }
        obs.observe_native_vmt(&vmt, jni::NativeAbi::of(import), jni::Origin::Current);
        obs.observe_registry(import)?;
    }
    Ok(jni::implementations(&obs)
        .into_iter()
        .map(|(method, found)| {
            let line = match found {
                jni::Implementation::Found {
                    function,
                    registered,
                    ..
                } => {
                    let how = if registered {
                        "RegisterNatives"
                    } else {
                        "exported symbol"
                    };
                    let line = match owner.get(&function) {
                        Some((import, name)) => format!("{name} in import '{import}' ({how})"),
                        None => format!("{function} ({how})"),
                    };
                    (line, true)
                }
                jni::Implementation::Ambiguous { symbol, reason } => {
                    (format!("ambiguous: '{symbol}' ({reason})"), false)
                }
                jni::Implementation::NotFound => {
                    ("none found in the libraries read".to_string(), false)
                }
            };
            (method, line)
        })
        .collect())
}

fn is_java(i: &ArtifactImport) -> bool {
    use ArtifactLanguage::*;
    matches!(i.language, Jvm | Jar | Dex | Apk | Xapk)
}

/// The programs of `import` and of every Java import under it, each with its front end's slot
/// model.
fn java_programs(import: &ArtifactImport) -> Result<Vec<(ProgramInfo, SlotModel)>, Error> {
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
    /// Every field the Java code loads or stores through, and every instance field a class
    /// declares.
    pub fields: HashSet<String>,
    /// The `def` each `native` method should have.
    pub stubs: Vec<NativeStub>,
}

/// The fields and the expected stubs of `import` and of every Java import under it.
pub fn app_facts(import: &ArtifactImport) -> Result<AppFacts, Error> {
    let programs = java_programs(import)?;
    let mut fields = HashSet::new();
    for (info, _) in &programs {
        if let Dispatch::Java {
            instance_fields, ..
        } = &info.vmt.dispatch
        {
            fields.extend(instance_fields.iter().map(|(_, f)| f.to_string()));
        }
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
///
/// `implemented`, when libraries were read, holds a `native:` line per method. `reached`, when
/// given, holds the methods to stub, by full name; the rest are left out.
fn stubs_for(
    import_name: &str,
    tables: &[(VirtualMethodTable, SlotModel)],
    implemented: Option<&HashMap<String, (String, bool)>>,
    reached: Option<&HashSet<String>>,
) -> Stubs {
    let (mut stubs, skipped) = native_stubs(tables);
    let natives = stubs.len() + skipped;
    let unreached = reached.map(|reached| {
        let before = stubs.len();
        stubs.retain(|s| reached.contains(&s.method));
        before - stubs.len()
    });
    let mut flowy = HEADER.replace("{IMPORT}", import_name);
    if reached.is_some() {
        flowy.push_str(&REACHED_NOTE.replace("{IMPORT}", import_name));
    }
    if implemented.is_some() {
        flowy.push_str(NATIVE_NOTE);
    }
    let mut found = 0;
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
        if let Some(implemented) = implemented {
            let (line, named) = implemented
                .get(method.as_str())
                .map_or(("none found in the libraries read", false), |(l, n)| {
                    (l.as_str(), *n)
                });
            found += usize::from(named);
            let _ = writeln!(flowy, "//   native: {line}");
        }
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
        natives,
        skipped,
        unreached,
        implemented: implemented.map(|_| found),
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
            instance_fields: Vec::new(),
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
        let dex = stubs_for("app", &[(vmt.clone(), SlotModel::Register)], None, None);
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

        // With libraries read, each def names its implementation, and the count says how many
        // were found; without, neither the line nor the header note appears.
        assert!(!dex.flowy.contains("native:") && dex.implemented.is_none());
        let implemented = HashMap::from([(
            "Lp/C;->f(J[B)I".to_string(),
            ("FUN_1 in import 'lib' (RegisterNatives)".to_string(), true),
        )]);
        let named = stubs_for(
            "app",
            &[(vmt.clone(), SlotModel::Register)],
            Some(&implemented),
            None,
        );
        assert!(named.flowy.contains(
            "// Lp/C;->f(J[B)I  (static)\n//   native: FUN_1 in import 'lib' (RegisterNatives)\n"
        ));
        assert!(
            named
                .flowy
                .contains("// Lp/C;->h(I)V  (static)\n//   native: none found")
        );
        assert_eq!(named.implemented, Some(1));

        let jvm = stubs_for("app", &[(vmt.clone(), SlotModel::Argument)], None, None);
        assert!(jvm.flowy.contains("def Java_p_C_f(a0, a1 shared): 1 {"));

        // Two splits: a method both declare is stubbed once, and an overload in another split
        // still gives both the long name.
        let split = java(&[("Lp/C;", "f", "(J[B)I", true), ("Lp/C;", "g", "(I)V", true)]);
        let both = stubs_for(
            "app",
            &[(vmt, SlotModel::Register), (split, SlotModel::Register)],
            None,
            None,
        );
        assert_eq!(both.natives, 5);
        assert_eq!(both.flowy.matches("def Java_p_C_f(").count(), 1);
        assert!(both.flowy.contains("def Java_p_C_g__Ljava_lang_String_2("));
        assert!(both.flowy.contains("def Java_p_C_g__I(a0) {"));
    }

    /// With the callees of absorbing results, only the methods among them are stubbed and
    /// bridged, the rest are counted as left out, and the header says to check with --partial.
    #[test]
    fn absorbed_callees_choose_the_methods() {
        let vmt = java(&[
            ("Lp/C;", "f", "(J[B)I", true),
            ("Lp/C;", "g", "(Ljava/lang/String;)V", false),
        ]);
        let sarif = serde_json::json!({"runs": [{
            "properties": {"query": {
                "text": "query(source -> each absorbing);", "eachSource": false, "eachSink": true
            }},
            "results": [
                {"ruleId": "C0007.absorbing-function",
                 "properties": {"absorbed": {"callee": "Lp/C;->f(J[B)I", "argument": 2}}},
                {"ruleId": "C0007.absorbing-function",
                 "properties": {"absorbed": {"callee": "Ljava/io/File;->delete()Z",
                                             "argument": 0}}},
                {"ruleId": "C0003.taint-source", "properties": {}}
            ]
        }]});
        let reached = absorbed_callees(sarif.to_string().as_bytes()).unwrap();
        assert_eq!(
            reached,
            HashSet::from(["Lp/C;->f(J[B)I".into(), "Ljava/io/File;->delete()Z".into()])
        );
        let some = stubs_for("app", &[(vmt, SlotModel::Register)], None, Some(&reached));
        assert_eq!((some.natives, some.unreached), (2, Some(1)));
        assert!(some.flowy.contains("def Java_p_C_f("));
        assert!(!some.flowy.contains("def Java_p_C_g("));
        assert!(!some.bridge.contains("Java_p_C_g"));
        assert!(some.flowy.contains("--against app --partial"));
        let check = ctadl_flowy::check::check_source("stubs", &some.flowy);
        assert!(check.diagnostics.is_empty(), "{:?}", check.diagnostics);

        // A sink query's results name no absorption: refused, not read as reaching nothing.
        let sinks = serde_json::json!({"runs": [{
            "properties": {"query": {"text": "query(each source -> each sink);"}},
            "results": []
        }]});
        let err = absorbed_callees(sinks.to_string().as_bytes()).unwrap_err();
        assert!(err.contains("no run records an absorbing query"), "{err}");
        // An absorbing query whose taint reaches nothing is an answer: no callee.
        let none = serde_json::json!({"runs": [{
            "properties": {"query": {"text": "query(source -> absorbing);"}},
            "results": []
        }]});
        assert!(
            absorbed_callees(none.to_string().as_bytes())
                .unwrap()
                .is_empty()
        );
    }
}
