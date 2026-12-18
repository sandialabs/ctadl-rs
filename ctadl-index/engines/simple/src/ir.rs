//! The EDB schema: relations that encode a program.
//!
//! These are the *input* (extensional) relations only — the facts a front end
//! would emit for a program. No rules live here; the analysis
//! ([`crate::analysis`]) is layered on top of this schema.
//!
//! The source language is:
//!
//! ```text
//! proc := stmt+
//! stmt := lv = expr | call proc(lv_0..n)
//! lv   := v | lv.f | lv[c] | lv[v]        f in F, v in V
//! expr := lv | c | l                      c in C, l in L
//! ```
//!
//! A copy, a load and a store are one statement form, as in ctadl-rs's IR:
//! `y.d = x.s`, with an access path on each side ([`Program::assign`]). Either
//! path may be empty or have any number of accessors, so `y = x`, `y = x.f`,
//! `y.f = x`, `y[0] = x` and `y.f.g = x.h` are all one `assign` row. Only an
//! `lv[v]` access (a variable index), an allocation, a constant and a call
//! keep their own relations. Every statement has a unique [`Stmt`] id.
//!
//! Either side of an `assign` is rooted at a [`Root`]: a local, or a static
//! field `$C.f`, which is a global of its own. `x = $C.f.g` is
//! `assign(s, Local(x), [], Global(C, f), [.g])` and `$C.f.g = y` is
//! `assign(s, Global(C, f), [.g], Local(y), [])`. Every other relation names
//! locals only: a global passed to a call, returned or allocated into goes
//! through a local first.
//!
//! Relation names are snake_case (they become field names on the generated
//! `Program` struct); the Datalog-conventional names are given in each comment,
//! e.g. `actual_arg` is `ActualArg`, `bind_ret` is `BindRet`.
//!
//! Every column is one of ctadl's ids. A name maps to its id, and back, through
//! [`crate::names`], which is also what prints them in this notation. The
//! loader's program comes with codegen's class hierarchy analysis applied; a
//! program built by hand may still hold virtual calls that
//! [`Program::apply_cha_k1`] devirtualizes.

use std::collections::{HashMap, HashSet};
use std::fmt;

use ascent::{ascent, ascent_source};
use ctadl_index::facts::{
    CallDispatchKey, CallTargetObject, FlowVariable, FunctionId, InsnId, Str,
};
use ctadl_ir::cir::Symbol;

pub use crate::access_path::{ArgIdx, RetIdx};
use crate::access_path::{Base, BaseExt, PathKind, Show, path_kind};
use crate::names;

/// A procedure implementation (`proc`), e.g. `FacadeImpl.foo`.
pub type Proc = FunctionId;

/// A unique statement label. Statement identity matters here: Hybrid
/// Inlining classifies *statements* as critical or non-critical.
///
/// An instruction id, unique in the program as ctadl's are. Its procedure is
/// the one [`Program::in_proc`] gives it: a statement is the pair.
pub type Stmt = InsnId;

/// A local variable or formal (`v in V`). Stored as the [`FlowVariable`] it
/// is; a front end's local is [`FlowVariable::local`].
pub type Var = FlowVariable;

/// A field name (`f in F`).
pub type Field = Symbol;

/// A constant used as a value or as an index (`c in C`).
pub type Const = Str;

/// An allocation site / abstract location (`l in L`).
pub type Alloc = CallTargetObject;

/// A class or interface type.
pub type Type = CallTargetObject;

/// A virtual callee's signature, resolved against a receiver's type by
/// [`Program::lookup`], e.g. `poly(Obj)`.
pub type Sig = CallDispatchKey;

/// Position of a statement within its enclosing procedure's body.
pub type Line = usize;

/// The root of one side of an [`Program::assign`]: a local, or a static
/// field. Each static field `$C.f` is a global of its own, not the class `$C`
/// with the path `.f`.
///
/// A local is [`FlowVariable::local`] and the static field `$C.f` is
/// [`FlowVariable::global`] ([`global`]).
pub type Root = FlowVariable;

