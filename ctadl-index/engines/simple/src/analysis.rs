//! A compositional data flow analysis with hybrid inlining: every procedure
//! gets a summary, and a critical statement, one whose effect depends on
//! the points-to set of an operand, is decided conditionally in the
//! procedure that contains it instead of being propagated to its callers.
//!
//! The analysis is one Ascent program, [`HybridAnalysis`], run to a
//! fixpoint: every procedure's guarded summary (`pub_edge`, `pub_points`)
//! and every critical statement's decision in the procedure that contains
//! it. [`run_hybrid`] builds it, calls `run()`, and hands it back.
//!
//! # How the analysis runs
//!
//! A *symbolic path* is an access path rooted at a procedure's parameter,
//! its return or a global, such as `par_1@foo.f`: it stands, as a value in
//! a points-to set, for whatever the caller (or the global) supplies there.
//! The *holder* of a statement is the procedure that contains it.
//! A procedure *publishes* the facts that make up its summary: flows between
//! symbolic paths (`pub_edge`) and allocations or constants at one
//! (`pub_points`). They mention no local, and they are all a caller sees of
//! the procedure.
//!
//! Everything below is one recursive fixpoint, but it reads best in this
//! order.
//!
//! 1. **Data flow.** Each procedure's statements become set constraints,
//!    `edge` (`ω ⊇ ω′`) and `points` (`v ∈ pt(ω)`), closed under
//!    transitivity, suffix congruence and the store rule. Every call has a
//!    vertex per argument and one per result (see *Call vertices*), and a
//!    known callee's summary is instantiated *between* them by one
//!    renaming, `par_i@callee ↦ Arg(s, i)` and `ret{i}@callee ↦
//!    ArgRet(s, i)` ([`BaseExt::at_call`]). The store rule runs on instantiated
//!    edges too, so a store that lands on an argument vertex moves onto
//!    every symbolic path the vertex points to, and a procedure that passed
//!    one of its own formals at the call publishes the store again.
//! 2. **Critical statements.** A virtual call with more than one target, an
//!    indirect call, an `lv[v]` access and an intent send depend on the
//!    points-to set of one operand. When that operand points to an
//!    allocation or a constant in the statement's holder, the statement is
//!    decided there and then.
//! 3. **Demand.** When the operand points to a path `w` rooted at one of the
//!    holder's parameters, [`HybridAnalysis::demand`]`(q, s, w)` records
//!    that `w` flows into it. Demand is renamed onto the argument vertex of
//!    every call to `q`, known or decided, and where the renamed path points
//!    to a path over a caller's parameter it becomes demand in that caller.
//! 4. **Witnesses.** Where the renamed path points to an allocation or a
//!    constant, that value is a *witness* for the statement: an allocation
//!    whose type selects a callee ([`HybridAnalysis::witness`]), a constant
//!    ([`HybridAnalysis::witness_const`]), or an allocation in an index
//!    ([`HybridAnalysis::witness_alloc`]). A witness is keyed by the
//!    statement alone and carries no condition. It is not propagated back
//!    down: it only says which outcomes are worth deciding, so the holder
//!    does not decide for every CHA target (or every constant). An extra
//!    witness only costs work.
//! 5. **Conditional decisions.** The holder decides the statement *once
//!    per witnessed outcome*, each under a [`Guard`] stated over its
//!    parameter: "if `par_1@foo` holds an object of class `Y`"
//!    ([`HybridAnalysis::dispatch_classes`]). The consequences are
//!    instantiated at the statement's vertices under that guard: the chosen
//!    callee's summary between the call's vertices, or the edge through an
//!    `lv[v]` access's base. The guard is conjoined to
//!    the condition under which the operand points to that parameter path,
//!    which is itself guarded when the path arrived through an earlier
//!    decision: `r = par_1.m(); r.n()` decides `n` under the guard of `m`
//!    and its own. Likewise every rule that joins two facts (closure,
//!    congruence, the store rule, instantiation) conjoins their conditions,
//!    so guards from unrelated critical statements meet in one condition.
//! 6. **Guarded facts flow up.** A guarded fact has two parts, a
//!    constraint and its guards, each stated over its own access paths. A
//!    guard is *closed* in a procedure when it is stated over one of that
//!    procedure's parameters, wherever the constraint sits: it is the
//!    callers' to resolve, and meanwhile the fact flows through the
//!    procedure carrying it. It is *open* when it is stated over one of the
//!    procedure's call vertices: the procedure must resolve it first. A
//!    decision's guard is closed in the holder, which publishes the guarded
//!    consequences. A caller instantiates them through the same renaming at
//!    its call, which moves each guard onto an argument vertex of the call,
//!    so there it is open, and the caller resolves it against its own
//!    points-to set for that vertex:
//!
//!    - an allocation (or constant) that satisfies it **discharges** it:
//!      the guard is gone;
//!    - a path rooted at one of the caller's parameters **renames** it onto
//!      that parameter, where it is closed and waits for the next caller;
//!    - anything else contributes nothing.
//!
//!    Each way of resolving a guard is a separate derivation, carrying the
//!    condition the resolving value itself was derived under. That staging
//!    is [`HybridAnalysis::raw`]; only facts whose guards are all closed
//!    reach `edge` and `points`, and a fact that arrives closed, an
//!    unconditional one above all, skips it. A decision holds unconditionally in the callers that discharge its
//!    last guard.
//!
//! Allocations and constants thus meet demand twice: once, unconditionally,
//! as witnesses that choose the candidates, and again, precisely, as the
//! values that discharge a guard in the contexts that really supply them.
//!
//! # Conditions instead of call strings
//!
//! This design avoids call strings, so unlike a k-CFA analysis it needs no
//! k-limit on context depth. The alternative would keep a critical
//! statement its holder cannot decide as a placeholder in the holder's
//! summary and propagate it into each caller until the context pins it.
//! Each propagated copy would need its own placeholder nodes in the
//! caller: a call string. The number of call strings is exponential in
//! call-graph depth, and bounding it takes a k-limit. Here a critical
//! statement never leaves its holder; only its guarded consequences move.
//! Guard paths, signatures and callees are drawn from finite sets, so
//! recursion is an ordinary fixpoint over finite summaries.
//!
//! A fact can hold under several conditions. [`Conds`] is the antichain of
//! minimal ones, each a conjunction of guards, and an Ascent lattice. The
//! relations whose last column is a `Conds` are plain relations kept by
//! [`crate::lat`], which gives them lattice semantics: they keep one tuple per
//! fact whose value grows, and a
//! condition that is a superset of one already held is absorbed. In
//! [`crate::cond::CondMode::Cartesian`] the alternatives are merged into one
//! conjunction instead, an over-approximation.
//!
//! # Call vertices
//!
//! [`Base::Arg`]`(s, i)` stands for whatever base and path is passed as
//! argument `i` at the statement `s`, and [`Base::ArgRet`]`(s, i)` for what
//! its result slot `i` returns. An `lv[v]` access has the same vertices for
//! its operands. They exist to keep the rules simple:
//!
//! - Getting from a statement to its arguments and back needs no join:
//!   `Arg(s, i)` is built from `s` and `i`, and [`BaseExt::at_call`] maps a
//!   callee's root onto it. The hot rules rely on this: instantiating a
//!   summary, renaming demand and guards into callers, and reading a
//!   critical statement's deciding operand.
//! - Rules that carry access paths across a call never concatenate or
//!   slice them. The actual `a.p` meets its vertex once, in the wiring
//!   edges; a callee's `par_i.rest` becomes `Arg(s, i).rest` by swapping
//!   the root, and suffix congruence does the rest.
//!
//! A vertex is a local node of its statement's holder, never a value: what
//! flows into one is in the points-to set of what it flows into, no
//! points-to set contains the vertex itself, and it is never published. The
//! argument vertices an intent is delivered to are the one kind with no
//! actual: they point to what the receiver gets, a copy of the sender's
//! intent ([`HybridAnalysis::delivery_arg`]). Since the paths below a vertex
//! also carry its actual's own fields, the store
//! rule reads a callee's writes below one from
//! [`HybridAnalysis::arg_points`] rather than from `points`.
//!
//! # Path sets
//!
//! Access paths are bounded by an input [`PathSet`], the admissible accessor
//! suffixes: the rules that lengthen a suffix (suffix congruence, the store
//! rule and the `lv[v]` access rules) derive a fact only when the new suffix
//! is a member. A front end may supply the set; the default is the suffixes
//! of the program's own paths and their pairs. A flow that needs a path
//! outside the set is dropped, the same approximation CTADL makes.
//!
//! # Globals and the global frame
//!
//! A static field `$C.f` is a root of its own, [`Base::Global`], which
//! either side of an `assign` may name. Like a parameter it is a symbolic
//! value (`x = $C.f` gives `x ∋ $C.f`) and in the published vocabulary of
//! every procedure that mentions it; the renaming at a call leaves it as it
//! is. Unlike a parameter it is always closed: no guard, demand or witness
//! is ever stated over a global path. A receiver that reads a statically
//! initialized global still gets the frame's allocation (below) and is
//! decided outright; only a global whose value is never concrete leaves it
//! undecided.
//!
//! A global is one value program-wide, so its facts cannot wait for a call
//! edge: `p() { $C.f = new A; }` must reach `q() { x = $C.f; }` though
//! neither calls the other. Facts about globals pool in the global frame
//! ([`ctadl_index::facts::GLOBAL_FRAME`]), a pseudo-procedure with no body.
//!
//! The frame is context-insensitive on the write side. A fact *keyed* at a
//! global path, whatever its condition, holds always in the frame: an
//! allocation or a constant at a global path in some procedure is a frame
//! value, and a flow between two globals is a frame edge, under `{true}`
//! however guarded it was where it arose. So no summary publishes a value
//! at a global path or a flow between two globals. A flow into a global from
//! a parameter (`$C.f ⊇ par_0`) cannot go to the frame, where `par_0` means
//! nothing; it is published, weakened to `{true}`, and each caller's
//! instantiation puts the argument's values at `$C.f`, which pool in turn,
//! under `{true}` again: the guards of the callee and the conditions of the
//! call are both dropped. Whether a fact goes to the frame or is published
//! thus depends on its key alone, never on its condition, which only grows.
//!
//! The read side keeps its conditions. A procedure reads the frame *through*
//! its read edges: `x ⊇ $C.f` and the frame's `v ∈ $C.f.rest` give `v ∈
//! x.rest`, under the edge's condition, and the procedure never holds the
//! frame's values at the global path itself. A flow out of a global into a
//! parameter or return (`ret ⊇ $C.f` under a guard) is published under its
//! condition like any other. A read edge into a global is a frame edge, so
//! it reads nothing itself. The store rule takes the frame's symbolic values
//! at a global prefix of its destination as well. The frame is
//! flow-insensitive: a value read from it may decide a call in a procedure
//! that runs before the store.
//!
//! A procedure's own symbolic value at a global path (`$C.f ∋ par_0`, after
//! `$C.f = par_0`) cannot pool, and the frame's edges are in no procedure,
//! so the procedure meets the frame's edges through it, under its condition:
//! a frame store `$C.f.g ⊇ $D.h` gives `par_0.g ⊇ $D.h`, and a frame load
//! `$E.e ⊇ $C.f.g` gives `$E.e ∋ par_0.g`, which is published like any flow
//! from a parameter into a global.
//!
//! # What is not here yet
//!
//! The ⊤ fallback. A guard that reaches an entry procedure (or one with no
//! callers) still open is never discharged, so the consequences it guards
//! are simply absent. The obvious fallback decides such a statement for
//! every outcome its kind allows: a virtual call for each CHA target, an
//! indirect call for each address-taken function, an `lv[v]` access as
//! `[π]`, and an intent send for each component of its kind.
//!
//! # Strata of the analysis
//!
//! | stratum | relations | negation |
//! |---------|-----------|----------|
//! | A | [`HybridAnalysis::critical`], [`HybridAnalysis::eff_direct`], [`HybridAnalysis::formal_ty`], [`HybridAnalysis::decisive_key`], [`HybridAnalysis::delivery_arg`] | `!formal_type`, an EDB relation |
//! | B | **the SCC**: [`HybridAnalysis::edge`], [`HybridAnalysis::points`], [`HybridAnalysis::edge_at_offset`], [`HybridAnalysis::raw`], [`HybridAnalysis::arg_points`], [`HybridAnalysis::call_site`], [`HybridAnalysis::demand`], [`HybridAnalysis::witness`], [`HybridAnalysis::resolve`], [`HybridAnalysis::intent_str`], [`HybridAnalysis::index_acc`], [`HybridAnalysis::pub_edge`], [`HybridAnalysis::frame_key`], [`HybridAnalysis::frame_offset_key`], [`HybridAnalysis::global_store`], [`HybridAnalysis::store_at`], [`HybridAnalysis::arg_store_at`], [`HybridAnalysis::frame_edge`], [`HybridAnalysis::frame_points`], [`HybridAnalysis::frame_alias`], [`HybridAnalysis::frame_store_at`], [`HybridAnalysis::frame_used_prefix`], [`HybridAnalysis::frame_sym_at`], [`HybridAnalysis::root_key`], [`HybridAnalysis::out_key`], [`HybridAnalysis::pub_src`], [`HybridAnalysis::key_prefix`], [`HybridAnalysis::offset_key`], [`HybridAnalysis::edge_ext`], [`HybridAnalysis::used_prefix`] (the frame's rows are `edge` and `points` rows of [`ctadl_index::facts::GLOBAL_FRAME`]) | `!delivery_arg`, a stratum-A relation, in `store_at` and `arg_store_at` |

