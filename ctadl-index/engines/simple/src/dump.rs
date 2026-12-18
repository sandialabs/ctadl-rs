//! The notation the engine's relation dump (`CTADL_DUMP_RELATIONS`, see [`crate::stats`])
//! writes each column in, and [`edb_relations!`], the list of the EDB relations.
//!
//! A [`Column`] is a value of a relation's column. It is written in the simple design's
//! `Display` notation, summarized here, as [`Show`](crate::access_path::Show) prints it with the
//! names its [`Cx`] gives, with the escapes below and with every set inside a value sorted by its
//! written text.
//!
//! # Escapes
//!
//! Every name (a procedure, statement, variable, field, constant,
//! allocation, type or signature) is written through one escape scheme:
//!
//! | text | means |
//! |------|-------|
//! | `\\` | `\` |
//! | `\t` | TAB |
//! | `\n` | LF |
//! | `\r` | CR |
//! | `\e` | nothing: the whole name is the empty string |
//! | `\` + any other character `c` | `c` itself |
//!
//! A name has `\`, TAB, LF and CR always escaped, an empty name is written `\e`,
//! and a character that would otherwise end the name or be read as
//! notation (the *specials* below) is escaped by putting a `\` before it. Every other
//! character, including non-ASCII ones, is written as it is.
//!
//! # Column notation
//!
//! **Names.** A whole column of a procedure, statement, variable, field,
//! constant, allocation, type or signature is the escaped name, with no
//! specials: `FacadeImpl.foo`, `poly(Obj)`, `"cur"`, `\e` for the empty string.
//! The function-pointer signature is `$fnptr`.
//!
//! **Numbers.** A line, an argument or result slot and a count are unsigned
//! decimal (`0`, `12`); an offset is signed decimal (`-8`). No `+` and no
//! leading zeros. The special slots are numbered as the simple design numbers
//! them ([`crate::ir::Slot`]): `CALLEE_SLOT` is `18446744073709551615` and
//! `INTENT_SLOT` is `18446744073709551614`.
//!
//! **Enums.** `IntentKind` is one of `Activity`, `Receiver`,
//! `StartedService`, `BoundService`; `FormalType` one of `Copied`, `Shared`,
//! `SharedFields`.
//!
//! **Accessors**, as one accessor of a path or as a whole accessor column:
//! - A field `f` is `.` and the escaped `f`, with `.` and `[` as specials, and
//!   with the first character escaped when `f` starts with `#` or is exactly
//!   `deref`: `.f`, `.<intent>`, `.\deref`, `.\#value`, `.a\.b`.
//! - An index `[c]` is `[`, the escaped `c` with `]` as a special, and `]`,
//!   with the first character escaped when `c` is exactly `π`: `[0]`,
//!   `["cur"]`, `[a\]b]`, `[\π]`, `[\e]`.
//! - `[π]` is `[π]` (unescaped `π`, U+03C0).
//! - An offset `.[k]` is `.[k]`, `k` in signed decimal: `.[8]`, `.[-4]`.
//! - `.deref` and `.#value` are written as they are (unescaped).
//!
//! **`Path`** (a path column, and each suffix of `path_set`) is its
//! accessors written one after the other with nothing between them; the
//! empty path is the empty string. `.f.g`, `[0].[8].deref`, `.#value`.
//!
//! The notations below are written to be compared, not parsed, and the
//! notation is not injective on them, so two different values can share a
//! spelling. Names inside these values are escaped with no specials except as
//! stated.
//!
//! **Roots of access paths.**
//! - A local `v` is the escaped `v`, with a leading `$` escaped (`\$r1`), so
//!   a local never starts with an unescaped `$`.
//! - `par_<i>@<p>`, e.g. `par_1@FacadeImpl.foo`, where `p` is the row's holder.
//! - `ret@<p>` for slot 0; `ret<i>@<p>` for `i > 0`.
//! - A call's argument: `⟨<s>⟩:arg<i>` (U+27E8, U+27E9), e.g. `⟨L25⟩:arg0`.
//! - A call's result: `⟨<s>⟩:res` for slot 0; `⟨<s>⟩:res<i>` for `i > 0`.
//! - The static field `$C.f` is `$`, the escaped type `C`, `.`, and the
//!   escaped field `f` with `.` as a special: `$com.example.A.count`. So the
//!   last unescaped `.` separates the type, which may hold dots, from the field.
//!
//! The holder of a row is its first procedure column ([`Column::holder`]); a
//! row with none prints in the global frame, which only matters for a
//! parameter or a return, and such a row holds neither.
//!
//! **`AccessPath`** is its root followed by its accessors as a `Path`:
//! `par_1@getP["cur"]`, `ret@p.f[π]`, `⟨S1⟩:arg1.f`.
//!
//! **`PtVal`**: a path `w` is `w` as an `AccessPath`; a tag `l` is `{l}` and
//! a constant `c` is `{c}`, the escaped name in braces.
//!
//! **`Option<T>`**: `None`, or `Some(<t>)`.
//!
//! **`Guard`**, where `<outcomes>` is the single outcome's escaped name when
//! there is one, and otherwise `{`, the escaped names sorted and joined by
//! `, ` (comma, space), and `}`:
//! - a dispatch guard is `<recv> : <outcomes>`, its classes, e.g.
//!   `par_1@FacadeImpl.foo : Y`, `par_1@f : {Y, Z}`. The simple design
//!   wrote `<recv> ⇝ <callees>` instead (U+21DD), its guard naming the
//!   call's callee rather than the receiver's classes;
//! - an index guard on constants is `<index> ∋ <outcomes>` (U+220B);
//! - an index guard on an allocation is `<index> ∋ new`.
//!
//! **`Cond`**: `true` for the empty conjunction; otherwise its guards, each
//! written as above, sorted by their text and joined by ` ∧ ` (U+2227 between
//! single spaces).
//!
//! **`Conds`** (a lattice column): `{`, its conditions, each written as a
//! `Cond`, sorted by their text and joined by ` | `, and `}`. `{true}` holds
//! always and `{}` never. The antichain is written as it is held, minimal
//! elements only, so equal values are written equally.
//!
//! **`Fact`** (`raw`): an edge is `<a> ⊇ <b>` (U+2287) and a points-to fact
//! `<a> ∋ <v>`, with `a` and `b` as `AccessPath`s and `v` as a `PtVal`.
//!
//! **`Decision`**: a callee is its escaped name, an accessor is written as an
//! accessor (`["cur"]`, `[π]`).