/// The root `$t.f`, for [`Program::push_assign`].
pub fn global(t: &str, f: &str) -> Root {
    names::global(t, f)
}

/// A value that names an [`Program::assign`] side's root: a bare name is a
/// local, and a [`Root`] is itself.
pub trait IntoRoot {
    fn into_root(self) -> Root;
}

impl IntoRoot for Root {
    fn into_root(self) -> Root {
        self
    }
}

/// A bare name is a local.
impl IntoRoot for &str {
    fn into_root(self) -> Root {
        names::var(self)
    }
}

impl IntoRoot for &String {
    fn into_root(self) -> Root {
        names::var(self)
    }
}

/// The name of the global frame: the pseudo-procedure where facts about
/// globals pool program-wide. It is ctadl's [`GLOBAL_FRAME`], which
/// [`crate::names`] spells as this.
pub const GLOBAL_FRAME_NAME: &str = "<global>";

/// The global frame. It has no body; the concrete values at global paths,
/// and the flows between globals, that hold under any condition in some
/// procedure hold here unconditionally.
pub use ctadl_index::facts::GLOBAL_FRAME;

/// The accessors of one side of an [`Program::assign`], after its variable:
/// `[.f, .g]` for `x.f.g`, empty for a bare `x`. Any length.
pub use ctadl_index::facts::Path;

/// The [`Path`] of field accessors `.f0.f1...`, e.g. `fields(&["f", "g"])` is
/// `.f.g` and `fields(&[])` is the empty path.
pub fn fields(names: &[&str]) -> Path {
    Path::from_symbol_names(names)
}

/// How a formal parameter passes its argument, T's `FormalType`
/// (`ctadl-index/src/facts.rs:2008-2014`): which flows into the parameter
/// reach the caller's actual. See [`isout`].
pub use ctadl_index::facts::FormalType;

/// True if a flow into `base.path` of a procedure reaches its callers, as
/// T's `isout` (`ctadl-index/src/facts.rs:2034-2050` and `:922-932`). A
/// parameter's [`FormalType`] decides: `Copied` never, `Shared` always,
/// `SharedFields` when `path` is neither empty nor exactly `#value`. A return
/// or a global always does; any other base (a local, an argument or result
/// vertex) never does. `formal_type` matters only for a parameter.
///
/// ctadl's [`ctadl_index::facts::isout`] decides a parameter and a return.
pub fn isout(base: &FlowVariable, formal_type: FormalType, path: &Path) -> bool {
    match base.base() {
        Base::Param(_) | Base::Ret(_) => {
            let i = base.formal().expect("a parameter or a return is a formal");
            ctadl_index::facts::isout(&i, formal_type, path)
        }
        Base::Global(_) => true,
        Base::Var(_) | Base::Arg(..) | Base::ArgRet(..) | Base::Site(_) => false,
    }
}

/// What an Android intent send starts, T's `IntentKind`
/// (`ctadl-index/src/facts.rs:1993`): it decides which manifest components
/// and filters may receive it, and which of the receiver's parameters the
/// intent is delivered to ([`IntentKindExt::delivered_to`]).
pub use ctadl_index::facts::IntentKind;

/// S's methods on [`IntentKind`].
pub trait IntentKindExt {
    /// Where the receiver's entry method finds the intent, as T's bridge
    /// writes it (`ctadl-ascent/src/languages/android_intent.rs:140-144`):
    /// `(i, p)` means the intent lands at `par_i.p`. An activity gets it at
    /// `this.<intent>`, which `getIntent()` reads, and at `par_1`
    /// (`onNewIntent`); a receiver at `onReceive`'s `par_2`; a service at
    /// `par_1`.
    fn delivered_to(self) -> &'static [(ArgIdx, &'static str)];
}

impl IntentKindExt for IntentKind {
    fn delivered_to(self) -> &'static [(ArgIdx, &'static str)] {
        match self {
            IntentKind::Activity => &[(0, INTENT_FIELD), (1, "")],
            IntentKind::Receiver => &[(2, "")],
            IntentKind::StartedService | IntentKind::BoundService => &[(1, "")],
        }
    }
}