// Ascent expands a negated clause (`!formal_type(..)`) to a unit expression.
#![allow(clippy::unused_unit)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use ascent::{ascent, ascent_source};
use ctadl_index::facts::{FlowVariable, GLOBAL_FRAME};
use ctadl_ir::cir::{PathSegment, Symbol};

use crate::access_path::{AccessPath, Base, BaseExt, Constraint, Cx, PtVal, Show, fmt_segment};
use crate::cond::{Classes, Cond, Conds, Guard, Guarded, HybridSummary, class_set, guarded_cmp_in};
use crate::ir::{
    ACTION_FIELD, Alloc, ArgIdx, COMPONENT_FIELD, Const, Field, FormalType, INTENT_FIELD,
    IntentKind, IntentKindExt, IntoRoot, Line, Path, Proc, Program, RetIdx, Root, Sig, Stmt,
    TYPE_FIELD, Type, Var, fnptr_sig, isout, mime_matches,
};
use crate::names;
use crate::path_set::{PathCheck, PathSet, PathSetRef};

pub use crate::ir::{
    BASE_SLOT, CALLEE_SLOT, FNPTR_SIG, INDEX_SLOT, INTENT_SLOT, RECV_SLOT, VALUE_SLOT,
};

/// The fields of an intent whose strings decide its send.
pub const INTENT_KEYS: [&str; 3] = [COMPONENT_FIELD, ACTION_FIELD, TYPE_FIELD];

/// `⟨s⟩:arg_slot.field`, or `⟨s⟩:arg_slot` for the empty field.
pub fn arg_field(s: &Stmt, slot: ArgIdx, field: &str) -> AccessPath {
    let a = AccessPath::arg(*s, slot);
    if field.is_empty() { a } else { a.field(field) }
}

/// `w` extended by `[adjust]·rest`, if the path set admits it: the member
/// [`PathSet::admits_for`] returns, hung off `w`'s root. Nothing is built or
/// interned.
#[inline]
fn admitted(
    ps: &PathSet,
    rule: PathCheck,
    w: &AccessPath,
    adjust: Option<i64>,
    rest: &Path,
) -> Option<AccessPath> {
    ps.admits_for(rule, &w.accessors, adjust, rest)
        .map(|m| AccessPath::with_accessors(w.base, m))
}

/// What a critical statement was decided to do.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Decision {
    /// A virtual or indirect call dispatches to this implementation.
    Call(Proc),
    /// An `lv[v]` access uses this accessor.
    Index(PathSegment),
}

impl Show for Decision {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Decision::Call(p) => write!(f, "{}", cx.names.function(*p)),
            Decision::Index(a) => fmt_segment(a, f),
        }
    }
}

/// T's notation, which needs no names.
impl fmt::Debug for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Decision::Call(p) => write!(f, "{p:?}"),
            Decision::Index(a) => write!(f, "{a:?}"),
        }
    }
}

/// A fact on its way into a procedure, before its guards are closed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Fact {
    Edge(AccessPath, AccessPath),
    Points(AccessPath, PtVal),
}

impl Show for Fact {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fact::Edge(a, b) => write!(f, "{} ⊇ {}", a.show(cx), b.show(cx)),
            Fact::Points(a, v) => write!(f, "{} ∋ {}", a.show(cx), v.show(cx)),
        }
    }
}

impl fmt::Debug for Fact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fact::Edge(a, b) => write!(f, "{a:?} ⊇ {b:?}"),
            Fact::Points(a, v) => write!(f, "{a:?} ∋ {v:?}"),
        }
    }
}