use ctadl_index::facts::{
    CallDispatchKey, CallTargetObject, DeepResultId, FlowVariable, FunctionId, InsnId, Str,
};
use ctadl_index::index_engine::site::DeepOn;
use ctadl_ir::cir::{Offset, PathSegment, Symbol};

use crate::access_path::{AccessPath, Base, BaseExt, Cx, PtVal};
use crate::analysis::{Decision, Fact};
use crate::cond::{Classes, Cond, Conds, Guard};
use crate::ir::{FormalType, IntentKind, Path, Slot};
use crate::names;

/// Calls `$m!` with `[$args]` and every relation of [`crate::ir::edb`], in
/// declaration order, each with the kinds of its columns. Code that visits
/// every EDB relation is driven by it, so a relation added to the schema and
/// not here is caught by `edb_relations_lists_the_edb_schema`.
macro_rules! edb_relations {
    ($m:ident $(, $args:tt)*) => {
        $m! {
            [$($args),*]
            procedure(Proc),
            proc_type(Proc, Type),
            proc_sig(Proc, Sig),
            entry(Proc),
            in_proc(Stmt, Proc, Line),
            alloc(Stmt, Var, Alloc),
            alloc_type(Alloc, Type),
            const_assign(Stmt, Var, Const),
            assign(Stmt, Root, Path, Root, Path),
            load_index_var(Stmt, Var, Var, Var),
            store_index_var(Stmt, Var, Var, Var),
            direct_call(Stmt, Proc),
            virtual_call(Stmt, Var, Sig),
            indirect_call(Stmt, Var),
            actual_arg(Stmt, ArgIdx, Var, Path),
            intent_send(Stmt, IntentKind),
            intent_component(Const, IntentKind, Proc),
            intent_filter(Const, Const, IntentKind, Proc),
            bind_ret(Stmt, RetIdx, Var),
            formal(Proc, ArgIdx, Var),
            formal_type(Proc, ArgIdx, FormalType),
            ret(Proc, RetIdx, Var),
            direct_subtype(Type, Type),
            lookup(Type, Sig, Proc),
        }
    };
}