/// The field of an activity at which it holds the intent that started it.
pub const INTENT_FIELD: &str = "<intent>";
/// The field of an intent that names its target component (explicit).
pub const COMPONENT_FIELD: &str = "<component>";
/// The field of an intent that holds its action (implicit).
pub const ACTION_FIELD: &str = "<action>";
/// The field of an intent that holds its MIME type.
pub const TYPE_FIELD: &str = "<type>";

/// True if an intent filter's MIME type `filter` accepts the intent's type
/// `actual`, as T's `mime_matches`
/// (`ctadl-index/src/index_engine/mod.rs:1073-1083`): equal, `*/*`, or
/// `top/*` with the same top-level type.
pub use ctadl_index::index_engine::mime_matches;

/// The operand slot of a virtual call's receiver: argument 0, as in
/// [`crate::ir`]'s `actual_arg` and `formal`.
pub const RECV_SLOT: ArgIdx = 0;

/// The operand slots of an `lv[v]` access, `to = base[index]` or
/// `base[index] = value`.
pub const BASE_SLOT: ArgIdx = 0;
pub const INDEX_SLOT: ArgIdx = 1;
pub const VALUE_SLOT: ArgIdx = 2;

/// The signature an indirect call dispatches on: `lookup("$fn:f",
/// FNPTR_SIG, f)` says the function value `&f` calls `f`. A `&str`, its
/// name; the signature is ctadl's [`CallDispatchKey::c`], which
/// [`crate::names::sig`] gives for this name ([`fnptr_sig`]).
pub const FNPTR_SIG: &str = "$fnptr";

/// The signature [`FNPTR_SIG`] names, ctadl's function-pointer key.
pub fn fnptr_sig() -> Sig {
    CallDispatchKey::c()
}

/// The operand slot of an indirect call's callee, `fp` in `fp(a_0, …)`. Out
/// of the way of the real arguments, which keep slots 0, 1, ….
///
/// The largest index, which no real parameter has. [`Slot`] gives S's number
/// for it.
pub const CALLEE_SLOT: ArgIdx = i16::MAX;

/// The operand slot of an intent send's intent. Out of the way of the
/// receiver's parameters, which the intent is delivered to
/// ([`IntentKindExt::delivered_to`]).
///
/// The next largest index. [`Slot`] gives S's number for it.
pub const INTENT_SLOT: ArgIdx = i16::MAX - 1;

/// An argument slot in S's notation: a parameter's index, or the number S
/// gives a special slot. S's slots are `usize`, and its [`CALLEE_SLOT`] and
/// [`INTENT_SLOT`] are `usize::MAX` and `usize::MAX - 1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot(pub ArgIdx);

impl Slot {
    /// S's number for this slot.
    pub fn number(self) -> u64 {
        match self.0 {
            CALLEE_SLOT => u64::MAX,
            INTENT_SLOT => u64::MAX - 1,
            i => i as u64,
        }
    }

    /// The slot S numbers `n`, if any.
    pub fn from_number(n: u64) -> Option<Slot> {
        match n {
            u64::MAX => Some(Slot(CALLEE_SLOT)),
            n if n == u64::MAX - 1 => Some(Slot(INTENT_SLOT)),
            n => ArgIdx::try_from(n)
                .ok()
                .filter(|i| *i < INTENT_SLOT)
                .map(Slot),
        }
    }
}

impl fmt::Display for Slot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.number())
    }
}