// Every rule of the analysis, as a source that `HybridAnalysis` and the
// `parallel` compile-check both include, so the two cannot drift apart. The
// EDB these rules read comes from `crate::ir::edb`.
ascent_source! { hybrid_rules:
    /// `path_set(ps)`: the admissible accessor suffixes (one row). Input,
    /// filled by [`HybridAnalysis::for_program_with_paths`]. Every rule that
    /// lengthens a suffix derives its fact only if the new suffix is in it.
    #[ds($crate::small_scan)]
    relation path_set(PathSetRef);

    // =====================================================================
    // Stratum A — criticality and formal types
    // =====================================================================

    /// Callsites whose callee is statically known, and so may be summarized
    /// and inlined outright.
    #[ds($crate::grouped)]
    relation eff_direct(Stmt, Proc);
    eff_direct(s.clone(), p.clone()) <-- direct_call(s, p);

    /// Critical statements: a virtual call with more than one CHA
    /// target, every indirect call, and an assignment through `lv[v]`. An
    /// indirect call has no CHA shortcut: its callee operand may hold no
    /// function value at all, so a single `FNPTR_SIG` target decides nothing.
    relation critical(Stmt);
    critical(s.clone()) <-- virtual_call(s, _, _);
    critical(s.clone()) <-- indirect_call(s, _);
    critical(s.clone()) <-- intent_send(s, _);
    critical(s.clone()) <-- load_index_var(s, _, _, _);
    critical(s.clone()) <-- store_index_var(s, _, _, _);

    /// Every procedure the EDB names, whether or not `procedure` lists it.
    relation known_proc(Proc);
    known_proc(p.clone()) <-- procedure(p);
    known_proc(p.clone()) <-- in_proc(_, p, _);

    /// `crit_origin(p, s)`: the critical statement `s` sits in `p`. It is
    /// decided there and nowhere else.
    #[ds($crate::grouped)]
    relation crit_origin(Proc, Stmt);
    crit_origin(p.clone(), s.clone()) <-- critical(s), in_proc(s, p, _);

    relation call_crit(Stmt);
    relation load_crit(Stmt);
    relation store_crit(Stmt);
    relation index_crit(Stmt);
    relation intent_crit(Stmt);
    call_crit(s.clone()) <-- critical(s), virtual_call(s, _, _);
    call_crit(s.clone()) <-- critical(s), indirect_call(s, _);
    load_crit(s.clone()) <-- critical(s), load_index_var(s, _, _, _);
    store_crit(s.clone()) <-- critical(s), store_index_var(s, _, _, _);
    index_crit(s.clone()) <-- load_crit(s);
    index_crit(s.clone()) <-- store_crit(s);
    intent_crit(s.clone()) <-- critical(s), intent_send(s, _);

    /// `delivery_arg(⟨s⟩:arg_i)`: the intent send `s` delivers its intent to
    /// the receiver's `par_i`. The intent is passed by copy: a store through
    /// such a vertex stays there and never reaches the symbolic values it
    /// points to, which are the sender's.
    relation delivery_arg(FlowVariable);
    delivery_arg(Base::Arg(*s, *i).pack()) <-- intent_send(s, kind), for (i, _) in kind.delivered_to();

    relation crit_sig(Stmt, Sig);
    crit_sig(s.clone(), sig.clone()) <-- call_crit(s), virtual_call(s, _, sig);
    crit_sig(s.clone(), fnptr_sig()) <-- call_crit(s), indirect_call(s, _);

    /// `dispatch_classes(sig, callee, cs)`: `cs` is every class whose lookup
    /// of the critical signature `sig` is `callee`.
    #[ds($crate::grouped)]
    relation dispatch_classes(Sig, Proc, Classes);
    #[ds($crate::grouped)]
    relation crit_dispatch(Sig, Proc);
    crit_dispatch(sig.clone(), callee.clone()) <-- crit_sig(_, sig), lookup(_, sig, callee);
    dispatch_classes(sig.clone(), callee.clone(), cs) <--
        crit_dispatch(sig, callee), agg cs = class_set(t) in lookup(t, sig, callee);

    /// The operand whose points-to set decides the statement: the receiver
    /// of a virtual call, the callee operand of an indirect call, the index
    /// of an `lv[v]` access.
    #[ds($crate::grouped)]
    relation decisive_slot(Stmt, ArgIdx);
    decisive_slot(s.clone(), RECV_SLOT) <-- call_crit(s), virtual_call(s, _, _);
    decisive_slot(s.clone(), CALLEE_SLOT) <-- call_crit(s), indirect_call(s, _);
    decisive_slot(s.clone(), INDEX_SLOT) <-- index_crit(s);

    /// `decisive_key(s, k)`: the points-to set of `k` decides `s`. A
    /// decisive slot's vertex, or for an intent send each string field of
    /// its intent.
    #[ds($crate::grouped)]
    relation decisive_key(Stmt, AccessPath);
    decisive_key(s.clone(), AccessPath::arg(*s, *i)) <-- decisive_slot(s, i);
    decisive_key(s.clone(), arg_field(s, INTENT_SLOT, f)) <-- intent_crit(s), for f in INTENT_KEYS;

    /// `formal_ty(p, i, t)`: `par_i@p` passes its argument as `t`, the
    /// declared [`FormalType`] or [`FormalType::Shared`] if none is declared.
    #[ds($crate::grouped)]
    relation formal_ty(Proc, ArgIdx, FormalType);
    formal_ty(p.clone(), *i, *t) <-- formal_type(p, i, t);
    formal_ty(p.clone(), *i, FormalType::Shared) <-- formal(p, i, _), !formal_type(p, i, _);

    // =====================================================================
    // Stratum B — the SCC. All positive. Its sections follow the steps of
    // the module doc's "How the analysis runs", then the global frame.
    // =====================================================================

    /// `edge(p, sup, sub, C)`: the constraint `sup ⊇ sub` of `p`'s abstract
    /// state, holding under any of the conditions in `C`.
    #[ds($crate::lat::edge)]
    relation edge(Proc, AccessPath, AccessPath, Conds);

    /// `points(p, ω, v, C)`: `v ∈ pt(ω)` under any of `C`. It is reachability
    /// from values (allocations, constants, symbolic paths) along `edge`, not
    /// a closure of `edge` over all pairs of vertices.
    #[ds($crate::ptset)]
    relation points(Proc, AccessPath, PtVal, Conds);

    // -- 1. data flow: intraprocedural constraints ------------------------

    points(p.clone(), AccessPath::new(v.clone()), PtVal::Tag(l.clone()), Conds::always()) <--
        alloc(s, v, l), in_proc(s, p, _);

    points(p.clone(), AccessPath::new(v.clone()), PtVal::Const(c.clone()), Conds::always()) <--
        const_assign(s, v, c), in_proc(s, p, _);

    // `y.d = x.src` is the constraint `y.d ⊇ x.src`, whatever the lengths of
    // `d` and `src`: a copy, a load and a store are all this one edge. Either
    // root may be a global `$C.f`. There is no identity seed `$C.f ∋ $C.f`:
    // a global becomes a value only as an edge's source, through the second
    // closure rule (`x = $C.f` gives `x ∋ $C.f`).
    edge(p.clone(), dst, xs, Conds::always()) <--
        assign(s, y, d, x, src), in_proc(s, p, _),
        let dst = AccessPath::with_accessors(FlowVariable::of_root(y), d.clone()),
        let xs = AccessPath::with_accessors(FlowVariable::of_root(x), src.clone());

    // The store rule: a store `y.d ⊇ src` also lands on every symbolic path
    // a prefix of `d` may denote. For `d = k·rest` and `w ∈ pt(k)` it adds
    // `w.rest ⊇ src`, so `t = this; t.f = v` gives `par_0.f ⊇ v`, which is
    // published where `t.f ⊇ v` is not. It runs on instantiated edges too,
    // so a store through a parameter reaches the caller's own callers.
    // Skipped: a destination rooted at `p`'s own parameter or return (already
    // symbolic), at a call's result (a callee's `ret.f ⊇ src` describes what
    // it returns, not a store), or at an intent's delivery argument (the
    // receiver's copy); and a rest of exactly `#value`, since a variable's
    // own value moves forward only. The frame's values count too (below).
    // The stores and their prefixes are `store_at` (see *Keyed joins*).
    edge(p.clone(), wr, src.clone(), ce.and(cp)) <--
        store_at(p, k, rest, src, ce), points(p, k, ?PtVal::Path(w), cp),
        path_set(ps), if let Some(wr) = admitted(ps, PathCheck::Store, w, None, rest);
    // The same for a value a callee's summary puts below an argument vertex,
    // `arg_points`, which no edge carries. Not every `points` row there: the
    // wiring also copies the actual's own fields onto the vertex.
    points(p.clone(), wr, v.clone(), cd.and(cp)) <--
        arg_store_at(p, k, rest, v, cd), points(p, k, ?PtVal::Path(w), cp),
        path_set(ps), if let Some(wr) = admitted(ps, PathCheck::Store, w, None, rest);

    // -- 1. data flow: parameters and returns -----------------------------

    edge(p.clone(), AccessPath::new(v.clone()), AccessPath::param(*i), Conds::always()) <--
        formal(p, i, v);

    edge(p.clone(), AccessPath::ret_slot(*i), AccessPath::new(v.clone()), Conds::always()) <--
        ret(p, i, v);

    // -- 1. data flow: closure and congruence -----------------------------

    points(p.clone(), sup.clone(), v.clone(), ce.and(cp)) <--
        edge(p, sup, sub, ce), points(p, sub, v, cp);

    // A symbolic path is itself a value, the one demand and guards are
    // renamed onto: `x ⊇ par_1@p` gives `x ∋ par_1@p`, and `x = $C.f` gives
    // `x ∋ $C.f`. A local or call vertex is not; the rule above carries what
    // flows into it onward.
    points(p.clone(), sup.clone(), PtVal::Path(sub.clone()), ce.clone()) <--
        edge(p, sup, sub, ce), if sub.base.is_symbolic_value();

    /// Suffix congruence, `ω ⊇ ω′ ⟹ ω.a ⊇ ω′.a`, applied to `points` rather
    /// than to `edge`. `path_used` is the demand for its source side: only
    /// paths some fact in `p` mentions get extended symbolic values.
    #[ds($crate::grouped)]
    relation path_used(Proc, AccessPath);
    path_used(p.clone(), a.clone()) <-- edge(p, a, _, _);
    path_used(p.clone(), b.clone()) <-- edge(p, _, b, _);
    path_used(p.clone(), a.clone()) <-- points(p, a, _, _);
    // A guard's path must have a points-to set to be resolved against.
    path_used(p.clone(), w) <-- open_guard(p, g), let w = g.path().clone();

    // Destination side: `sup ⊇ sub` and `v ∈ sub.rest` give `v ∈ sup.rest`.
    // Driven by `points`, not `path_used`: `ret@build ⊇ v` and an observed
    // `v["old"]` must yield `ret@build["old"]`, which nothing used before.
    // The edges and the keys below their sources, including the adjusted
    // matches of an address source `k.[m]`, are `edge_ext` (see *Keyed
    // joins*).
    points(p.clone(), sup2.clone(), v.clone(), ce.and(cp)) <--
        edge_ext(p, sub2, sup2, ce), points(p, sub2, v, cp);

    /// `edge_at_offset(p, k, m, sup, C)`: the edge `sup ⊇ k.[m]` of `p`,
    /// keyed by its source without the trailing offset, for the adjusted
    /// matches of destination-side congruence and the frame read.
    #[ds($crate::lat)]
    relation edge_at_offset(Proc, AccessPath, i64, AccessPath, Conds);
    edge_at_offset(p.clone(), k, m, sup.clone(), ce.clone()) <--
        edge(p, sup, src, ce), path_set(ps), if let Some((k, m)) = src.split_last_offset(ps);
    // Source side: a used `w = k.rest` and `x ∈ k` give `x.rest ∈ w`, for the
    // symbolic `x` that a caller resolves. The used paths and their prefixes
    // are `used_prefix` (see *Keyed joins*).
    points(p.clone(), w.clone(), PtVal::Path(x2), cp.clone()) <--
        used_prefix(p, k, rest, w), points(p, k, ?PtVal::Path(x), cp),
        path_set(ps), if let Some(x2) = admitted(ps, PathCheck::CongruenceSrc, x, None, rest);

    // -- 1. data flow: the call vertices' wiring --------------------------

    /// `call_in(q, s)`: `s` is a call in `q`, known or critical, and so has
    /// its own argument and result vertices.
    #[ds($crate::grouped)]
    relation call_in(Proc, Stmt);
    call_in(q.clone(), s.clone()) <-- eff_direct(s, _), in_proc(s, q, _);
    call_in(q.clone(), s.clone()) <-- call_crit(s), in_proc(s, q, _);
    call_in(q.clone(), s.clone()) <-- intent_crit(s), in_proc(s, q, _);

    // The wiring of a call's vertices (see *Call vertices*): each argument
    // vertex both ways to its actual `a.p`, so a callee's store at
    // `Arg(s, i).f` reaches `a.p.f` by congruence, and `r ⊇ ArgRet(s, i)` for
    // each result slot the call binds. An address actual `a.q.[k]` gives the
    // write-back an address destination, which no `assign` can have.
    edge(q.clone(), AccessPath::arg(*s, *i), ap.clone(), Conds::always()),
    edge(q.clone(), ap.clone(), AccessPath::arg(*s, *i), Conds::always()) <--
        call_in(q, s), actual_arg(s, i, a, p),
        let ap = AccessPath::with_accessors(a.clone(), p.clone());
    edge(q.clone(), AccessPath::new(r.clone()), AccessPath::arg_ret_slot(*s, *i), Conds::always()) <--
        call_in(q, s), bind_ret(s, i, r);
    // An intent send delivers its intent to the receiver's parameters that
    // its kind names (`IntentKind::delivered_to`), one way: `⟨s⟩:arg_i.p ⊇
    // ⟨s⟩:arg_INTENT`. The intent's own wiring is the ordinary actual's, but
    // no receiver parameter is renamed onto `INTENT_SLOT`, so nothing the
    // receiver writes comes back through it.
    edge(q.clone(), arg_field(s, *i, f), AccessPath::arg(*s, INTENT_SLOT), Conds::always()) <--
        intent_crit(s), in_proc(s, q, _), intent_send(s, kind), for (i, f) in kind.delivered_to();

    // An `lv[v]` access has the same vertices for its operands. The base is
    // wired both ways, as a call's actual is, so a decided access through
    // its vertex reads and writes the local base too.
    // `to = base[i]`.
    edge(p.clone(), AccessPath::arg(*s, BASE_SLOT), AccessPath::new(base.clone()), Conds::always()),
    edge(p.clone(), AccessPath::new(base.clone()), AccessPath::arg(*s, BASE_SLOT), Conds::always()) <--
        crit_origin(p, s), load_index_var(s, _, base, _);
    edge(p.clone(), AccessPath::arg(*s, INDEX_SLOT), AccessPath::new(i.clone()), Conds::always()) <--
        crit_origin(p, s), load_index_var(s, _, _, i);
    edge(p.clone(), AccessPath::new(to.clone()), AccessPath::arg_ret(*s), Conds::always()) <--
        crit_origin(p, s), load_index_var(s, to, _, _);

    // `base[i] = from`.
    edge(p.clone(), AccessPath::arg(*s, BASE_SLOT), AccessPath::new(base.clone()), Conds::always()),
    edge(p.clone(), AccessPath::new(base.clone()), AccessPath::arg(*s, BASE_SLOT), Conds::always()) <--
        crit_origin(p, s), store_index_var(s, base, _, _);
    edge(p.clone(), AccessPath::arg(*s, INDEX_SLOT), AccessPath::new(i.clone()), Conds::always()) <--
        crit_origin(p, s), store_index_var(s, _, i, _);
    edge(p.clone(), AccessPath::arg(*s, VALUE_SLOT), AccessPath::new(from.clone()), Conds::always()) <--
        crit_origin(p, s), store_index_var(s, _, _, from);

    // -- 1. data flow: the published summary -----------------------------

    /// The published vocabulary of `p`: its symbolic parameters and return,
    /// and every global some fact of `p` mentions, whether `p` names it or a
    /// callee's summary brought it in. Placeholders are not in it — a caller
    /// sees a critical statement only through the guarded constraints it
    /// produced. The global frame publishes nothing: it has no callers.
    #[ds($crate::grouped)]
    relation pub_root(Proc, FlowVariable);
    pub_root(p.clone(), Base::Param(*i).pack()) <-- formal(p, i, _);
    pub_root(p.clone(), Base::Ret(0).pack()) <-- known_proc(p);
    pub_root(p.clone(), Base::Ret(*i).pack()) <-- ret(p, i, _);
    pub_root(p.clone(), b.base.clone()) <--
        path_used(p, b), if b.base.is_global(), global_frame(fr), if p != fr;

    /// `out_root(p, b, t)`: `b` is in `p`'s published vocabulary, and a
    /// parameter passes its argument as `t`. A published row whose
    /// destination is `b.path` needs [`crate::ir::isout`]`(b, t, path)`: a write to
    /// a `Copied` parameter, or to a `SharedFields` one's whole or `#value`,
    /// stays in `p`. `t` means nothing for a return or a global, which are
    /// always out (though a global destination publishes only a flow from a
    /// parameter or return, see [`HybridAnalysis::pub_edge`]).
    relation out_root(Proc, FlowVariable, FormalType);
    out_root(p.clone(), b.clone(), *t) <--
        pub_root(p, b), if let Base::Param(i) = b.base(), formal_ty(p, i, t);
    out_root(p.clone(), b.clone(), FormalType::Shared) <--
        pub_root(p, b), if !matches!(b.base(), Base::Param(..));

    /// `pub_edge(p, a, b, C)`: `a ⊇ b` in `p`'s summary under `C`, read off
    /// `points`, where transitivity through locals and call vertices has
    /// already happened. The source may be any published root. Not
    /// published:
    /// - a trivial `a ⊇ a`;
    /// - a destination that is an address: its values follow from its
    ///   prefix by source-side congruence, and publishing it would make an
    ///   address an edge destination in callers;
    /// - a destination that is not out ([`HybridAnalysis::out_root`]): this,
    ///   not the wiring, keeps a write to a `Copied` parameter in `p`;
    /// - an edge between two globals, whatever its condition: it is a frame
    ///   edge, under `{true}`.
    ///
    /// An edge into a global from a parameter or return, `$C.f ⊇ par_0`, is
    /// published under `{true}` whatever its condition (see the module doc's
    /// *Globals*): what it carries lands at a global path in each caller,
    /// which pools it in the frame under `{true}` anyway. An edge out of a
    /// global into a parameter or return keeps its condition. Both cases are
    /// decided by the key alone, so publication is monotone in `C`.
    ///
    /// The candidates, out destinations with a symbolic value, are `pub_src`
    /// (see *Keyed joins*).
    #[ds($crate::lat)]
    relation pub_edge(Proc, AccessPath, AccessPath, Conds);
    pub_edge(p.clone(), a.clone(), b.clone(), cs.clone()) <--
        pub_root(p, r), pub_src(p, r, a, b, cs), if a != b, if !a.base.is_global();
    pub_edge(p.clone(), a.clone(), b.clone(), Conds::always()) <--
        pub_root(p, r), pub_src(p, r, a, b, _), if a.base.is_global(), if !b.base.is_global();

    /// `pub_points(p, a, v, C)`: `a ∋ v` in `p`'s summary under `C`, for an
    /// allocation or constant `v`. Not published, as for `pub_edge`:
    /// - a destination that is an address;
    /// - a destination that is not out;
    /// - a value at a global path, whatever its condition: it is a frame
    ///   value, under `{true}`.
    #[ds($crate::lat)]
    relation pub_points(Proc, AccessPath, PtVal, Conds);
    pub_points(p.clone(), a.clone(), v.clone(), cs.clone()) <--
        out_root(p, ab, t), if !ab.is_global(), points(p, a, v, cs), if a.base == *ab,
        if !v.is_path(), if !a.is_address(), if isout(&a.base, *t, &a.accessors);

    // -- 1, 5. instantiating summaries ----------------------------------

    /// `call_site(q, s, callee, C)`: the call `s` in `q` goes to `callee`
    /// under `C`. A known call does so always; a critical one under each
    /// decision [`HybridAnalysis::resolve`] makes for it.
    #[ds($crate::lat)]
    relation call_site(Proc, Stmt, Proc, Conds);
    call_site(q.clone(), s.clone(), p.clone(), Conds::always()) <--
        eff_direct(s, p), in_proc(s, q, _);
    call_site(m.clone(), s.clone(), callee.clone(), rs.clone()) <--
        resolve(m, s, callee, rs);

    // σ: the callee's summary between the call's vertices, every root and
    // every guard renamed by `at_call(s)`. An unconditional callee fact
    // holds exactly when the call does, so it goes straight in under the
    // call's conditions, which are closed in `q`. A guarded one lands its
    // guards on the call's argument vertices, which are never closed in `q`,
    // so it is staged under the call's condition and its own. A fact whose
    // destination is an unread result vertex is skipped: a store through it
    // reaches the caller through the argument vertex it was published at,
    // and otherwise only aliases objects merged into one return slot.
    edge(q.clone(), a.rebase(ta.clone()), b.rebase(tb.clone()), rs.clone()) <--
        call_site(q, s, p, rs), pub_edge(p, a, b, cs), if cs.holds_always(),
        if let Some(ta) = a.base.at_call(*s), if let Some(tb) = b.base.at_call(*s),
        (if let Base::ArgRet(_, i) = ta.base(), bind_ret(s, i, _) | if !matches!(ta.base(), Base::ArgRet(..)));
    raw(q.clone(), Fact::Edge(a.rebase(ta.clone()), b.rebase(tb.clone())), r.and(&c2)) <--
        call_site(q, s, p, rs), pub_edge(p, a, b, cs), if !cs.holds_always(),
        if let Some(ta) = a.base.at_call(*s), if let Some(tb) = b.base.at_call(*s),
        (if let Base::ArgRet(_, i) = ta.base(), bind_ret(s, i, _) | if !matches!(ta.base(), Base::ArgRet(..))),
        for r in rs.iter(), for c in cs.iter(),
        if let Some(c2) = c.map_roots(|x| Some(FlowVariable::call_root(*s, x)));

    points(q.clone(), a.rebase(ta.clone()), v.clone(), rs.clone()) <--
        call_site(q, s, p, rs), pub_points(p, a, v, cs), if cs.holds_always(),
        if let Some(ta) = a.base.at_call(*s),
        (if let Base::ArgRet(_, i) = ta.base(), bind_ret(s, i, _) | if !matches!(ta.base(), Base::ArgRet(..)));
    raw(q.clone(), Fact::Points(a.rebase(ta.clone()), v.clone()), r.and(&c2)) <--
        call_site(q, s, p, rs), pub_points(p, a, v, cs), if !cs.holds_always(),
        if let Some(ta) = a.base.at_call(*s),
        (if let Base::ArgRet(_, i) = ta.base(), bind_ret(s, i, _) | if !matches!(ta.base(), Base::ArgRet(..))),
        for r in rs.iter(), for c in cs.iter(),
        if let Some(c2) = c.map_roots(|x| Some(FlowVariable::call_root(*s, x)));

    /// `arg_points(q, ⟨s⟩:arg_i.rest, v, C)`: a callee's value instantiated
    /// below an argument vertex, as in `points`; the store rule moves it onto
    /// whatever the vertex holds.
    #[ds($crate::lat)]
    relation arg_points(Proc, AccessPath, PtVal, Conds);
    arg_points(q.clone(), a.rebase(ta), v.clone(), rs.clone()) <--
        pub_points(p, a, v, cs), if cs.holds_always(), if !a.is_base(),
        call_site(q, s, p, rs),
        if let Some(ta) = a.base.at_call(*s), if matches!(ta.base(), Base::Arg(..));

    // -- 3, 4. demand and witnesses -------------------------------------

    /// `demand(q, s, w)`: the path `w`, rooted at one of `q`'s parameters,
    /// flows into the decisive operand of the critical statement `s`.
    #[ds($crate::grouped)]
    relation demand(Proc, Stmt, AccessPath);
    demand(m.clone(), s.clone(), w.clone()) <--
        crit_origin(m, s), decisive_key(s, k),
        points(m, k, ?PtVal::Path(w), _), if w.base.is_param_of(*m, *m);
    // A decisive key below a vertex, an intent's `<component>`, is a used
    // path: source-side congruence gives it the symbolic values demand reads.
    path_used(m.clone(), k.clone()) <-- crit_origin(m, s), decisive_key(s, k);

    /// `demand_arg(q, s, w)`: a demanded path renamed into `q`, onto the
    /// argument vertex of a call to its holder, whose points-to set is still
    /// to be read. The same renaming as a summary's, through every call,
    /// known or decided.
    relation demand_arg(Proc, Stmt, AccessPath);
    demand_arg(q.clone(), s.clone(), w.rebase(tw)) <--
        demand(p, s, w), call_site(q, t, p, _),
        if let Some(tw) = w.base.at_call(*t);
    path_used(q.clone(), w.clone()) <-- demand_arg(q, _, w);

    demand(q.clone(), s.clone(), w2.clone()) <--
        demand_arg(q, s, w), points(q, w, ?PtVal::Path(w2), _), if w2.base.is_param_of(*q, *q);

    /// `witness(s, callee)`: some object that reaches the decisive operand
    /// of the call `s` dispatches to `callee`.
    #[ds($crate::grouped)]
    relation witness(Stmt, Proc);
    witness(s.clone(), callee.clone()) <--
        demand_arg(q, s, w), call_crit(s), points(q, w, ?PtVal::Tag(l), _),
        alloc_type(l, t), crit_sig(s, sig), lookup(t, sig, callee);

    /// `witness_const(s, c)`: the constant `c` reaches the index of `s`.
    #[ds($crate::grouped)]
    relation witness_const(Stmt, Const);
    witness_const(s.clone(), c.clone()) <--
        demand_arg(q, s, w), index_crit(s), points(q, w, ?PtVal::Const(c), _);
    witness_const(s.clone(), c.clone()) <--
        demand_arg(q, s, w), intent_crit(s), points(q, w, ?PtVal::Const(c), _);

    /// `witness_alloc(s)`: an allocation reaches the index of `s`, so `[π]`
    /// is a possible outcome.
    relation witness_alloc(Stmt);
    witness_alloc(s.clone()) <--
        demand_arg(q, s, w), index_crit(s), points(q, w, ?PtVal::Tag(_), _);

    // -- 2, 5. deciding a virtual or indirect call -----------------------

    /// `resolve(m, s, callee, C)`: the critical call `s` in `m` dispatches to
    /// `callee` under `C`.
    ///
    /// An allocation in the decisive operand (a virtual call's receiver, an
    /// indirect call's callee) decides it outright. A path rooted at one of
    /// `m`'s parameters decides it once per *witnessed* target, each under
    /// the guard that the parameter really does dispatch there.
    #[ds($crate::lat)]
    relation resolve(Proc, Stmt, Proc, Conds);
    resolve(m.clone(), s.clone(), callee.clone(), cs.clone()) <--
        call_crit(s), crit_origin(m, s), decisive_slot(s, i),
        let recv = AccessPath::arg(*s, *i),
        points(m, recv, ?PtVal::Tag(l), cs),
        alloc_type(l, t), crit_sig(s, sig), lookup(t, sig, callee);
    resolve(m.clone(), s.clone(), callee.clone(), cs.and_guard(
            Guard::class_in(w.clone(), classes.clone()))) <--
        call_crit(s), crit_origin(m, s), decisive_slot(s, i),
        let recv = AccessPath::arg(*s, *i),
        points(m, recv, ?PtVal::Path(w), cs), if w.base.is_param_of(*m, *m),
        crit_sig(s, sig), witness(s, callee), dispatch_classes(sig, callee, classes);

    // -- 2, 5. deciding an intent send -----------------------------------

    /// `intent_str(m, s, f, c, C)`: the string `c` is at the field `f` of the
    /// intent of the send `s` in `m`, under `C`. Held locally, under the
    /// condition it holds under; through one of `m`'s parameters, once per
    /// witnessed string, under the guard that the parameter path holds it.
    /// A witness is per send, not per field: a string witnessed at the action
    /// is also tried at the component, and the joins below keep only names
    /// the manifest declares.
    #[ds($crate::lat)]
    relation intent_str(Proc, Stmt, Field, Const, Conds);
    intent_str(m.clone(), s.clone(), Field::from(f), c.clone(), cs.clone()) <--
        intent_crit(s), crit_origin(m, s), for f in INTENT_KEYS,
        let k = arg_field(s, INTENT_SLOT, f),
        points(m, k, ?PtVal::Const(c), cs);
    intent_str(m.clone(), s.clone(), Field::from(f), c.clone(),
               cs.and_guard(Guard::index_is(w.clone(), c.clone()))) <--
        intent_crit(s), crit_origin(m, s), for f in INTENT_KEYS,
        let k = arg_field(s, INTENT_SLOT, f),
        points(m, k, ?PtVal::Path(w), cs), if w.base.is_param_of(*m, *m),
        witness_const(s, c);

    // Explicit: the component's name.
    resolve(m.clone(), s.clone(), r.clone(), cs.clone()) <--
        intent_str(m, s, f, c, cs), if AsRef::<str>::as_ref(f) == COMPONENT_FIELD,
        intent_send(s, kind), intent_component(c, kind, r);
    // Implicit, a filter with no type: the action alone.
    resolve(m.clone(), s.clone(), r.clone(), cs.clone()) <--
        intent_str(m, s, f, a, cs), if AsRef::<str>::as_ref(f) == ACTION_FIELD,
        intent_send(s, kind), intent_filter(a, mime, kind, r), if mime.as_str().is_empty();
    // Implicit, a filter with a type: the action and a matching type, both.
    resolve(m.clone(), s.clone(), r.clone(), ca.and(ct)) <--
        intent_str(m, s, f, a, ca), if AsRef::<str>::as_ref(f) == ACTION_FIELD,
        intent_send(s, kind), intent_filter(a, mime, kind, r), if !mime.as_str().is_empty(),
        intent_str(m, s, g, t, ct), if AsRef::<str>::as_ref(g) == TYPE_FIELD,
        if mime_matches(mime.as_str(), t.as_str());

    // -- 2, 5. deciding an lv[v] access ----------------------------------

    /// `index_acc(m, s, acc, C)`: the access `s` in `m` uses `acc` under `C`.
    /// A constant in the index decides `[c]`, an allocation `[π]` (N4); a
    /// path over a parameter decides every witnessed candidate, each under
    /// its guard.
    #[ds($crate::lat)]
    relation index_acc(Proc, Stmt, PathSegment, Conds);
    index_acc(m.clone(), s.clone(), PathSegment::Index(Symbol::from(c.as_str())), cs.clone()) <--
        index_crit(s), crit_origin(m, s),
        let idx = AccessPath::arg(*s, INDEX_SLOT),
        points(m, idx, ?PtVal::Const(c), cs);
    index_acc(m.clone(), s.clone(), PathSegment::IndexUnknown, cs.clone()) <--
        index_crit(s), crit_origin(m, s),
        let idx = AccessPath::arg(*s, INDEX_SLOT),
        points(m, idx, ?PtVal::Tag(_), cs);
    index_acc(m.clone(), s.clone(), PathSegment::Index(Symbol::from(c.as_str())),
              cs.and_guard(Guard::index_is(w.clone(), c.clone()))) <--
        index_crit(s), crit_origin(m, s),
        let idx = AccessPath::arg(*s, INDEX_SLOT),
        points(m, idx, ?PtVal::Path(w), cs), if w.base.is_param_of(*m, *m),
        witness_const(s, c);
    index_acc(m.clone(), s.clone(), PathSegment::IndexUnknown,
              cs.and_guard(Guard::index_alloc(w.clone()))) <--
        index_crit(s), crit_origin(m, s), witness_alloc(s),
        let idx = AccessPath::arg(*s, INDEX_SLOT),
        points(m, idx, ?PtVal::Path(w), cs), if w.base.is_param_of(*m, *m);

    // A decided `lv[v]` access reads or writes `base·acc` through the base
    // operand's vertex: `⟨s⟩:res ⊇ Arg(s, BASE)·acc`, or
    // `Arg(s, BASE)·acc ⊇ Arg(s, VALUE)`. Suffix congruence gives a load the
    // values at every symbolic path the base may denote, and the store rule
    // moves a store onto each of them, so a store through `map` reaches
    // `par_1@setP[c]`, as for a field.
    edge(p.clone(), AccessPath::arg_ret(*s), ba.clone(), ca.clone()) <--
        index_acc(p, s, acc, ca), load_crit(s),
        path_set(ps), if let Some(acc_path) = Path::try_cons(acc, Path::EMPTY),
        if let Some(ba) = admitted(ps, PathCheck::Index, &AccessPath::arg(*s, BASE_SLOT), None, &acc_path);
    edge(p.clone(), ba.clone(), AccessPath::arg(*s, VALUE_SLOT), ca.clone()) <--
        index_acc(p, s, acc, ca), store_crit(s),
        path_set(ps), if let Some(acc_path) = Path::try_cons(acc, Path::EMPTY),
        if let Some(ba) = admitted(ps, PathCheck::Index, &AccessPath::arg(*s, BASE_SLOT), None, &acc_path);

    // -- 6. guarded facts: staging until their guards close -------------

    /// `raw(q, f, c)`: `f` holds in `q` under `c`, where `c` has *open*
    /// guards — stated over an argument vertex of `q` rather than over one
    /// of its parameters — still to be resolved. Facts that arrive closed
    /// skip it.
    relation raw(Proc, Fact, Cond);

    open_guard(q.clone(), g) <-- raw(q, _, c), if let Some(g) = c.first_open(*q, *q);

    raw(q.clone(), f.clone(), c.discharge(&g, by, d)) <--
        raw(q, f, c), if let Some(g) = c.first_open(*q, *q),
        guard_alt(q, g, by, ds), for d in ds.iter();

    edge(q.clone(), a.clone(), b.clone(), Conds::single(c.clone())) <--
        raw(q, ?Fact::Edge(a, b), c), if c.is_closed_in(*q, *q);
    points(q.clone(), a.clone(), v.clone(), Conds::single(c.clone())) <--
        raw(q, ?Fact::Points(a, v), c), if c.is_closed_in(*q, *q);
    arg_points(q.clone(), a.clone(), v.clone(), Conds::single(c.clone())) <--
        raw(q, ?Fact::Points(a, v), c), if !a.is_base(), if matches!(a.base.base(), Base::Arg(..)),
        if c.is_closed_in(*q, *q);

    // -- the global frame (see the module doc) -------------------------------

    /// `global_frame(fr)`: the frame's name, [`ctadl_index::facts::GLOBAL_FRAME`].
    #[ds($crate::small_scan)]
    relation global_frame(Proc);
    global_frame(GLOBAL_FRAME);

    // Up, values: only a concrete one, under `{true}` whatever its condition
    // in `p` (see the module doc's *Globals*). A parameter, return or local
    // of `p` means nothing in the frame. Neither up rule pools an address
    // key, for the reason `pub_edge` publishes none.
    points(fr.clone(), w.clone(), v.clone(), Conds::always()) <--
        points(p, w, v, _), if w.base.is_global(), if !w.is_address(), if !v.is_path(),
        global_frame(fr), if p != fr;
    // Up, flows: `$g.p ∋ $h.q` in `p` under any condition, a flow between
    // two globals, is the frame edge `$g.p ⊇ $h.q` under `{true}`. Closure
    // in the frame then gives it the value `$h.q` too.
    edge(fr.clone(), w.clone(), x.clone(), Conds::always()) <--
        points(p, w, ?PtVal::Path(x), _), if w.base.is_global(), if x.base.is_global(),
        if w != x, if !w.is_address(),
        global_frame(fr), if p != fr;

    /// `frame_key(k, w)`: `w` is a key of the frame's `points`, and `k` is
    /// `w` or a proper prefix of it, so a read of `k` sees the frame at `w`.
    #[ds($crate::grouped)]
    relation frame_key(AccessPath, AccessPath);
    frame_key(k, w.clone()) <--
        global_frame(fr), points(fr, w, _, _),
        path_set(ps),
        for k in std::iter::once(w.clone()).chain(w.proper_prefixes(ps).map(|(k, _)| k));

    // The read: closure and destination-side congruence, with the frame
    // supplying the values. A read edge `x ⊇ k` and the frame's `v ∈ k.rest`
    // give `v ∈ x.rest`, under the read edge's condition (the frame's is
    // `{true}`). A global `x` reads nothing: `x ⊇ k` is a frame edge, whatever
    // its condition, and the frame reads it. The read edges are `frame_edge`
    // and the frame's values `frame_points` (see *Keyed joins*).
    points(q.clone(), x2.clone(), v.clone(), ce.and(cf)) <--
        frame_edge(q, x2, w, ce), frame_points(w, v, cf);

    /// `frame_offset_key(k, w)`: `w` is a key of the frame's `points`, and
    /// an offset or `#value` follows its proper prefix `k`.
    #[ds($crate::grouped)]
    relation frame_offset_key(AccessPath, AccessPath);
    frame_offset_key(k, w.clone()) <--
        global_frame(fr), points(fr, w, _, _), path_set(ps), for k in w.offset_prefixes(ps);

    // The read through a source `k.[m]`, adjusted as in destination-side
    // congruence: `x ⊇ $g.[100]` and the frame's `v ∈ $g.[108].deref` give
    // `v ∈ x.[8].deref`.
    points(q.clone(), x2, v.clone(), ce.and(cf)) <--
        frame_offset_key(k, w), edge_at_offset(q, k, m, x, ce),
        if !x.base.is_global(),
        global_frame(fr), if q != fr,
        if let Some((adjust, rest)) = w.adjusted_rest(k, *m),
        points(fr, w, v, cf),
        path_set(ps), if let Some(x2) = admitted(ps, PathCheck::FrameRead, x, adjust, &rest);

    /// `global_store(p, k, dst)`: an edge of `p` stores at the global path
    /// `dst`, and `k` is a proper prefix of it.
    #[ds($crate::grouped)]
    relation global_store(Proc, AccessPath, AccessPath);
    global_store(p.clone(), k, dst.clone()) <--
        edge(p, dst, _, _), if dst.base.is_global(),
        global_frame(fr), if p != fr,
        path_set(ps),
        for (k, _) in dst.proper_prefixes(ps);

    // The store rule, with the frame supplying the symbolic value: a store
    // through `$C.f` reads `$C.f`, so `$C.f.g ⊇ src` and the frame's
    // `$C.f ∋ $D.h` give `$D.h.g ⊇ src` in `p`, though `p` never reads
    // `$C.f` itself.
    edge(p.clone(), wr, src.clone(), ce.and(cf)) <--
        global_store(p, k, dst), edge(p, dst, src, ce),
        global_frame(fr), points(fr, k, ?PtVal::Path(w), cf),
        let rest = dst.strip_prefix(k).unwrap_or_default(), if !rest.is_value(),
        path_set(ps), if let Some(wr) = admitted(ps, PathCheck::Store, w, None, &rest);

    // The frame's facts, with `p` supplying the symbolic value: `p`'s
    // `$C.f ∋ w`, for a `w` of `p`'s own (a parameter path, say), cannot
    // pool, so the rules that join a frame fact with it run in `p`, as they
    // would if the frame's facts were `p`'s. The frame's side holds under
    // `{true}`, so each result carries the condition of `p`'s row. The rows
    // are `frame_alias`, `frame_store_at`, `frame_used_prefix` and
    // `frame_sym_at` (see *Keyed joins*).
    //
    // The store rule: the frame's store `$C.f.g ⊇ $D.h` gives `w.g ⊇ $D.h`
    // in `p`, a read edge, through which `p` reads the frame at `$D.h`.
    edge(p.clone(), wr, src.clone(), cp.clone()) <--
        frame_alias(k, p, w, cp), frame_store_at(k, rest, src),
        path_set(ps), if let Some(wr) = admitted(ps, PathCheck::Store, w, None, rest);
    // Source-side congruence over the paths the frame uses: `$C.f.g ∋ w.g`.
    points(p.clone(), u.clone(), PtVal::Path(wr), cp.clone()) <--
        frame_alias(k, p, w, cp), frame_used_prefix(k, rest, u),
        path_set(ps), if let Some(wr) = admitted(ps, PathCheck::CongruenceSrc, w, None, rest);
    // Closure, after source-side congruence or not: the frame's `$D.h ∋
    // $C.f.g` (its load `$D.h ⊇ $C.f.g`, or a chain of them) gives `$D.h ∋
    // w.g` in `p`. The frame needs no destination-side mirror and no store
    // through a frame edge: when `$D.h ∋ $C.f`, its own store rule moves a
    // store through `$D.h` onto `$C.f`, and its own congruence a value.
    points(p.clone(), z.clone(), PtVal::Path(wr), cp.clone()) <--
        frame_alias(k, p, w, cp), frame_sym_at(k, rest, z),
        path_set(ps), if let Some(wr) = if rest.is_empty() {
            Some(*w)
        } else {
            admitted(ps, PathCheck::CongruenceSrc, w, None, rest)
        };

    // -- keyed joins (performance) ----------------------------------------
    //
    // Ascent runs every delta variant of a rule in the order its clauses are
    // written, except that it iterates the smaller of the first two clauses
    // when they are plain clauses. A rule whose join key is computed from one
    // clause (`for (k, rest) in dst.proper_prefixes(ps)`) therefore scans that
    // whole relation each time the other one changes. Each relation here
    // holds such a computed key as a column, so the rule that reads it is a
    // two-clause join keyed the same way on both sides. Each holds nothing the
    // analysis does not already know: it is a projection of the relations in
    // its body.

    /// `store_at(p, k, rest, src, C)`: the edge `k·rest ⊇ src` of `p`, under
    /// `C`, is a store the store rule moves: `k` is a proper prefix of its
    /// destination, `rest` is not `#value`, and the destination is not
    /// rooted at `p`'s own parameter or return, a call's result, or an
    /// intent's delivery argument. Keyed by `(p, k)` for the store rule.
    #[ds($crate::lat)]
    relation store_at(Proc, AccessPath, Path, AccessPath, Conds);
    store_at(p.clone(), k, rest, src.clone(), ce.clone()) <--
        edge(p, dst, src, ce), if !dst.is_base(),
        if !dst.base.is_param_of(*p, *p), if !matches!(dst.base.base(), Base::Ret(_)),
        if !matches!(dst.base.base(), Base::ArgRet(..)),
        !delivery_arg(dst.base.clone()),
        path_set(ps),
        for (k, rest) in dst.proper_prefixes(ps), if !rest.is_value();

    /// `arg_store_at(p, k, rest, v, C)`: the `arg_points` row
    /// `k·rest ∋ v` of `p`, under `C`, with `k` a proper prefix of its path,
    /// `rest` not `#value`, and the vertex not an intent's delivery argument.
    /// Keyed by `(p, k)` for the store rule on `arg_points`.
    #[ds($crate::lat)]
    relation arg_store_at(Proc, AccessPath, Path, PtVal, Conds);
    arg_store_at(p.clone(), k, rest, v.clone(), cd.clone()) <--
        arg_points(p, dst, v, cd), !delivery_arg(dst.base.clone()),
        path_set(ps),
        for (k, rest) in dst.proper_prefixes(ps), if !rest.is_value();

    /// `frame_edge(q, x2, w, C)`: a read edge `x ⊇ k` of `q`, under `C`,
    /// where `k` is `w` or a proper prefix of it, `w = k·rest` is a key of the
    /// frame's `points`, and `x2 = x·rest` is where the frame's values at `w`
    /// land in `q`. A global `x` reads nothing, as the frame read says.
    /// Keyed by `w` for the frame read.
    #[ds($crate::lat)]
    relation frame_edge(Proc, AccessPath, AccessPath, Conds);
    frame_edge(q.clone(), x2, w.clone(), ce.clone()) <--
        frame_key(k, w), edge(q, x, k, ce),
        if !x.base.is_global(),
        global_frame(fr), if q != fr,
        let rest = w.strip_prefix(k).unwrap_or_default(),
        path_set(ps),
        if let Some(x2) = if rest.is_empty() {
            Some(*x)
        } else {
            admitted(ps, PathCheck::FrameRead, x, None, &rest)
        };

    /// `frame_points(w, v, C)`: the frame's `points` row `w ∋ v` under `C`,
    /// without the frame's name, so the frame read can key it by `w`.
    #[ds($crate::lat)]
    relation frame_points(AccessPath, PtVal, Conds);
    frame_points(w.clone(), v.clone(), cf.clone()) <--
        global_frame(fr), points(fr, w, v, cf);

    /// `frame_alias(k, p, w, C)`: the `points` row `k ∋ w` of `p`, under
    /// `C`, with `k` a global path and `w` a symbolic value of `p`'s own,
    /// not a global, so the frame cannot hold it. Keyed by `k` for
    /// `frame_store_at`, `frame_used_prefix` and `frame_sym_at`.
    #[ds($crate::lat)]
    relation frame_alias(AccessPath, Proc, AccessPath, Conds);
    frame_alias(k.clone(), p.clone(), w.clone(), cp.clone()) <--
        points(p, k, ?PtVal::Path(w), cp), if k.base.is_global(), if !w.base.is_global(),
        if *p != GLOBAL_FRAME;

    /// `frame_store_at(k, rest, src)`: the frame's `store_at` row, without
    /// the frame's name or its `{true}`. Keyed by `k` for `frame_alias`.
    #[ds($crate::grouped)]
    relation frame_store_at(AccessPath, Path, AccessPath);
    frame_store_at(k.clone(), rest.clone(), src.clone()) <--
        store_at(fr, k, rest, src, _), if *fr == GLOBAL_FRAME;

    /// `frame_used_prefix(k, rest, u)`: the frame's `used_prefix` row. Keyed
    /// by `k` for `frame_alias`.
    #[ds($crate::grouped)]
    relation frame_used_prefix(AccessPath, Path, AccessPath);
    frame_used_prefix(k.clone(), rest.clone(), u.clone()) <--
        used_prefix(fr, k, rest, u), if *fr == GLOBAL_FRAME;

    /// `frame_sym_at(k, rest, z)`: the frame's `z ∋ x` for a global path
    /// `x = k·rest`, `k` being `x` or a proper prefix of it. Keyed by `k`
    /// for `frame_alias`.
    #[ds($crate::grouped)]
    relation frame_sym_at(AccessPath, Path, AccessPath);
    frame_sym_at(k, rest, z.clone()) <--
        frame_points(z, ?PtVal::Path(x), _), if x.base.is_global(), path_set(ps),
        for (k, rest) in std::iter::once((*x, Path::EMPTY)).chain(x.proper_prefixes(ps));

    /// `root_key(p, r, a)`: `a` is a key of `p`'s `points` and `r` is its
    /// root. Keyed by `(p, r)` for `out_key` and the deep reads.
    #[ds($crate::grouped)]
    relation root_key(Proc, FlowVariable, AccessPath);
    root_key(p.clone(), a.base, a.clone()) <-- points(p, a, _, _);

    /// `out_key(p, a)`: `a` is a key of `p`'s `points` that `pub_edge` may
    /// publish as a destination: not an address, and out
    /// ([`crate::ir::isout`]) for its root's formal type. Keyed by `(p, a)`
    /// for `pub_src`.
    #[ds($crate::grouped)]
    relation out_key(Proc, AccessPath);
    out_key(p.clone(), a.clone()) <--
        out_root(p, r, t), root_key(p, r, a),
        if !a.is_address(), if isout(r, *t, &a.accessors);

    /// `pub_src(p, r, a, b, C)`: the `points` row `a ∋ b` of `p`, under `C`,
    /// with `a` an out key and `b` a symbolic value whose root is `r`. Keyed
    /// by `(p, r)` for `pub_edge`, which checks `r` against `p`'s published
    /// vocabulary.
    #[ds($crate::lat)]
    relation pub_src(Proc, FlowVariable, AccessPath, AccessPath, Conds);
    pub_src(p.clone(), b.base, a.clone(), b.clone(), cs.clone()) <--
        out_key(p, a), points(p, a, ?PtVal::Path(b), cs);

    /// `key_prefix(p, k, rest, a)`: `a = k·rest` is a key of `p`'s `points`
    /// and `k` a proper prefix of it. Keyed by `(p, k)` for `edge_ext`.
    #[ds($crate::grouped)]
    relation key_prefix(Proc, AccessPath, Path, AccessPath);
    key_prefix(p.clone(), k, rest, a.clone()) <--
        root_key(p, _, a), path_set(ps), for (k, rest) in a.proper_prefixes(ps);

    /// `offset_key(p, k, sub2)`: `sub2` is a key of `p`'s `points` and `k` a
    /// proper prefix of it that an offset or `#value` follows. Keyed by
    /// `(p, k)` for `edge_ext`.
    #[ds($crate::grouped)]
    relation offset_key(Proc, AccessPath, AccessPath);
    offset_key(p.clone(), k, sub2.clone()) <--
        root_key(p, _, sub2), path_set(ps), for k in sub2.offset_prefixes(ps);

    /// `edge_ext(p, sub2, sup2, C)`: an edge of `p`, under `C`, extended to
    /// a key `sub2` of `p`'s `points`: `sup2` receives the values at `sub2`
    /// by destination-side congruence. Keyed by `(p, sub2)` for that rule.
    /// It holds two kinds of rows: for an edge `sup ⊇ k` and `sub2 = k·rest`,
    /// `sup2 = sup·rest`; and for an edge whose source is an address `k.[m]`
    /// and `sub2 = k.[n].rest`, the adjusted `sup2 = sup.[n - m].rest`.
    #[ds($crate::lat)]
    relation edge_ext(Proc, AccessPath, AccessPath, Conds);
    edge_ext(p.clone(), sub2.clone(), sup2, ce.clone()) <--
        edge(p, sup, k, ce), key_prefix(p, k, rest, sub2),
        path_set(ps), if let Some(sup2) = admitted(ps, PathCheck::CongruenceDst, sup, None, rest);
    // The adjusted matches: `y ⊇ x.[8]` and a key `x.[12].f` give
    // `y.[4].f ⊇ x.[12].f`, so `v ∈ x.[12].f` gives `v ∈ y.[4].f`.
    // `sub2 = k.#value·rest` matches with no adjustment, and an offset never
    // matches a field. Keys without offsets or `#value` are not in
    // `offset_key`.
    edge_ext(p.clone(), sub2.clone(), sup2, ce.clone()) <--
        edge_at_offset(p, k, m, sup, ce), offset_key(p, k, sub2),
        if let Some((adjust, rest)) = sub2.adjusted_rest(k, *m),
        path_set(ps), if let Some(sup2) = admitted(ps, PathCheck::CongruenceDst, sup, adjust, &rest);

    /// `used_prefix(p, k, rest, w)`: `w = k·rest` is a path used in `p` and
    /// `k` a proper prefix of it. Keyed by `(p, k)` for source-side
    /// congruence.
    #[ds($crate::grouped)]
    relation used_prefix(Proc, AccessPath, Path, AccessPath);
    used_prefix(p.clone(), k, rest, w.clone()) <--
        path_used(p, w), path_set(ps), for (k, rest) in w.proper_prefixes(ps);
}