pub(crate) use edb_relations;

// =========================================================================
// Columns
// =========================================================================

/// A column value of a relation dump, written in its notation (see the module
/// docs) in `cx`, whose holder is the row's.
pub trait Column {
    /// The procedure this column makes the row's holder: a procedure column's
    /// own value.
    fn holder(&self) -> Option<FunctionId> {
        None
    }
    fn put(&self, cx: Cx<'_>, out: &mut String);
}

impl Column for FunctionId {
    fn holder(&self) -> Option<FunctionId> {
        Some(*self)
    }
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_name(out, &cx.names.function(*self));
    }
}

impl Column for InsnId {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_name(out, &cx.names.statement(cx.holder, *self));
    }
}

/// A root of an access path.
impl Column for FlowVariable {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_base(out, cx, self);
    }
}

/// A deep-read site, as the root it is.
impl Column for DeepResultId {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_base(out, cx, &FlowVariable::site(*self));
    }
}

/// The deep-read rules' gate: its presence is the row.
impl Column for DeepOn {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        out.push_str("on");
    }
}

impl Column for Path {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        put_path(out, *self);
    }
}

impl Column for AccessPath {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_access_path(out, cx, self);
    }
}

impl Column for PtVal {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_pt_val(out, cx, self);
    }
}

impl Column for PathSegment {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        put_accessor(out, self);
    }
}

/// An argument or result slot.
impl Column for i16 {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        out.push_str(&Slot(*self).to_string());
    }
}

impl Column for usize {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        out.push_str(&self.to_string());
    }
}

impl Column for i64 {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        out.push_str(&self.to_string());
    }
}

impl Column for FormalType {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        out.push_str(&format!("{self:?}"));
    }
}

impl Column for IntentKind {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        out.push_str(&format!("{self:?}"));
    }
}

impl Column for CallDispatchKey {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_name(out, &cx.names.signature(*self));
    }
}

impl Column for CallTargetObject {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_name(out, &cx.names.object(*self));
    }
}

/// A constant.
impl Column for Str {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        put_name(out, self.as_str());
    }
}

/// A field.
impl Column for Symbol {
    fn put(&self, _: Cx<'_>, out: &mut String) {
        put_name(out, self);
    }
}

impl<T: Column> Column for Option<T> {
    fn holder(&self) -> Option<FunctionId> {
        self.as_ref().and_then(Column::holder)
    }
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        match self {
            None => out.push_str("None"),
            Some(v) => {
                out.push_str("Some(");
                v.put(cx, out);
                out.push(')');
            }
        }
    }
}

impl Column for Guard {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_guard(out, cx, self);
    }
}

/// Written as a guard's outcomes.
impl Column for Classes {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_classes(out, cx, self.as_slice());
    }
}

impl Column for Cond {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        put_cond(out, cx, self);
    }
}

impl Column for Conds {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        let conds: Vec<&Cond> = self.iter().collect();
        out.push('{');
        put_sorted(out, &conds, " | ", |o, c| put_cond(o, cx, c));
        out.push('}');
    }
}

impl Column for Fact {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        match self {
            Fact::Edge(a, b) => {
                put_access_path(out, cx, a);
                out.push_str(" ⊇ ");
                put_access_path(out, cx, b);
            }
            Fact::Points(a, v) => {
                put_access_path(out, cx, a);
                out.push_str(" ∋ ");
                put_pt_val(out, cx, v);
            }
        }
    }
}

