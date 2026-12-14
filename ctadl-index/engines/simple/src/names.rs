//! A name table mapping function, statement, variable, type and field names to ctadl's ids.
//!
//! The simple design names everything by a string: a procedure `FacadeImpl.foo`, a statement
//! `L25`, a local `x@foo`, a type `Y`, a signature `poly(Obj)`, a static field `$C.f`. Its
//! tests, its EDB dumps and its relation dumps are written with these names. The port's
//! relations hold ctadl's ids instead. This module maps each name to its id and back, and its
//! [`NameTable`] is the [`Names`] that prints the ids in the simple design's notation.
//!
//! - A procedure is a [`FunctionId`] and a statement an [`InsnId`], each numbered by the
//!   table in the order the names are first seen. [`GLOBAL_FRAME_NAME`] is ctadl's
//!   [`GLOBAL_FRAME`].
//! - A variable is a local [`FlowVariable`] of its interned name, and a constant its [`Str`].
//! - A type and an allocation site are a [`CallTargetObjectKind::Symbol`] of the name.
//! - A signature is a [`CallDispatchKeyKind::Java`] whose name is the signature and whose
//!   descriptor is empty, except [`FNPTR_SIG`], which is ctadl's [`CallDispatchKey::c`].
//! - The static field `$C.f` is the [`GlobalId`] named `C.f`, with any `\` in `C` or `f` and
//!   any `.` in `f` escaped by a `\`, so the last unescaped `.` splits it.
//!
//! Only procedures and statements need the table; every other name is its own id's content.
//!
//! The table is one per thread ([`names`]): a test builds, runs and prints in its own thread,
//! so its names and the ids an analysis prints always agree, and no other test's names change
//! its numbering. [`reset_names`] starts the thread on an empty table.
//!
//! Ids are numbered in the order names are first seen. The simple design orders procedures
//! and statements by name, and a guard's callees are ordered by id, so where that order
//! matters ids must follow name order. [`NameTable::number_in_order`] numbers a batch of names
//! that way: the EDB reader numbers every procedure and statement of a dump up front, sorted,
//! so on a fresh table its ids follow S's order exactly. A program built name by name gets
//! its ids in the order it names them.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::RwLock;

use ctadl_index::facts::{
    CallDispatchKey, CallDispatchKeyKind, CallTargetObject, CallTargetObjectKind, FlowVariable,
    FunctionId, GLOBAL_FRAME, GlobalId, InsnId, Str,
};
use ctadl_ir::cir::Symbol;

use crate::access_path::{Cx, Names};
use crate::ir::{FNPTR_SIG, GLOBAL_FRAME_NAME};

/// Names to ids and back, for one kind of id.
#[derive(Default)]
struct Numbering {
    ids: HashMap<Str, u64>,
    names: Vec<Str>,
}

impl Numbering {
    fn id(lock: &RwLock<Numbering>, name: &str, max: u64) -> u64 {
        let key = Str::from(name);
        if let Some(&id) = lock.read().unwrap().ids.get(&key) {
            return id;
        }
        let mut n = lock.write().unwrap();
        if let Some(&id) = n.ids.get(&key) {
            return id;
        }
        let id = n.names.len() as u64;
        assert!(id < max, "more than {max} names");
        n.ids.insert(key, id);
        n.names.push(key);
        id
    }

    fn name(lock: &RwLock<Numbering>, id: u64) -> Option<Str> {
        lock.read().unwrap().names.get(id as usize).copied()
    }
}

/// The procedure and statement names, numbered. See the module docs.
#[derive(Default)]
pub struct NameTable {
    functions: RwLock<Numbering>,
    statements: RwLock<Numbering>,
}

thread_local! {
    /// The thread's table. Each table is leaked, so a [`Cx`] over it lives as long as the
    /// thread prints.
    static CURRENT: Cell<&'static NameTable> = Cell::new(Box::leak(Box::default()));
}

/// The thread's name table.
pub fn names() -> &'static NameTable {
    CURRENT.with(Cell::get)
}

/// Starts the thread on a new, empty name table, so the next names are numbered from scratch.
/// Ids the old table numbered no longer print by name. The old table is leaked.
pub fn reset_names() {
    CURRENT.with(|c| c.set(Box::leak(Box::default())));
}

/// Printing in `holder` through the thread's name table.
pub fn cx(holder: FunctionId) -> Cx<'static> {
    Cx::new(names(), holder)
}