// Step 6's resolution of an open guard against `q`'s points-to set: the
// first three `guard_alt` rules discharge it (one per guard kind), the
// fourth renames it onto a parameter of `q`, and any other value derives
// nothing. A source of its own so other programs over a finished analysis
// can include the same rules.
ascent_source! { guard_rules:
    /// `open_guard(q, g)`: a staged fact in `q` must resolve the guard `g`
    /// next. Each program that includes these rules says what is staged.
    #[ds($crate::grouped)]
    relation open_guard(Proc, Guard);

    /// `guard_alt(q, g, by, C)`: in `q`, the open guard `g` is met under `C`.
    /// `by = None` discharges it; `by = Some(g′)` replaces it by the same
    /// requirement over one of `q`'s parameters.
    #[ds($crate::lat)]
    relation guard_alt(Proc, Guard, Option<Guard>, Conds);
    guard_alt(q.clone(), g.clone(), None, cs.clone()) <--
        open_guard(q, g), if !g.classes().is_empty(),
        let w = g.path().clone(), points(q, w, ?PtVal::Tag(l), cs),
        alloc_type(l, t), if g.admits_class(t);
    guard_alt(q.clone(), g.clone(), None, cs.clone()) <--
        open_guard(q, g), for c in g.consts(),
        let w = g.path().clone(), points(q, w, ?PtVal::Const(c2), cs), if c2 == c;
    guard_alt(q.clone(), g.clone(), None, cs.clone()) <--
        open_guard(q, g), if g.is_index_alloc(),
        let w = g.path().clone(), points(q, w, ?PtVal::Tag(_), cs);
    guard_alt(q.clone(), g.clone(), Some(g.with_path(w2.clone())), cs.clone()) <--
        open_guard(q, g),
        let w = g.path().clone(), points(q, w, ?PtVal::Path(w2), cs),
        if w2.base.is_param_of(*q, *q);
}