impl Column for Decision {
    fn put(&self, cx: Cx<'_>, out: &mut String) {
        match self {
            Decision::Call(p) => put_name(out, &cx.names.function(*p)),
            Decision::Index(a) => put_accessor(out, a),
        }
    }
}

// =========================================================================
// Columns: writing
// =========================================================================

/// Appends `s` escaped: `\`, TAB, LF and CR always, each of `specials`, and
/// the first character when `escape_first`. The empty string is `\e`.
fn esc(out: &mut String, s: &str, specials: &[char], escape_first: bool) {
    if s.is_empty() {
        out.push_str("\\e");
        return;
    }
    for (i, c) in s.chars().enumerate() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if specials.contains(&c) || (i == 0 && escape_first) => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
}

/// Appends the name `s`, escaped with no specials.
pub fn put_name(out: &mut String, s: &str) {
    esc(out, s, &[], false);
}

/// A local's name, which never starts with an unescaped `$`.
pub fn put_local(out: &mut String, v: &str) {
    esc(out, v, &[], v.starts_with('$'));
}

/// `$C.f`.
fn put_global(out: &mut String, t: &str, f: &str) {
    out.push('$');
    put_name(out, t);
    out.push('.');
    esc(out, f, &['.'], false);
}

/// Appends one accessor.
pub fn put_accessor(out: &mut String, a: &PathSegment) {
    match a {
        PathSegment::Field(f) => {
            out.push('.');
            esc(out, f, &['.', '['], f.starts_with('#') || &**f == "deref");
        }
        PathSegment::Index(c) => {
            out.push('[');
            esc(out, c, &[']'], &**c == "π");
            out.push(']');
        }
        PathSegment::IndexUnknown => out.push_str("[π]"),
        PathSegment::Offset(Offset(k)) => {
            out.push_str(".[");
            out.push_str(&k.to_string());
            out.push(']');
        }
        PathSegment::Deref => out.push_str(".deref"),
        PathSegment::Value => out.push_str(".#value"),
    }
}

/// Appends a path's accessors.
pub fn put_path(out: &mut String, p: Path) {
    for a in p.iter() {
        put_accessor(out, a);
    }
}

/// Appends a root of an access path, in `cx`.
pub fn put_base(out: &mut String, cx: Cx<'_>, b: &FlowVariable) {
    match b.base() {
        Base::Var(v) => put_local(out, &cx.names.variable(v)),
        Base::Param(i) => {
            out.push_str(&format!("par_{}@", Slot(i)));
            put_name(out, &cx.names.function(cx.holder));
        }
        Base::Ret(i) => {
            if i == 0 {
                out.push_str("ret@");
            } else {
                out.push_str(&format!("ret{i}@"));
            }
            put_name(out, &cx.names.function(cx.holder));
        }
        Base::Arg(s, i) => {
            out.push('⟨');
            put_name(out, &cx.names.statement(cx.holder, s));
            out.push_str(&format!("⟩:arg{}", Slot(i)));
        }
        Base::ArgRet(s, i) => {
            out.push('⟨');
            put_name(out, &cx.names.statement(cx.holder, s));
            if i == 0 {
                out.push_str("⟩:res");
            } else {
                out.push_str(&format!("⟩:res{i}"));
            }
        }
        Base::Global(g) => {
            let (t, f) = names::global_parts(g);
            put_global(out, &t, &f);
        }
        // Not in the simple design's notation, which has no deep reads: by its key, as
        // ctadl's dump prints a site, since ids follow the order the run found the sites.
        Base::Site(s) => {
            let (q, y, d) = *s.get();
            out.push_str("site<");
            put_name(out, &cx.names.function(q));
            out.push(' ');
            put_access_path(out, Cx::new(cx.names, q), &AccessPath::with_accessors(y, d));
            out.push('>');
        }
    }
}