impl NameTable {
    /// The procedure named `name`, numbered on first sight.
    pub fn function_id(&self, name: &str) -> FunctionId {
        if name == GLOBAL_FRAME_NAME {
            return GLOBAL_FRAME;
        }
        // GLOBAL_FRAME is the largest id; every other id is below it.
        FunctionId::new(Numbering::id(&self.functions, name, GLOBAL_FRAME.id as u64) as u32)
    }

    /// The statement named `name`, numbered on first sight.
    pub fn statement_id(&self, name: &str) -> InsnId {
        InsnId::new(Numbering::id(&self.statements, name, 1 << 36))
    }

    /// Numbers each of `functions` and `statements` not yet numbered, in sorted order (S's
    /// order of names, byte order), so their ids follow name order among themselves.
    pub fn number_in_order(
        &self,
        functions: impl IntoIterator<Item = String>,
        statements: impl IntoIterator<Item = String>,
    ) {
        let mut fs: Vec<String> = functions.into_iter().collect();
        fs.sort_unstable();
        fs.dedup();
        for f in &fs {
            self.function_id(f);
        }
        let mut ss: Vec<String> = statements.into_iter().collect();
        ss.sort_unstable();
        ss.dedup();
        for s in &ss {
            self.statement_id(s);
        }
    }

    /// The name of `f`; `f<id>` if the table did not number it.
    pub fn function_name(&self, f: FunctionId) -> Cow<'static, str> {
        if f == GLOBAL_FRAME {
            return Cow::Borrowed(GLOBAL_FRAME_NAME);
        }
        match Numbering::name(&self.functions, f.id as u64) {
            Some(s) => Cow::Borrowed(s.as_str()),
            None => Cow::Owned(format!("f{}", f.id)),
        }
    }

    /// The name of `s`; `s<id>` if the table did not number it.
    pub fn statement_name(&self, s: InsnId) -> Cow<'static, str> {
        match Numbering::name(&self.statements, s.id) {
            Some(n) => Cow::Borrowed(n.as_str()),
            None => Cow::Owned(format!("s{}", s.id)),
        }
    }
}

/// The procedure named `name`.
pub fn proc_(name: &str) -> FunctionId {
    names().function_id(name)
}

/// The statement named `name`.
pub fn stmt(name: &str) -> InsnId {
    names().statement_id(name)
}

/// The local named `name`.
pub fn var(name: &str) -> FlowVariable {
    FlowVariable::local(Str::from(name))
}

/// The constant `c`.
pub fn cnst(c: &str) -> Str {
    Str::from(c)
}

/// The field `f`.
pub fn field(f: &str) -> Symbol {
    Symbol::from(f)
}

/// The type named `name`.
pub fn ty(name: &str) -> CallTargetObject {
    CallTargetObjectKind::Symbol(Symbol::from(name)).into()
}

/// The allocation site named `name`.
pub fn alloc(name: &str) -> CallTargetObject {
    ty(name)
}

/// The signature named `name`.
pub fn sig(name: &str) -> CallDispatchKey {
    if name == FNPTR_SIG {
        return CallDispatchKey::c();
    }
    CallDispatchKeyKind::Java(Symbol::from(name), Symbol::from("")).into()
}

/// The name of a type or allocation site: the symbol of a [`ty`], and ctadl's notation for
/// any other target.
pub fn object_name(t: CallTargetObject) -> Cow<'static, str> {
    match t.kind() {
        CallTargetObjectKind::Symbol(s) => Cow::Owned(s.to_string()),
        k => Cow::Owned(k.to_string()),
    }
}

/// The name of a signature: [`FNPTR_SIG`] for ctadl's function-pointer key, the name of a
/// [`sig`], and ctadl's notation for any other key.
pub fn sig_name(k: CallDispatchKey) -> Cow<'static, str> {
    match k.kind() {
        CallDispatchKeyKind::C => Cow::Borrowed(FNPTR_SIG),
        CallDispatchKeyKind::Java(n, d) if d.is_empty() => Cow::Owned(n.to_string()),
        kind => Cow::Owned(kind.to_string()),
    }
}

/// Appends `s` with `\` and each of `specials` escaped by a `\`.
fn escape_into(out: &mut String, s: &str, specials: &[char]) {
    for c in s.chars() {
        if c == '\\' || specials.contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
}

/// `s` with its `\` escapes removed.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => out.extend(it.next()),
            c => out.push(c),
        }
    }
    out
}

/// The static field `$t.f`.
pub fn global_id(t: &str, f: &str) -> GlobalId {
    let mut name = String::with_capacity(t.len() + f.len() + 1);
    escape_into(&mut name, t, &[]);
    name.push('.');
    escape_into(&mut name, f, &['.']);
    GlobalId::new(name)
}