ascent! {
    #![measure_rule_times]
    #![generate_run_timeout]
    /// The analysis: every procedure's guarded summary, and every
    /// conditional decision at its holder, in one fixpoint.
    ///
    /// Build one with [`HybridAnalysis::for_program`] and `run()` it, or just
    /// call [`run_hybrid`].
    pub struct HybridAnalysis;

    // The EDB schema of `ir::Program`, included from the same source so the
    // two programs cannot drift apart. `for_program` copies the facts.
    include_source!(crate::ir::edb);
    include_source!(crate::analysis::hybrid_rules);
    include_source!(crate::analysis::guard_rules);
    include_source!(crate::deep::deep_rules);
}

/// Copies each relation of `from` into `to`, for [`copy_of`].
macro_rules! copy_edb_fields {
    ([$to:ident, $from:ident] $($name:ident($($ty:ident),*)),* $(,)?) => {
        $($to.$name = $from.$name.clone();)*
    };
}

/// A copy of `prog`, every relation of the shared `edb` schema cloned.
/// [`Program`] is not `Clone`: the engine moves its facts instead.
fn copy_of(prog: &Program) -> Program {
    let mut copy = Program::default();
    crate::dump::edb_relations!(copy_edb_fields, copy, prog);
    copy
}

/// Interns the paths and names the rules build from constants: an intent's
/// fields below its slot and below a delivery argument, and the
/// function-pointer signature. A rule then finds each of them already
/// interned, so the fixpoint interns nothing.
fn intern_rule_constants() {
    for f in [INTENT_FIELD, COMPONENT_FIELD, ACTION_FIELD, TYPE_FIELD] {
        let _ = Path::from_symbol_names([f]);
        let _ = Field::from(f);
    }
    let _ = fnptr_sig();
}

