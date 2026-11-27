//! The `JNIEnv` function table: what native code calls to reach its Java arguments.
//!
//! A JNI implementation never touches a `jstring` or a `jbyteArray` directly. It asks the
//! environment, `(*env)->GetStringUTFChars(env, s, NULL)`, which is a load of the function table
//! from `env`, a load of one slot from the table, and a call through that pointer. To the IR that
//! is an indirect call through `env.deref.[k].deref`, where `k` is the slot's byte offset, and
//! nothing in the library says what the slot holds: the JVM fills the table in.
//!
//! This module fills it in as the JVM does. Each modelled accessor is a bodyless function,
//! `JNIEnv::<name>`, carrying the default flows of [`accessors`] as summaries. For each native
//! function the bridge links a Java `native` method to, [`ModelFunctions::label_env`] stores a
//! target label for every modelled slot at its `JNIEnv *` formal, `env.deref.[k].deref`, so the
//! index's call resolution (S11) resolves `(*env)->Fn(...)` to the model. A slot the table does
//! not model resolves to nothing, as before.
//!
//! The labels go inside the native function, where its own calls through `env` are resolved
//! locally and in every context, rather than on the Java stub's bridge site, where the JVM hands
//! the environment over. From the site each accessor would be a separate decision of the
//! index's hybrid inlining (`ctadl_index::index_engine`), and a flow through two of them, such
//! as reading a string and building one from it, needs both decisions at once, a conjunction
//! the engine does not derive. A helper the native function passes `env` to is still resolved
//! through decisions, one per accessor, so the same holds there: see the limitations.
//!
//! # Slots
//!
//! The table is `JNINativeInterface` from `jni.h`: four reserved pointers, then the functions in
//! declaration order. Slot `i` is at byte offset `i * w`, where `w` is the ABI's pointer width
//! (8 on `arm64-v8a` and `x86_64`, 4 on `armeabi-v7a` and `x86`), so `GetStringUTFChars`, slot
//! 169, is at `0x548` on a 64-bit ABI and at `0x2a4` on a 32-bit one. C++ code calls
//! `env->GetStringUTFChars(s, NULL)`, which `jni.h` inlines to the same load.
//!
//! # Flows
//!
//! The flows follow the conventions of the Java and native default models (`docs/portcullis.md`,
//! "Object flow and taint flow"). Native memory computed from a Java value gets taint flow:
//! `GetStringUTFChars` writes `return.deref.#value` and `return.#value` from the string. A Java
//! array carries its taint bare or at its element field `[]`, as the Java defaults say, so a read
//! of one reads both, and a write into one writes its element's value, `arg(1)."[]".#value`, a
//! cell in memory and so shared with the caller's array.
//!
//! # Limitations
//!
//! - **Field accessors do not know the field.** A `jfieldID` is opaque, so `GetIntField(env, o,
//!   id)` reads `o` and `o."#contents"`, the receiver's own taint, not the field `GetFieldID`
//!   named. `Set<T>Field` writes the same two. Following the name and descriptor strings from
//!   `GetFieldID` would fix both; so would the same for `GetMethodID` and the `Call<T>Method`
//!   family, which this does not model at all.
//! - **Static fields are not modelled.** A Java static field is a global named by its class, and
//!   nothing here knows the class.
//! - **A helper's flow through two accessors is lost.** A function that receives `env` from the
//!   native implementation resolves each accessor call under its own decision, and a flow
//!   through two of them needs both (see above). A flow through one, `chars(env, s)` returning
//!   `GetStringUTFChars`, is found.
//! - **Only the environment handed to a bridged function is labelled.** An `env` obtained from
//!   `JavaVM->AttachCurrentThread` or `GetEnv`, on a thread the JVM did not call into, is not.
//! - **Native memory is read at one cell.** A model writes the chars or elements at
//!   `return.deref`; a read at a constant offset, `p[1]` or `p.[1].deref`, is a different cell.