/// The root `$t.f`.
pub fn global(t: &str, f: &str) -> FlowVariable {
    FlowVariable::global(global_id(t, f))
}

/// The class and the field of the static field `g`: its name split at the last unescaped
/// `.`, each part unescaped. A name with no `.` is a class with the empty field.
pub fn global_parts(g: GlobalId) -> (String, String) {
    let name = g.name();
    let name = name.as_str();
    let mut dot = None;
    let mut it = name.char_indices();
    while let Some((i, c)) = it.next() {
        match c {
            '\\' => {
                it.next();
            }
            '.' => dot = Some(i),
            _ => {}
        }
    }
    match dot {
        Some(i) => (unescape(&name[..i]), unescape(&name[i + 1..])),
        None => (unescape(name), String::new()),
    }
}

/// The simple design's notation for every id.
impl Names for NameTable {
    fn function(&self, f: FunctionId) -> Cow<'_, str> {
        self.function_name(f)
    }

    fn statement(&self, _holder: FunctionId, s: InsnId) -> Cow<'_, str> {
        self.statement_name(s)
    }

    fn variable(&self, v: Str) -> Cow<'_, str> {
        Cow::Borrowed(v.as_str())
    }

    fn global(&self, g: GlobalId) -> Cow<'_, str> {
        let (t, f) = global_parts(g);
        Cow::Owned(format!("${t}.{f}"))
    }

    fn object(&self, t: CallTargetObject) -> Cow<'_, str> {
        object_name(t)
    }

    fn signature(&self, k: CallDispatchKey) -> Cow<'_, str> {
        sig_name(k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access_path::{AccessPath, Show};
    use crate::ir::{CALLEE_SLOT, INTENT_SLOT};

    #[test]
    fn names_round_trip_and_print_in_s_notation() {
        let foo = proc_("FacadeImpl.foo");
        assert_eq!(proc_("FacadeImpl.foo"), foo);
        assert_ne!(proc_("FacadeImpl.bar"), foo);
        assert_eq!(names().function_name(foo), "FacadeImpl.foo");
        assert_eq!(proc_(GLOBAL_FRAME_NAME), GLOBAL_FRAME);
        let s = stmt("L25");
        assert_eq!(names().statement_name(s), "L25");
        assert_eq!(sig(FNPTR_SIG), CallDispatchKey::c());
        assert_eq!(sig_name(sig(FNPTR_SIG)), FNPTR_SIG);
        assert_eq!(sig_name(sig("poly(Obj)")), "poly(Obj)");
        assert_eq!(object_name(ty("$fn:f")), "$fn:f");
        let cx = cx(foo);
        assert_eq!(
            AccessPath::param(1).show(cx).to_string(),
            "par_1@FacadeImpl.foo"
        );
        assert_eq!(AccessPath::arg(s, 0).show(cx).to_string(), "⟨L25⟩:arg0");
        assert_eq!(
            AccessPath::arg(s, CALLEE_SLOT).show(cx).to_string(),
            "⟨L25⟩:arg18446744073709551615"
        );
        assert_eq!(
            AccessPath::arg(s, INTENT_SLOT).show(cx).to_string(),
            "⟨L25⟩:arg18446744073709551614"
        );
        assert_eq!(
            AccessPath::new(global("com.A", "f")).show(cx).to_string(),
            "$com.A.f"
        );
    }

    #[test]
    fn a_batch_is_numbered_in_name_order() {
        reset_names();
        names().number_in_order(["b".into(), "a".into(), "c".into(), "a".into()], []);
        assert!(proc_("a") < proc_("b") && proc_("b") < proc_("c"));
        reset_names();
        assert_eq!(names().function_name(proc_("z")), "z");
        assert_eq!(proc_("z").id, 0);
    }

    #[test]
    fn a_global_splits_at_its_last_unescaped_dot() {
        for (t, f) in [
            ("C", "f"),
            ("com.A$B", "f.g"),
            ("", ""),
            ("a\\b", "c\\.d"),
            ("x::ram", ""),
        ] {
            let g = global_id(t, f);
            assert_eq!(
                global_parts(g),
                (t.to_string(), f.to_string()),
                "{t:?} {f:?}"
            );
        }
        assert_eq!(global_id("C", "f").name().as_str(), "C.f");
        assert_ne!(global_id("a.b", "c"), global_id("a", "b.c"));
    }
}