impl HybridAnalysis {
    /// The analysis over `prog`, ready to `run()`, with the default path set
    /// ([`PathSet::default_for`]).
    pub fn for_program(prog: &Program) -> HybridAnalysis {
        Self::for_program_with_paths(prog, PathSet::default_for(prog))
    }

    /// The analysis over `prog`, ready to `run()`, building only paths whose
    /// suffixes are in `paths`. The suffixes of `prog`'s own paths
    /// ([`PathSet::syntactic`]) are always added, so the set only bounds what
    /// the analysis composes. Panics if `prog` is invalid
    /// ([`Program::validate`]).
    pub fn for_program_with_paths(prog: &Program, paths: PathSet) -> HybridAnalysis {
        let paths = PathSetRef(Arc::new(paths.union(PathSet::syntactic(prog))));
        Self::from_program(copy_of(prog), paths)
    }

    /// The analysis over `prog`, ready to `run()`, with exactly the path set
    /// `paths`: each relation of `prog` is moved in, not copied, and nothing
    /// is added to `paths`. Panics if `prog` is invalid
    /// ([`Program::validate`]).
    // Ascent generates private index fields alongside the public relation
    // fields, so a struct literal is not available here.
    #[allow(clippy::field_reassign_with_default)]
    pub fn from_program(mut prog: Program, paths: PathSetRef) -> HybridAnalysis {
        if let Err(e) = prog.validate() {
            panic!("invalid program: {e}");
        }
        intern_rule_constants();
        let mut r = HybridAnalysis::default();
        r.path_set = vec![(paths,)];

        // Every relation of the shared `edb` schema, in declaration order.
        // `every_edb_relation_is_copied_into_the_analysis` keeps this list
        // from falling behind.
        r.procedure = std::mem::take(&mut prog.procedure);
        r.proc_type = std::mem::take(&mut prog.proc_type);
        r.proc_sig = std::mem::take(&mut prog.proc_sig);
        r.entry = std::mem::take(&mut prog.entry);
        r.in_proc = std::mem::take(&mut prog.in_proc);
        r.alloc = std::mem::take(&mut prog.alloc);
        r.alloc_type = std::mem::take(&mut prog.alloc_type);
        r.const_assign = std::mem::take(&mut prog.const_assign);
        r.assign = std::mem::take(&mut prog.assign);
        r.load_index_var = std::mem::take(&mut prog.load_index_var);
        r.store_index_var = std::mem::take(&mut prog.store_index_var);
        r.direct_call = std::mem::take(&mut prog.direct_call);
        r.virtual_call = std::mem::take(&mut prog.virtual_call);
        r.indirect_call = std::mem::take(&mut prog.indirect_call);
        r.actual_arg = std::mem::take(&mut prog.actual_arg);
        r.intent_send = std::mem::take(&mut prog.intent_send);
        r.intent_component = std::mem::take(&mut prog.intent_component);
        r.intent_filter = std::mem::take(&mut prog.intent_filter);
        r.bind_ret = std::mem::take(&mut prog.bind_ret);
        r.formal = std::mem::take(&mut prog.formal);
        r.formal_type = std::mem::take(&mut prog.formal_type);
        r.ret = std::mem::take(&mut prog.ret);
        r.direct_subtype = std::mem::take(&mut prog.direct_subtype);
        r.lookup = std::mem::take(&mut prog.lookup);
        r
    }