use crate::codegen::RETURN_INDEX;
use crate::facts::{
    self, CallDispatchKey, CallTargetObjectKind, FlowVariable, FlowVertex, FormalIndex, FormalType,
    FunctionId, PackedInsnSiteId, Path, Root,
};
use crate::index_engine::IndexFacts;
use crate::index_engine::source_info::IndexSourceInfo;

use super::NativeAbi;

/// One end of a flow: a native argument index (`env` is 0) or [`RETURN_INDEX`], and a path in
/// the grammar of [`Path::parse`].
type Port = (i16, &'static str);

/// The return value.
const RET: i16 = RETURN_INDEX;

/// The primitive element and field types, in the order `jni.h` declares each family's slots.
const PRIMITIVES: [&str; 8] = [
    "Boolean", "Byte", "Char", "Short", "Int", "Long", "Float", "Double",
];

/// One modelled accessor: its name, its slot in `JNINativeInterface`, and its flows as
/// `(destination, source)` port pairs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Accessor {
    pub name: String,
    pub slot: u16,
    pub flows: Vec<(Port, Port)>,
}

impl Accessor {
    fn new(name: impl Into<String>, slot: u16, flows: &[(Port, Port)]) -> Self {
        Self {
            name: name.into(),
            slot,
            flows: flows.to_vec(),
        }
    }

    /// The name the model function is interned under.
    pub fn function_name(&self) -> String {
        format!("JNIEnv::{}", self.name)
    }

    /// The path of this accessor's slot from the `JNIEnv *`, for an ABI with pointers `width`
    /// bytes wide.
    fn slot_path(&self, width: i64) -> Path {
        use ctadl_ir::cir::PathSegment;
        Path::from_accesses([
            PathSegment::Deref,
            PathSegment::offset(i64::from(self.slot) * width),
            PathSegment::Deref,
        ])
    }
}

// A Java string or array read the way the Java defaults read one: bare, and at its element.
const STRING: &str = "";
const ELEMENTS: &str = ".\\[]";
const CONTENTS: &str = ".\\#contents";