/// Appends an access path, in `cx`.
pub fn put_access_path(out: &mut String, cx: Cx<'_>, w: &AccessPath) {
    put_base(out, cx, &w.base);
    put_path(out, w.accessors);
}

/// Appends a points-to value, in `cx`.
pub fn put_pt_val(out: &mut String, cx: Cx<'_>, v: &PtVal) {
    match v {
        PtVal::Path(w) => put_access_path(out, cx, w),
        PtVal::Tag(l) => {
            out.push('{');
            put_name(out, &cx.names.object(*l));
            out.push('}');
        }
        PtVal::Const(c) => {
            out.push('{');
            put_name(out, c.as_str());
            out.push('}');
        }
    }
}

/// `items` each written by `put`, sorted by their text and joined by `sep`.
pub fn put_sorted<T>(out: &mut String, items: &[T], sep: &str, put: impl Fn(&mut String, &T)) {
    let mut texts: Vec<String> = items
        .iter()
        .map(|t| {
            let mut s = String::new();
            put(&mut s, t);
            s
        })
        .collect();
    texts.sort();
    out.push_str(&texts.join(sep));
}

/// A guard's outcomes, given by their names: the one name, or `{a, b, ...}`
/// sorted.
pub fn put_outcomes<T: AsRef<str>>(out: &mut String, items: &[T]) {
    match items {
        [one] => put_name(out, one.as_ref()),
        many => {
            out.push('{');
            put_sorted(out, many, ", ", |o, t| put_name(o, t.as_ref()));
            out.push('}');
        }
    }
}

/// Appends a guard, in `cx`.
fn put_guard(out: &mut String, cx: Cx<'_>, g: &Guard) {
    match g {
        Guard::Class { recv, classes } => {
            put_access_path(out, cx, recv);
            out.push_str(" : ");
            put_classes(out, cx, classes.as_slice());
        }
        Guard::IndexConst { index, values } => {
            put_access_path(out, cx, index);
            out.push_str(" ∋ ");
            let names: Vec<&str> = values.as_slice().iter().map(Str::as_str).collect();
            put_outcomes(out, &names);
        }
        Guard::IndexAlloc { index } => {
            put_access_path(out, cx, index);
            out.push_str(" ∋ new");
        }
    }
}

/// Appends classes as a guard's outcomes, in `cx`.
fn put_classes(out: &mut String, cx: Cx<'_>, classes: &[CallTargetObject]) {
    let names: Vec<_> = classes.iter().map(|t| cx.names.object(*t)).collect();
    put_outcomes(out, &names);
}