    /// The guarded summary of every procedure that has one, each constraint
    /// with its condition. Procedures with an empty summary are omitted.
    pub fn summaries(&self) -> BTreeMap<Proc, HybridSummary> {
        let mut out: BTreeMap<Proc, HybridSummary> = BTreeMap::new();
        for (p, sup, sub, cs) in &self.pub_edge {
            for c in cs.iter() {
                out.entry(*p).or_default().insert(Guarded {
                    constraint: Constraint::Path {
                        sup: *sup,
                        sub: *sub,
                    },
                    cond: c.clone(),
                });
            }
        }
        for (p, sup, v, cs) in &self.pub_points {
            for c in cs.iter() {
                out.entry(*p).or_default().insert(Guarded {
                    constraint: v.constrain(*sup),
                    cond: c.clone(),
                });
            }
        }
        out
    }

    /// `pt(ω)` in `p`, with the condition each value needs. A `PtVal::Path`
    /// is kept only when rooted at one of `p`'s parameters or its return —
    /// locals and placeholders are internal, and the values that flow
    /// through them are already in the set by transitivity.
    pub fn points_to_guarded(&self, p: &Proc, path: &AccessPath) -> BTreeSet<(PtVal, Cond)> {
        self.points
            .iter()
            .filter(|(q, w, _, _)| q == p && w == path)
            .filter(|(_, _, val, _)| match val {
                PtVal::Path(w) => self.pub_root.contains(&(*p, w.base)),
                _ => true,
            })
            .flat_map(|(_, _, val, cs)| cs.iter().map(move |c| (*val, c.clone())))
            .collect()
    }

    /// `pt(ω)` in `p`: every value it may hold, under some condition.
    pub fn points_to_path(&self, p: &Proc, path: &AccessPath) -> BTreeSet<PtVal> {
        self.points_to_guarded(p, path)
            .into_iter()
            .map(|(v, _)| v)
            .collect()
    }

    /// [`HybridAnalysis::points_to_path`] for a bare local of `p`.
    pub fn points_to(&self, p: &Proc, v: impl IntoRoot) -> BTreeSet<PtVal> {
        self.points_to_path(p, &AccessPath::new(v.into_root()))
    }

    /// The admissible path set this analysis was built with.
    pub fn paths(&self) -> &PathSet {
        &self.path_set[0].0
    }

    /// How many times a rule checked a path against the path set, admitted
    /// or not: the denominator of [`HybridAnalysis::paths_rejected`].
    pub fn paths_checked(&self) -> usize {
        self.paths().checked()
    }

    /// How many times a rule built a path the path set did not admit. A rule
    /// that re-fires may check the same candidate again, so this counts
    /// checks, not distinct paths.
    pub fn paths_rejected(&self) -> usize {
        self.paths().rejected()
    }

    /// `(checked, rejected)` path-set checks made by `rule`, to say which
    /// rule builds the candidates the set admits or rejects.
    pub fn paths_checks_by(&self, rule: PathCheck) -> (usize, usize) {
        self.paths().checks_by(rule)
    }
}

/// Every `#[ds(crate::lat)]` and `#[ds(crate::grouped)]` relation of [`hybrid_rules`],
/// [`guard_rules`] and [`crate::deep::deep_rules`], with its store, for
/// [`crate::lat::collect_rows!`] on either program.
macro_rules! lat_relations {
    ($s:ident) => {
        crate::lat::collect_rows!(
            $s;
            edge __edge_ind_common,
            points __points_ind_common,
            edge_at_offset __edge_at_offset_ind_common,
            pub_edge __pub_edge_ind_common,
            pub_points __pub_points_ind_common,
            call_site __call_site_ind_common,
            arg_points __arg_points_ind_common,
            resolve __resolve_ind_common,
            intent_str __intent_str_ind_common,
            index_acc __index_acc_ind_common,
            store_at __store_at_ind_common,
            arg_store_at __arg_store_at_ind_common,
            frame_edge __frame_edge_ind_common,
            frame_points __frame_points_ind_common,
            frame_alias __frame_alias_ind_common,
            frame_store_at __frame_store_at_ind_common,
            frame_used_prefix __frame_used_prefix_ind_common,
            frame_sym_at __frame_sym_at_ind_common,
            pub_src __pub_src_ind_common,
            edge_ext __edge_ext_ind_common,
            guard_alt __guard_alt_ind_common,
            eff_direct __eff_direct_ind_common,
            crit_origin __crit_origin_ind_common,
            dispatch_classes __dispatch_classes_ind_common,
            crit_dispatch __crit_dispatch_ind_common,
            decisive_slot __decisive_slot_ind_common,
            decisive_key __decisive_key_ind_common,
            formal_ty __formal_ty_ind_common,
            path_used __path_used_ind_common,
            call_in __call_in_ind_common,
            pub_root __pub_root_ind_common,
            demand __demand_ind_common,
            witness __witness_ind_common,
            witness_const __witness_const_ind_common,
            frame_key __frame_key_ind_common,
            frame_offset_key __frame_offset_key_ind_common,
            global_store __global_store_ind_common,
            root_key __root_key_ind_common,
            out_key __out_key_ind_common,
            key_prefix __key_prefix_ind_common,
            offset_key __offset_key_ind_common,
            used_prefix __used_prefix_ind_common,
            open_guard __open_guard_ind_common,
            deep_summary __deep_summary_ind_common,
            deep_assign __deep_assign_ind_common,
            deep_str_at __deep_str_at_ind_common,
            deep_under __deep_under_ind_common,
            deep_above __deep_above_ind_common,
            deep_out __deep_out_ind_common,
            site_out __site_out_ind_common,
            site_nest __site_nest_ind_common,
            site_dst __site_dst_ind_common,
        )
    };
}