/// Every accessor this module models.
///
/// Slot numbers are positions in `JNINativeInterface`, reserved slots included; the tests check
/// them against the byte offsets native code is compiled with.
pub fn accessors() -> Vec<Accessor> {
    let mut out = vec![
        // ---- references: the same object back ----
        Accessor::new("PopLocalFrame", 20, &[((RET, ""), (1, ""))]),
        Accessor::new("NewGlobalRef", 21, &[((RET, ""), (1, ""))]),
        Accessor::new("NewLocalRef", 25, &[((RET, ""), (1, ""))]),
        Accessor::new("NewWeakGlobalRef", 226, &[((RET, ""), (1, ""))]),
        // ---- strings: the chars are computed from the string ----
        Accessor::new(
            "NewString",
            163,
            &[
                ((RET, ".#value"), (1, ".deref")),
                ((RET, ".#value"), (1, "")),
            ],
        ),
        Accessor::new("GetStringLength", 164, &[((RET, ".#value"), (1, STRING))]),
        Accessor::new(
            "NewStringUTF",
            167,
            &[
                ((RET, ".#value"), (1, ".deref")),
                ((RET, ".#value"), (1, "")),
            ],
        ),
        Accessor::new(
            "GetStringUTFLength",
            168,
            &[((RET, ".#value"), (1, STRING))],
        ),
        // ---- arrays ----
        Accessor::new(
            "GetArrayLength",
            171,
            &[
                ((RET, ".#value"), (1, STRING)),
                ((RET, ".#value"), (1, ELEMENTS)),
            ],
        ),
        Accessor::new("GetObjectArrayElement", 173, &[((RET, ""), (1, ELEMENTS))]),
        Accessor::new("SetObjectArrayElement", 174, &[((1, ELEMENTS), (3, ""))]),
        Accessor::new(
            "GetDirectBufferAddress",
            230,
            &[
                ((RET, ".deref.#value"), (1, "")),
                ((RET, ".deref.#value"), (1, CONTENTS)),
            ],
        ),
        Accessor::new(
            "NewDirectByteBuffer",
            229,
            &[
                ((RET, ".#value"), (1, ".deref")),
                ((RET, ".\\#contents.#value"), (1, ".deref")),
            ],
        ),
    ];
    // `Get…Chars(env, s, isCopy)` and `Get…Region(env, s, start, len, buf)`.
    for (name, slot) in [
        ("GetStringChars", 165),
        ("GetStringUTFChars", 169),
        ("GetStringCritical", 224),
    ] {
        out.push(Accessor::new(
            name,
            slot,
            &[
                ((RET, ".deref.#value"), (1, STRING)),
                ((RET, ".#value"), (1, STRING)),
            ],
        ));
    }
    for (name, slot) in [("GetStringRegion", 220), ("GetStringUTFRegion", 221)] {
        out.push(Accessor::new(
            name,
            slot,
            &[((4, ".deref.#value"), (1, STRING))],
        ));
    }
    // A pointer to the elements, a copy back on release, and copies of a region in and out.
    let elements_of: &[(Port, Port)] = &[
        ((RET, ".deref.#value"), (1, STRING)),
        ((RET, ".deref.#value"), (1, ELEMENTS)),
        ((RET, ".#value"), (1, STRING)),
    ];
    let release: &[(Port, Port)] = &[((1, ".\\[].#value"), (2, ".deref"))];
    out.push(Accessor::new("GetPrimitiveArrayCritical", 222, elements_of));
    out.push(Accessor::new("ReleasePrimitiveArrayCritical", 223, release));
    for (i, ty) in (0u16..).zip(PRIMITIVES) {
        out.push(Accessor::new(
            format!("Get{ty}ArrayElements"),
            183 + i,
            elements_of,
        ));
        out.push(Accessor::new(
            format!("Release{ty}ArrayElements"),
            191 + i,
            release,
        ));
        out.push(Accessor::new(
            format!("Get{ty}ArrayRegion"),
            199 + i,
            &[
                ((4, ".deref.#value"), (1, STRING)),
                ((4, ".deref.#value"), (1, ELEMENTS)),
            ],
        ));
        out.push(Accessor::new(
            format!("Set{ty}ArrayRegion"),
            207 + i,
            &[((1, ".\\[].#value"), (4, ".deref"))],
        ));
    }
    // ---- instance fields: the receiver's own taint, since the field is opaque ----
    let get_field: &[(Port, Port)] = &[
        ((RET, ".#value"), (1, STRING)),
        ((RET, ".#value"), (1, CONTENTS)),
    ];
    let set_field: &[(Port, Port)] = &[
        ((1, ".#value"), (3, "")),
        ((1, ".\\#contents.#value"), (3, "")),
    ];
    out.push(Accessor::new("GetObjectField", 95, get_field));
    out.push(Accessor::new("SetObjectField", 104, set_field));
    for (i, ty) in (0u16..).zip(PRIMITIVES) {
        out.push(Accessor::new(format!("Get{ty}Field"), 96 + i, get_field));
        out.push(Accessor::new(format!("Set{ty}Field"), 105 + i, set_field));
    }
    out
}

/// The interned model functions, built once per index by [`ModelFunctions::emit`].
#[derive(Debug, Default)]
pub struct ModelFunctions {
    functions: Vec<(Accessor, FunctionId)>,
}