ascent_source! { edb:
    // ---------------------------------------------------------------------
    // Program structure
    // ---------------------------------------------------------------------

    /// `Procedure(p)`: `p` is a procedure with a body we can see.
    relation procedure(Proc);

    /// `ProcType(p, t)`: `p` is declared in class/interface `t`.
    relation proc_type(Proc, Type);

    /// `ProcSig(p, s)`: `p` implements signature `s` (used by dispatch).
    relation proc_sig(Proc, Sig);

    /// `Entry(p)`: `p` is a root/entry procedure, e.g. `service()`.
    relation entry(Proc);

    /// `InProc(s, p, n)`: statement `s` is the `n`-th statement of `p`'s body.
    /// Source order is retained so a flow-sensitive client can use it (the
    /// pointer analysis ignores `n`).
    relation in_proc(Stmt, Proc, Line);

    // ---------------------------------------------------------------------
    // Assignments: lv = expr
    // ---------------------------------------------------------------------

    /// `Alloc(s, v, l)`: `v = new ...` at allocation site `l`.
    relation alloc(Stmt, Var, Alloc);

    /// `AllocType(l, t)`: the site `l` allocates an object of type `t`.
    relation alloc_type(Alloc, Type);

    /// `ConstAssign(s, v, c)`: `v = c`.
    relation const_assign(Stmt, Var, Const);

    /// `Assign(s, y, d, x, src)`: `y.d = x.src`. `y.d` gets whatever `x.src`
    /// holds. A copy when `d` is empty (`y = x`, `y = x.f.g`), a store
    /// otherwise (`y.f = x`, `y.f.g = x.h`). It stands for S's `Move`,
    /// `LoadField`, `StoreField`, `LoadIndexConst` and `StoreIndexConst`:
    /// a constant index `[c]` is a `PathSegment::Index` in a path. Either
    /// root may be a local or a static field ([`Root`]), so it also stands
    /// for S's `LoadStatic` and `StoreStatic`.
    relation assign(Stmt, Root, Path, Root, Path);

    /// `LoadIndexVar(s, to, base, i)`: `to = base[i]` with a *variable* index.
    /// Critical: the index is unknown until the caller's context is known.
    relation load_index_var(Stmt, Var, Var, Var);

    /// `StoreIndexVar(s, base, i, from)`: `base[i] = from`. Also critical.
    relation store_index_var(Stmt, Var, Var, Var);

    // ---------------------------------------------------------------------
    // Calls: call proc(lv_0..n)
    // ---------------------------------------------------------------------

    /// `DirectCall(s, callee)`: the callee is statically known (static call,
    /// constructor, `super`, or a devirtualized site).
    relation direct_call(Stmt, Proc);

    /// `VirtualCall(s, recv, sig)`: `recv.sig(...)`, dispatched on the runtime
    /// type of `recv`. Critical: the implementation depends on the context.
    relation virtual_call(Stmt, Var, Sig);

    /// `IndirectCall(s, fp)`: `fp(...)`, a call through the function pointer
    /// `fp`. A function value is an allocation: `x = &f` is
    /// `alloc(s, x, "&f")`, `alloc_type("&f", "$fn:f")` and
    /// `lookup("$fn:f", FNPTR_SIG, f)` ([`crate::ir::FNPTR_SIG`]).
    /// `fp` is also `actual_arg(s, CALLEE_SLOT, fp, [])`
    /// ([`crate::ir::CALLEE_SLOT`]); the real arguments keep slots
    /// 0, 1, ….
    relation indirect_call(Stmt, Var);

    /// `ActualArg(s, i, v, p)`: the access path `v.p` is the `i`-th
    /// argument at callsite `s`; an empty `p` passes `v` itself. `p` may be
    /// an address (`f(buf.[8])`), never void. For a virtual call, argument 0
    /// is the receiver.
    relation actual_arg(Stmt, ArgIdx, Var, Path);

    /// `IntentSend(s, k)`: `s` sends an Android intent that starts a
    /// component of kind `k`. The intent is
    /// `actual_arg(s, INTENT_SLOT, v, p)`
    /// ([`crate::ir::INTENT_SLOT`]). Critical: the receiver depends on
    /// the strings at the intent's `<component>`, `<action>` and `<type>`.
    /// `s` is a statement of its own, beside the framework call that sends.
    relation intent_send(Stmt, IntentKind);

    /// `IntentComponent(c, k, r)`: the manifest declares a component named
    /// `c` of kind `k`, and `r` is one of its entry methods. A component has
    /// a row per spelling of its name (descriptor and dotted).
    relation intent_component(Const, IntentKind, Proc);

    /// `IntentFilter(a, m, k, r)`: a component of kind `k` with entry method
    /// `r` has an intent filter for the action `a` and the MIME type `m`,
    /// `""` for a filter with no type.
    relation intent_filter(Const, Const, IntentKind, Proc);

    /// `BindRet(s, i, v)`: `v` receives result slot `i` of callsite `s`;
    /// absent when that result is dropped.
    relation bind_ret(Stmt, RetIdx, Var);

    /// `Formal(p, i, v)`: `v` is `par_i@p`. Index 0 is `this` for instance
    /// methods.
    relation formal(Proc, ArgIdx, Var);

    /// `FormalType(p, i, t)`: `par_i@p` passes its argument as `t`
    /// ([`FormalType`]). At most one row per formal; none means
    /// [`FormalType::Shared`].
    relation formal_type(Proc, ArgIdx, FormalType);

    /// `Return(p, i, v)`: `v` flows to `p`'s return slot `i`, `ret{i}@p`. A
    /// procedure may have several return statements, hence several facts.
    relation ret(Proc, RetIdx, Var);

    // ---------------------------------------------------------------------
    // Type hierarchy, for virtual dispatch
    // ---------------------------------------------------------------------

    /// `DirectSubtype(sub, super)`: immediate `extends` / `implements` edge.
    relation direct_subtype(Type, Type);

    /// `Lookup(t, sig, p)`: dispatching `sig` on a receiver of runtime type
    /// `t` selects implementation `p`, precomputed by the front end from the
    /// type hierarchy.
    relation lookup(Type, Sig, Proc);
}