/// Relations, read-only after `run()`: each the generated field of its name.
impl HybridAnalysis {
    /// Moves the rows of every `#[ds(crate::lat)]` and `#[ds(crate::grouped)]` relation out of
    /// its store into its field, where the accessors below and the other modules read them:
    /// call it after a run, even one stopped early. A relation whose store is empty keeps its
    /// rows: a run moves the seeds into the store, so only one that never ran keeps its seeds.
    pub fn collect_lat_rows(&mut self) {
        lat_relations!(self);
    }

    /// `edge(p, sup, sub, C)`: the constraint `sup ⊇ sub` of `p`'s abstract
    /// state, holding under any of the conditions in `C`.
    pub fn edge(&self) -> &[(Proc, AccessPath, AccessPath, Conds)] {
        &self.edge
    }

    /// [`HybridAnalysis::edge`], to seed rows before `run()`.
    pub fn edge_mut(&mut self) -> &mut Vec<(Proc, AccessPath, AccessPath, Conds)> {
        self.edge.rows_mut()
    }

    /// `points(p, ω, v, C)`: `v ∈ pt(ω)` under any of `C`.
    pub fn points(&self) -> &[(Proc, AccessPath, PtVal, Conds)] {
        &self.points
    }

    /// `pub_edge(p, sup, sub, C)`: `sup ⊇ sub` in `p`'s summary under `C`.
    pub fn pub_edge(&self) -> &[(Proc, AccessPath, AccessPath, Conds)] {
        &self.pub_edge
    }

    /// `pub_points(p, a, v, C)`: `a ∋ v` in `p`'s summary under `C`, for an
    /// allocation or constant `v`.
    pub fn pub_points(&self) -> &[(Proc, AccessPath, PtVal, Conds)] {
        &self.pub_points
    }

    /// `pub_root(p, b)`: the published vocabulary of `p`: its symbolic
    /// parameters and return, and every global some fact of `p` mentions.
    pub fn pub_root(&self) -> &[(Proc, FlowVariable)] {
        &self.pub_root
    }

    /// `arg_points(q, ⟨s⟩:arg_i.rest, v, C)`: a callee's value instantiated
    /// below an argument vertex, as in `points`.
    pub fn arg_points(&self) -> &[(Proc, AccessPath, PtVal, Conds)] {
        &self.arg_points
    }

    /// `call_site(q, s, callee, C)`: the call `s` in `q` goes to `callee`
    /// under `C`.
    pub fn call_site(&self) -> &[(Proc, Stmt, Proc, Conds)] {
        &self.call_site
    }

    /// `critical(s)`: `s` is a critical statement, decided at its holder.
    pub fn critical(&self) -> &[(Stmt,)] {
        &self.critical
    }

    /// `eff_direct(s, callee)`: callsites whose callee is statically known,
    /// and so may be summarized and inlined outright.
    pub fn eff_direct(&self) -> &[(Stmt, Proc)] {
        &self.eff_direct
    }

    /// `demand(q, s, w)`: the path `w`, rooted at one of `q`'s parameters,
    /// flows into the decisive operand of the critical statement `s`.
    pub fn demand(&self) -> &[(Proc, Stmt, AccessPath)] {
        &self.demand
    }

    /// `demand_arg(q, s, w)`: a demanded path renamed into `q`, onto the
    /// argument vertex of a call to its holder.
    pub fn demand_arg(&self) -> &[(Proc, Stmt, AccessPath)] {
        &self.demand_arg
    }

    /// `witness(s, callee)`: some object that reaches the decisive operand
    /// of the call `s` dispatches to `callee`.
    pub fn witness(&self) -> &[(Stmt, Proc)] {
        &self.witness
    }

    /// `witness_const(s, c)`: the constant `c` reaches the index of `s`.
    pub fn witness_const(&self) -> &[(Stmt, Const)] {
        &self.witness_const
    }

    /// `witness_alloc(s)`: an allocation reaches the index of `s`, so `[π]`
    /// is a possible outcome.
    pub fn witness_alloc(&self) -> &[(Stmt,)] {
        &self.witness_alloc
    }

    /// `resolve(m, s, callee, C)`: the critical call `s` in `m` goes to
    /// `callee` under `C`.
    pub fn resolve(&self) -> &[(Proc, Stmt, Proc, Conds)] {
        &self.resolve
    }

    /// `index_acc(m, s, acc, C)`: the access `s` in `m` uses `acc` under `C`.
    pub fn index_acc(&self) -> &[(Proc, Stmt, PathSegment, Conds)] {
        &self.index_acc
    }

    /// `raw(q, f, c)`: `f` holds in `q` under `c`, where `c` has *open*
    /// guards still to be resolved.
    pub fn raw(&self) -> &[(Proc, Fact, Cond)] {
        &self.raw
    }

    /// `open_guard(q, g)`: a staged fact in `q` must resolve the guard `g`
    /// next.
    pub fn open_guard(&self) -> &[(Proc, Guard)] {
        &self.open_guard
    }
}

/// Run the analysis on `prog`.
///
/// No k-limit: conditional decisions, their instantiation in callers and
/// their discharge are all positive rules of the same stratum.
pub fn run_hybrid(prog: &Program) -> HybridAnalysis {
    let mut analysis = HybridAnalysis::for_program(prog);
    analysis.run();
    analysis.collect_lat_rows();
    analysis
}

/// [`run_hybrid`], building only paths whose suffixes are in `paths` (see
/// [`HybridAnalysis::for_program_with_paths`]).
pub fn run_hybrid_with_paths(prog: &Program, paths: PathSet) -> HybridAnalysis {
    let mut analysis = HybridAnalysis::for_program_with_paths(prog, paths);
    analysis.run();
    analysis.collect_lat_rows();
    analysis
}

/// Present `holder`'s summary one guarded constraint a line, in the order of
/// the names the lines print.
pub fn render_summary(holder: &Proc, summary: &HybridSummary) -> Vec<String> {
    let cx = names::cx(*holder);
    let mut rows: Vec<&Guarded> = summary.iter().collect();
    rows.sort_by(|a, b| guarded_cmp_in(cx, a, b));
    rows.into_iter().map(|g| g.show(cx).to_string()).collect()
}

/// The same rules under Ascent's *parallel* backend, for a fixpoint on more
/// than one thread. Both programs include the one [`hybrid_rules`] source,
/// so they cannot drift apart.
pub mod parallel {
    use ascent::ascent_par;

    use super::*;

    ascent_par! {
        #![measure_rule_times]
        #![generate_run_timeout]
        pub struct ParallelHybridAnalysis;

        include_source!(crate::ir::edb);
        include_source!(crate::analysis::hybrid_rules);
        include_source!(crate::analysis::guard_rules);
        include_source!(crate::deep::deep_rules);
    }

    /// A relation's rows, moved between the serial program's field and the parallel one's:
    /// a `Vec` and a `boxcar::Vec`, or for a lattice relation a [`crate::lat::LatRel`] and a
    /// [`crate::lat::CLatRel`].
    fn moved<T, S: FromIterator<T>>(rows: impl IntoIterator<Item = T>) -> S {
        rows.into_iter().collect()
    }

    impl ParallelHybridAnalysis {
        /// [`HybridAnalysis::collect_lat_rows`].
        fn collect_lat_rows(&mut self) {
            lat_relations!(self);
        }
    }

    macro_rules! edb_into_par {
        ([$to:ident, $from:ident] $($name:ident($($ty:ident),*)),* $(,)?) => {
            $($to.$name = moved(std::mem::take(&mut $from.$name));)*
        };
    }
    macro_rules! derived_into_par {
        ([$to:ident, $from:ident] $($name:ident),* $(,)?) => {
            $($to.$name = moved(std::mem::take(&mut $from.$name));)*
        };
    }
    macro_rules! edb_from_par {
        ([$to:ident, $from:ident] $($name:ident($($ty:ident),*)),* $(,)?) => {
            $($to.$name = moved(std::mem::take(&mut $from.$name));)*
        };
    }
    macro_rules! derived_from_par {
        ([$to:ident, $from:ident] $($name:ident),* $(,)?) => {
            $($to.$name = moved(std::mem::take(&mut $from.$name));)*
        };
    }

    /// Runs `h` to its fixpoint on `threads` threads, or until `stop`
    /// returns true, as [`HybridAnalysis::run_until`] does. The relations
    /// move into the parallel program and back, so `h` afterwards holds what
    /// the run derived, without its indices. Returns whether the run reached
    /// its fixpoint, and the run's [`HybridAnalysis::scc_times_summary`].
    pub fn run_until(
        h: &mut HybridAnalysis,
        threads: usize,
        stop: impl FnMut() -> bool + Send,
    ) -> (bool, String) {
        let mut par = ParallelHybridAnalysis::default();
        crate::dump::edb_relations!(edb_into_par, par, h);
        crate::stats::derived_relations!(derived_into_par, par, h);
        par.path_set = moved(std::mem::take(&mut h.path_set));
        let pool = ascent::rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .expect("the fixpoint's thread pool");
        let reached = pool.install(|| par.run_until(stop));
        let scc_times = par.scc_times_summary();
        par.collect_lat_rows();
        crate::dump::edb_relations!(edb_from_par, h, par);
        crate::stats::derived_relations!(derived_from_par, h, par);
        h.path_set = moved(std::mem::take(&mut par.path_set));
        (reached, scc_times)
    }
}

#[cfg(test)]
mod parallel_tests {
    use super::*;

    /// Every relation of `h`, each row printed and the rows sorted.
    fn rows(h: &HybridAnalysis) -> Vec<(&'static str, Vec<String>)> {
        let mut out = Vec::new();
        macro_rules! edb {
            ([$out:ident, $h:ident] $($name:ident($($ty:ident),*)),* $(,)?) => {
                $($out.push((stringify!($name), sorted(&$h.$name)));)*
            };
        }
        macro_rules! derived {
            ([$out:ident, $h:ident] $($name:ident),* $(,)?) => {
                $($out.push((stringify!($name), sorted(&$h.$name)));)*
            };
        }
        crate::dump::edb_relations!(edb, out, h);
        crate::stats::derived_relations!(derived, out, h);
        out
    }

    fn sorted<R: std::fmt::Debug>(rows: &[R]) -> Vec<String> {
        let mut v: Vec<String> = rows.iter().map(|r| format!("{r:?}")).collect();
        v.sort();
        v
    }

    #[test]
    fn the_parallel_fixpoint_derives_what_the_serial_one_does() {
        for prog in [
            crate::figure1::program(),
            crate::figure5::program(),
            crate::families::fanin(3, 2),
        ] {
            let serial = run_hybrid(&prog);
            let mut par = HybridAnalysis::for_program(&prog);
            let (reached, scc_times) = parallel::run_until(&mut par, 4, || false);
            assert!(reached);
            assert!(!scc_times.is_empty());
            assert_eq!(rows(&par), rows(&serial));
        }
    }
}