/// Appends a condition, in `cx`.
fn put_cond(out: &mut String, cx: Cx<'_>, c: &Cond) {
    if c.is_always() {
        out.push_str("true");
    } else {
        put_sorted(out, c.guards(), " ∧ ", |o, g| put_guard(o, cx, g));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::ir::{CALLEE_SLOT, GLOBAL_FRAME, INTENT_SLOT, Program};

    /// `edb_relations!` lists exactly the relations of the `edb` schema.
    #[test]
    fn edb_relations_lists_the_edb_schema() {
        macro_rules! edb_names {
            ([] $($name:ident($($ty:ident),*)),* $(,)?) => {
                [$(stringify!($name)),*]
            };
        }
        let listed = BTreeSet::from(edb_relations!(edb_names));
        let summary = Program::default().relation_sizes_summary();
        let declared: BTreeSet<&str> = summary
            .lines()
            .filter_map(|line| line.split_once(" size: "))
            .map(|(name, _)| name.trim())
            .collect();
        assert_eq!(declared, listed);
    }

    /// The columns `cols`, joined by TAB, each written in the holder of the
    /// first column that has one, or the global frame.
    fn row_of(cols: &[&dyn Column]) -> String {
        let holder = cols.iter().find_map(|c| c.holder()).unwrap_or(GLOBAL_FRAME);
        let cx = names::cx(holder);
        let mut s = String::new();
        for (i, c) in cols.iter().enumerate() {
            if i > 0 {
                s.push('\t');
            }
            c.put(cx, &mut s);
        }
        s
    }

    macro_rules! row {
        ($($c:expr),+ $(,)?) => {
            row_of(&[$(&$c as &dyn Column),+])
        };
    }

    /// Guards, conditions and facts are written in the notation of the
    /// module docs, a dispatch guard naming the receiver's classes.
    #[test]
    fn guards_conditions_and_facts_are_written_in_their_notation() {
        names::reset_names();
        let [foo, mid, bar1, y, z] = [
            "FacadeImpl.foo",
            "FacadeImpl.mid",
            "FacadeImpl.bar1",
            "Y.poly",
            "Z.poly",
        ]
        .map(names::proc_);
        let [l25, l28, l31b] = ["L25", "L28", "L31b"].map(names::stmt);
        let [ty, tz] = ["Y", "Z"].map(names::ty);
        let to = |recv, class| Guard::class_is(recv, class);
        let when = |g| Conds::single(Cond::from_guards([g]));

        let line = row!(bar1, to(AccessPath::arg(l31b, 1), ty));
        assert_eq!(line, "FacadeImpl.bar1\t⟨L31b⟩:arg1 : Y");

        let line = row!(
            mid,
            to(AccessPath::arg(l28, 1), tz),
            Some(to(AccessPath::param(1), tz)),
            Conds::always(),
        );
        assert_eq!(
            line,
            "FacadeImpl.mid\t⟨L28⟩:arg1 : Z\tSome(par_1@FacadeImpl.mid : Z)\t{true}"
        );
        let line = row!(
            bar1,
            to(AccessPath::arg(l31b, 1), ty),
            None::<Guard>,
            Conds::always(),
        );
        assert_eq!(line, "FacadeImpl.bar1\t⟨L31b⟩:arg1 : Y\tNone\t{true}");

        let line = row!(foo, l25, z, when(to(AccessPath::param(1), tz)));
        assert_eq!(
            line,
            "FacadeImpl.foo\tL25\tZ.poly\t{par_1@FacadeImpl.foo : Z}"
        );

        let l14 = PtVal::Tag(names::alloc("l14"));
        let line = row!(
            bar1,
            Fact::Points(AccessPath::arg_ret(l31b), l14),
            Cond::from_guards([to(AccessPath::arg(l31b, 1), tz)]),
        );
        assert_eq!(line, "FacadeImpl.bar1\t⟨L31b⟩:res ∋ {l14}\t⟨L31b⟩:arg1 : Z");
        let line = row!(
            bar1,
            Fact::Edge(AccessPath::arg_ret(l31b), AccessPath::arg(l31b, 2)),
            Cond::always(),
        );
        assert_eq!(line, "FacadeImpl.bar1\t⟨L31b⟩:res ⊇ ⟨L31b⟩:arg2\ttrue");

        let line = row!(foo, Decision::Call(y));
        assert_eq!(line, "FacadeImpl.foo\tY.poly");
    }

    /// Conjunctions and alternatives are written sorted by their text, not
    /// in the order they are held (ids here are out of name order), and
    /// index guards in their notation.
    #[test]
    fn conditions_are_written_sorted_by_their_text() {
        names::reset_names();
        let [d, c, b, a] = ["polyD", "polyC", "polyB", "polyA"].map(names::ty);
        let foo = names::proc_("foo");
        let to = |class| Guard::class_is(AccessPath::param(0), class);
        let conds = Conds::from_conds([c, b, a].map(|x| Cond::from_guards([to(d), to(x)])));
        let line = row!(
            foo,
            AccessPath::ret().field("dst"),
            AccessPath::param(1).field("src"),
            conds,
        );
        assert_eq!(
            line,
            "foo\tret@foo.dst\tpar_1@foo.src\t{par_0@foo : polyA ∧ par_0@foo : polyD \
             | par_0@foo : polyB ∧ par_0@foo : polyD | par_0@foo : polyC ∧ par_0@foo : polyD}"
        );

        let go = names::proc_("go");
        let has = |w: AccessPath, v: &str| Guard::index_is(w, names::cnst(v));
        let line = row!(
            go,
            names::stmt("G1"),
            names::proc_("R1.onReceive"),
            Conds::single(Cond::from_guards([
                has(AccessPath::param(0).field("<type>"), "image/png"),
                has(AccessPath::param(0).field("<action>"), "A"),
            ])),
        );
        assert_eq!(
            line,
            "go\tG1\tR1.onReceive\t{par_0@go.<action> ∋ A ∧ par_0@go.<type> ∋ image/png}"
        );

        let line = row!(
            go,
            names::stmt("G2"),
            names::proc_("R.onCreate"),
            Conds::from_conds([
                Cond::from_guards([has(AccessPath::param(1), "LR;")]),
                Cond::from_guards([has(AccessPath::param(0).field("<component>"), "LR;")]),
            ]),
        );
        assert_eq!(
            line,
            "go\tG2\tR.onCreate\t{par_0@go.<component> ∋ LR; | par_1@go ∋ LR;}"
        );

        let get_p = names::proc_("getP");
        let line = row!(
            get_p,
            names::stmt("L2"),
            PathSegment::IndexUnknown,
            Conds::single(Cond::from_guards([Guard::index_alloc(AccessPath::param(
                2,
            ))])),
        );
        assert_eq!(line, "getP\tL2\t[π]\t{par_2@getP ∋ new}");
        assert_eq!(
            row!(get_p, Decision::Index(PathSegment::IndexUnknown)),
            "getP\t[π]"
        );

        // Several outcomes are written in braces, sorted by name.
        let line = row!(
            foo,
            Guard::class_any(AccessPath::param(1), [d, a]),
            Guard::index_any(AccessPath::param(2), [names::cnst("b"), names::cnst("a")]),
        );
        assert_eq!(line, "foo\tpar_1@foo : {polyA, polyD}\tpar_2@foo ∋ {a, b}");
        assert_eq!(row!(foo, Conds::default()), "foo\t{}");
    }

    /// Names, roots and paths are written with the escapes of the module docs.
    #[test]
    fn names_and_paths_are_written_escaped() {
        names::reset_names();
        let written = |put: &dyn Fn(&mut String)| {
            let mut s = String::new();
            put(&mut s);
            s
        };
        for (name, text) in [
            ("s\t1\\", "s\\t1\\\\"),
            ("", "\\e"),
            ("a\nb\rc", "a\\nb\\rc"),
        ] {
            assert_eq!(written(&|o| put_name(o, name)), text);
        }
        let cx = names::cx(GLOBAL_FRAME);
        for (root, text) in [
            (names::var("$r1"), "\\$r1"),
            (names::var("x@id"), "x@id"),
            (names::global("com.A$B", "f.g"), "$com.A$B.f\\.g"),
            (names::global("", ""), "$\\e.\\e"),
        ] {
            assert_eq!(written(&|o| put_base(o, cx, &root)), text);
        }
        let field = |f: &str| PathSegment::Field(Symbol::from(f));
        let index = |c: &str| PathSegment::Index(Symbol::from(c));
        for (path, text) in [
            (vec![], ""),
            (vec![field("deref"), field("#value")], ".\\deref.\\#value"),
            (
                vec![
                    index("π"),
                    field("a.b[c]"),
                    PathSegment::IndexUnknown,
                    index("x]y\\"),
                    PathSegment::Offset(Offset(-8)),
                    PathSegment::Deref,
                    PathSegment::Offset(Offset(4)),
                ],
                "[\\π].a\\.b\\[c][π][x\\]y\\\\].[-8].deref.[4]",
            ),
            (vec![field("f"), PathSegment::Value], ".f.#value"),
        ] {
            assert_eq!(
                written(&|o| put_path(o, Path::from_accesses(path.clone()))),
                text
            );
        }
        assert_eq!(row!(CALLEE_SLOT), "18446744073709551615");
        assert_eq!(row!(INTENT_SLOT), "18446744073709551614");
    }
}