impl ModelFunctions {
    /// Interns a function per accessor and emits its summaries, its `formal_param` rows and the
    /// identity `callee_resolvents` row a function-pointer target needs to resolve a call.
    pub fn emit(facts: &mut IndexFacts, source_info: &mut IndexSourceInfo) -> Self {
        let mut functions = Vec::new();
        for accessor in accessors() {
            let name = accessor.function_name();
            let func = source_info
                .sites
                .get_or_add_function(facts::Function(name.as_str().into()));
            let mut formals: Vec<i16> = Vec::new();
            for ((dst, dst_path), (src, src_path)) in &accessor.flows {
                let parse = |p: &str| {
                    Path::parse(p).unwrap_or_else(|e| panic!("JNIEnv model path '{p}': {e}"))
                };
                facts.summary.push((
                    func,
                    Root::from(*dst),
                    parse(dst_path),
                    Root::from(*src),
                    parse(src_path),
                ));
                formals.extend([*dst, *src]);
            }
            formals.sort_unstable();
            formals.dedup();
            for i in formals {
                facts.formal_param.push((
                    func,
                    FlowVariable::formal_index(FormalIndex::new(i)),
                    FormalType::Shared,
                ));
            }
            let target = CallTargetObjectKind::FunctionId(func).into();
            facts
                .callee_resolvents
                .push((target, CallDispatchKey::c(), func));
            functions.push((accessor, func));
        }
        Self { functions }
    }

    /// Stores, at the `JNIEnv *` formal of the native implementation `native`, a target label
    /// for every modelled slot of the function table, laid out for `abi`.
    pub fn label_env(
        &self,
        native: FunctionId,
        abi: NativeAbi,
        facts: &mut IndexFacts,
        source_info: &mut IndexSourceInfo,
    ) {
        let width = if abi.is_32bit() { 4 } else { 8 };
        let site: PackedInsnSiteId = source_info
            .add_insn_site(native)
            .try_into()
            .expect("packing a JNIEnv label site");
        let env = FlowVariable::formal_index(FormalIndex::new(0));
        for (accessor, func) in &self.functions {
            facts.call_target_assign.push((
                site,
                FlowVertex::new(env, accessor.slot_path(width)),
                CallTargetObjectKind::FunctionId(*func).into(),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(name: &str) -> u16 {
        accessors()
            .into_iter()
            .find(|a| a.name == name)
            .unwrap_or_else(|| panic!("{name} is not modelled"))
            .slot
    }

    /// The byte offsets compiled native code loads, as seen in disassembly: `ldr x8, [x8,
    /// #0x548]` before a call to `GetStringUTFChars` on arm64, `call [eax+0x2a4]` on x86.
    #[test]
    fn slots_are_the_offsets_native_code_loads() {
        let at = |name, width| {
            accessors()
                .into_iter()
                .find(|a| a.name == name)
                .unwrap()
                .slot_path(width)
                .to_dot_string()
        };
        assert_eq!(at("GetStringUTFChars", 8), ".deref.[1352].deref");
        assert_eq!(at("GetStringUTFChars", 4), ".deref.[676].deref");
        assert_eq!(slot("NewStringUTF") * 8, 0x538);
        assert_eq!(slot("GetByteArrayElements") * 8, 0x5c0);
        assert_eq!(slot("ReleaseByteArrayElements") * 8, 0x600);
        assert_eq!(slot("GetByteArrayRegion") * 8, 0x640);
        assert_eq!(slot("SetByteArrayRegion") * 8, 0x680);
        assert_eq!(slot("GetObjectField") * 8, 0x2f8);
        assert_eq!(slot("GetLongField") * 8, 0x328);
        assert_eq!(slot("SetLongField") * 8, 0x370);
        assert_eq!(slot("GetDoubleArrayRegion"), 206);
        assert_eq!(slot("SetDoubleArrayRegion"), 214);
    }

    #[test]
    fn each_slot_is_modelled_once() {
        let mut slots: Vec<u16> = accessors().iter().map(|a| a.slot).collect();
        let n = slots.len();
        slots.sort_unstable();
        slots.dedup();
        assert_eq!(slots.len(), n);
        assert!(slots.iter().all(|s| (4..=232).contains(s)));
    }

    #[test]
    fn every_flow_path_parses() {
        for a in accessors() {
            for ((_, d), (_, s)) in &a.flows {
                Path::parse(d).unwrap();
                Path::parse(s).unwrap();
            }
        }
    }
}