ascent! {
    /// The program under analysis, as a set of EDB relations: the [`edb`]
    /// schema and no rules. Populate the public fields directly.
    ///
    /// The analysis is a *separate* Ascent program ([`crate::analysis::HybridAnalysis`])
    /// that includes the same schema, so the two cannot drift apart.
    pub struct Program;

    include_source!(crate::ir::edb);
}

impl Program {
    /// Checks the input invariants the analysis relies on: no `assign`
    /// destination is an address (ctadl's S5), and no `assign` or
    /// `actual_arg` path is void, as T's verifier checks
    /// (ctadl-ir/src/cir/verify.rs:80-87,286-292). An actual's path may be
    /// an address.
    pub fn validate(&self) -> Result<(), String> {
        let n = names::names();
        let cx = names::cx(GLOBAL_FRAME);
        let stmt = |s: &Stmt| n.statement_name(*s);
        let root = |r: &Root| r.show(cx).to_string();
        let show = |p: &Path| p.show(cx).to_string();
        for (s, y, d, x, src) in &self.assign {
            let dk = path_kind(*d);
            if dk == PathKind::Address {
                return Err(format!(
                    "{}: the assign destination {}{} is an address",
                    stmt(s),
                    root(y),
                    show(d)
                ));
            }
            if dk == PathKind::Void {
                return Err(format!(
                    "{}: the assign destination {}{} is void",
                    stmt(s),
                    root(y),
                    show(d)
                ));
            }
            if path_kind(*src) == PathKind::Void {
                return Err(format!(
                    "{}: the assign source {}{} is void",
                    stmt(s),
                    root(x),
                    show(src)
                ));
            }
        }
        for (s, i, a, p) in &self.actual_arg {
            if path_kind(*p) == PathKind::Void {
                return Err(format!(
                    "{}: the actual {}{} at slot {} is void",
                    stmt(s),
                    root(a),
                    show(p),
                    Slot(*i)
                ));
            }
        }
        Ok(())
    }

    /// Push the `assign` row for `y.d = x.src` (see [`Program::assign`]).
    /// The only statement builder for copies, loads and stores; the
    /// statement still needs its own `in_proc` row. A `&str` root is a
    /// local; [`global`] builds a static one.
    pub fn push_assign(&mut self, s: Stmt, y: impl IntoRoot, d: Path, x: impl IntoRoot, src: Path) {
        self.assign.push((s, y.into_root(), d, x.into_root(), src));
    }

    /// Class hierarchy analysis with S's threshold of one target, as S's
    /// rules decide it before anything else: each [`Program::virtual_call`]
    /// whose signature has exactly one [`Program::lookup`] target, over every
    /// receiver type, is a [`Program::direct_call`] to that target; one with
    /// two or more stays a virtual call, which is critical; one with none
    /// calls nothing. The port's rules leave this step to whatever builds the
    /// program.
    ///
    /// The program this leaves derives what S's does with the analysis that
    /// takes every virtual call as critical and every direct call as known.
    /// So a virtual call row is removed only when its statement is not
    /// critical for another reason: a second virtual call row with two or
    /// more targets, an indirect call, an intent send or an `lv[v]` access.
    /// A critical statement keeps every virtual call row it has, as S's
    /// critical calls read them all. Every other relation is unchanged: the
    /// statement's actuals and results stay, as they do in S.
    pub fn apply_cha_k1(&mut self) {
        let mut targets: HashMap<Sig, HashSet<Proc>> = HashMap::new();
        for (_, sig, p) in &self.lookup {
            targets.entry(*sig).or_default().insert(*p);
        }
        let count = |sig: &Sig| targets.get(sig).map_or(0, HashSet::len);
        let critical: HashSet<Stmt> = self
            .virtual_call
            .iter()
            .filter(|(_, _, sig)| count(sig) > 1)
            .map(|(s, _, _)| *s)
            .chain(self.indirect_call.iter().map(|(s, _)| *s))
            .chain(self.intent_send.iter().map(|(s, _)| *s))
            .chain(self.load_index_var.iter().map(|(s, ..)| *s))
            .chain(self.store_index_var.iter().map(|(s, ..)| *s))
            .collect();
        let mut direct: HashSet<(Stmt, Proc)> = self.direct_call.iter().copied().collect();
        for (s, _, sig) in &self.virtual_call {
            if count(sig) == 1 {
                let p = *targets[sig].iter().next().expect("one target");
                if direct.insert((*s, p)) {
                    self.direct_call.push((*s, p));
                }
            }
        }
        self.virtual_call.retain(|(s, _, _)| critical.contains(s));
    }
}

/// Panics unless every statement of `prog` has exactly one `in_proc` row and
/// every direct call passes as many actuals as its callee has formals.
#[cfg(test)]
pub(crate) fn check_well_formed(prog: &Program) {
    let n = names::names();
    let declared: HashSet<&Stmt> = prog.in_proc.iter().map(|(s, _, _)| s).collect();
    assert_eq!(
        declared.len(),
        prog.in_proc.len(),
        "duplicate statement label"
    );

    let mentioned = prog
        .alloc
        .iter()
        .map(|(s, ..)| s)
        .chain(prog.assign.iter().map(|(s, ..)| s))
        .chain(prog.const_assign.iter().map(|(s, ..)| s))
        .chain(prog.load_index_var.iter().map(|(s, ..)| s))
        .chain(prog.store_index_var.iter().map(|(s, ..)| s))
        .chain(prog.direct_call.iter().map(|(s, ..)| s))
        .chain(prog.virtual_call.iter().map(|(s, ..)| s))
        .chain(prog.actual_arg.iter().map(|(s, ..)| s))
        .chain(prog.bind_ret.iter().map(|(s, ..)| s));
    for st in mentioned {
        assert!(
            declared.contains(st),
            "{} has no in_proc fact",
            n.statement_name(*st)
        );
    }

    let arity = |proc: &Proc| prog.formal.iter().filter(|(q, ..)| q == proc).count();
    for (site, callee) in &prog.direct_call {
        let args = prog.actual_arg.iter().filter(|(s, ..)| s == site).count();
        assert_eq!(
            args,
            arity(callee),
            "arity mismatch at {} -> {}",
            n.statement_name(*site),
            n.function_name(*callee)
        );
    }
}
