//! Function-pointer (indirect) calls. A function value is rows only:
//! `x = &f` is `alloc(s, x, "&f")`, `alloc_type("&f", "$fn:f")` and
//! `lookup("$fn:f", FNPTR_SIG, f)`. A call `fp(a_0, …)` is
//! `indirect_call(s, fp)`, with `fp` the actual at `CALLEE_SLOT` and the
//! real arguments at slots 0, 1, …. Every indirect call is critical, decided
//! on its `CALLEE_SLOT` operand against `FNPTR_SIG`, with no CHA shortcut:
//! a callee operand that holds an allocation decides it outright, a path
//! over a parameter decides it under `w : $fn:callee`, the guard that `w` holds `&callee`.
//!
//! Most callees here are *targets*: `t(v) { $Seen.t = v; return v; }`. The
//! global frame's `$Seen.t` then says what `t`'s `par_0` received over the
//! whole program, or might have: a write into a global is pooled whatever
//! its guard, so it over-approximates. The return says what one call passed
//! through.

use std::collections::BTreeSet;

use ctadl_index_simple::access_path::{AccessPath, Constraint, Show};
use ctadl_index_simple::analysis::{
    CALLEE_SLOT, HybridAnalysis, render_summary, run_hybrid,
};
use ctadl_index_simple::cond::{Cond, Guard, Guarded};
use ctadl_index_simple::families;
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names::{self, alloc, cx, global_id, stmt};

mod common;

use common::B;

fn p(x: &str) -> Proc {
    names::proc_(x)
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn procs(items: &[&str]) -> BTreeSet<Proc> {
    items.iter().map(|s| p(s)).collect()
}

/// `pt(v)` for a local of `proc_`, rendered.
fn pt(h: &HybridAnalysis, proc_: &str, v: &str) -> BTreeSet<String> {
    h.points_to(&p(proc_), v)
        .iter()
        .map(|v| v.show(cx(p(proc_))).to_string())
        .collect()
}

/// What the target `t`'s `par_0` received anywhere: the frame's `$Seen.t`.
fn seen(h: &HybridAnalysis, t: &str) -> BTreeSet<String> {
    h.points_to_path(&GLOBAL_FRAME, &AccessPath::global(global_id("Seen", t)))
        .iter()
        .map(|v| v.show(cx(GLOBAL_FRAME)).to_string())
        .collect()
}

/// The callees `s` reaches from `proc_` unconditionally, per the report.
fn callees(h: &HybridAnalysis, proc_: &str, s: &str) -> BTreeSet<Proc> {
    h.report().callees_of(&p(proc_), &stmt(s))
}

/// The `resolve` rows for `s`, as `(holder, callee, holds always)`.
fn resolved(h: &HybridAnalysis, s: &str) -> BTreeSet<(Proc, Proc, bool)> {
    let s = stmt(s);
    h.resolve()
        .iter()
        .filter(|(_, t, _, _)| *t == s)
        .map(|(m, _, callee, cs)| (*m, *callee, cs.holds_always()))
        .collect()
}

/// The `call_site` rows for `s`, as `(caller, callee)`.
fn call_sites(h: &HybridAnalysis, s: &str) -> BTreeSet<(Proc, Proc)> {
    let s = stmt(s);
    h.call_site()
        .iter()
        .filter(|(_, t, _, _)| *t == s)
        .map(|(q, _, callee, _)| (*q, *callee))
        .collect()
}

/// `w : $fn:callee` alone: `w` holds `callee`'s function value.
fn fn_guard(w: AccessPath, callee: &str) -> Cond {
    Cond::from_guards([Guard::class_is(w, names::ty(&format!("$fn:{callee}")))])
}

fn entry(b: &mut B, name: &str) {
    b.proc_(name, &[]);
    b.prog.entry.push((p(name),));
}

/// `t(v) { $Seen.t = v; return v; }`.
fn target(b: &mut B, t: &str) {
    let v = format!("v@{t}");
    b.proc_(t, &[&v]);
    b.assign(&format!("{t}1"), t, global("Seen", t), &[], v.as_str(), &[]);
    b.ret(t, &v);
}

/// ```text
/// f(v) { $Seen.f = v; return v; }
/// main() { a = new A; x = &f; r = x(a); }
/// ```
fn local_program() -> Program {
    let mut b = B::default();
    target(&mut b, "f");
    entry(&mut b, "main");
    b.alloc("M1", "main", "a", "la", "A");
    b.fnaddr("M2", "main", "x", "f");
    b.fcall_ret("M3", "main", "r", "x", &["a"]);
    b.finish()
}

/// ```text
/// g(p, a) { r = p(a); return r; }
/// m1() { o1 = new O; fp = &f; res = g(fp, o1); }
/// m2() { o2 = new O; fp = &h; res = g(fp, o2); }
/// ```
fn through_param_program() -> Program {
    let mut b = B::default();
    target(&mut b, "f");
    target(&mut b, "h");
    b.proc_("g", &["p@g", "a@g"]);
    b.fcall_ret("G1", "g", "r@g", "p@g", &["a@g"]);
    b.ret("g", "r@g");
    for (m, t) in [("m1", "f"), ("m2", "h")] {
        entry(&mut b, m);
        let o = format!("o{}", &m[1..]);
        b.alloc(&format!("{m}_1"), m, &o, &format!("l{o}"), "O");
        b.fnaddr(&format!("{m}_2"), m, "fp", t);
        b.call_ret(&format!("{m}_3"), m, "res", "g", &["fp", &o]);
    }
    b.finish()
}

/// ```text
/// f() { m = new M; return m; }
/// g(q) { t = q.cb; r = t(); return r; }
/// main() { o = new O; fp = &f; o.cb = fp; res = g(o); }
/// ```
fn field_program() -> Program {
    let mut b = B::default();
    b.proc_("f", &[]);
    b.alloc("F1", "f", "m@f", "lm@f", "M");
    b.ret("f", "m@f");
    b.proc_("g", &["q@g"]);
    b.assign("G1", "g", "t@g", &[], "q@g", &["cb"]);
    b.fcall_ret("G2", "g", "r@g", "t@g", &[]);
    b.ret("g", "r@g");
    entry(&mut b, "main");
    b.alloc("M1", "main", "o", "lo", "O");
    b.fnaddr("M2", "main", "fp", "f");
    b.assign("M3", "main", "o", &["cb"], "fp", &[]);
    b.call_ret("M4", "main", "res", "g", &["o"]);
    b.finish()
}

/// ```text
/// main() { a = new A; x = &f; x = &h; r = x(a); }
/// ```
fn two_targets_program() -> Program {
    let mut b = B::default();
    target(&mut b, "f");
    target(&mut b, "h");
    entry(&mut b, "main");
    b.alloc("M1", "main", "a", "la", "A");
    b.fnaddr("M2", "main", "x", "f");
    b.fnaddr("M3", "main", "x", "h");
    b.fcall_ret("M4", "main", "r", "x", &["a"]);
    b.finish()
}

/// ```text
/// init() { fp = &f; $G.fp = fp; }            // entry
/// main() { a = new A; x = $G.fp; r = x(a); }  // entry
/// ```
fn global_program() -> Program {
    let mut b = B::default();
    target(&mut b, "f");
    entry(&mut b, "init");
    b.fnaddr("I1", "init", "fp", "f");
    b.assign("I2", "init", global("G", "fp"), &[], "fp", &[]);
    entry(&mut b, "main");
    b.alloc("M1", "main", "a", "la", "A");
    b.assign("M2", "main", "x", &[], global("G", "fp"), &[]);
    b.fcall_ret("M3", "main", "r", "x", &["a"]);
    b.finish()
}

/// ```text
/// main() { a = new A; x = &f; y = new O; r = y(a); s = x(a); }
/// ```
/// `&f` is the only address taken, so `FNPTR_SIG` has one target, but `y`
/// holds no function value.
fn never_reaches_program() -> Program {
    let mut b = B::default();
    target(&mut b, "f");
    entry(&mut b, "main");
    b.alloc("M1", "main", "a", "la", "A");
    b.fnaddr("M2", "main", "x", "f");
    b.alloc("M3", "main", "y", "ly", "O");
    b.fcall_ret("M4", "main", "r", "y", &["a"]);
    b.fcall_ret("M5", "main", "s", "x", &["a"]);
    b.finish()
}

/// ```text
/// main() { x = &f; y = &h; x(y); }
/// ```
fn callback_arg_program() -> Program {
    let mut b = B::default();
    target(&mut b, "f");
    target(&mut b, "h");
    entry(&mut b, "main");
    b.fnaddr("M1", "main", "x", "f");
    b.fnaddr("M2", "main", "y", "h");
    b.fcall("M3", "main", "x", &["y"]);
    b.finish()
}

/// ```text
/// mk() { t = &f; return t; }
/// main() { a = new A; x = mk(); r = x(a); }
/// ```
fn returned_program() -> Program {
    let mut b = B::default();
    target(&mut b, "f");
    b.proc_("mk", &[]);
    b.fnaddr("K1", "mk", "t@mk", "f");
    b.ret("mk", "t@mk");
    entry(&mut b, "main");
    b.alloc("M1", "main", "a", "la", "A");
    b.call_ret("M2", "main", "x", "mk", &[]);
    b.fcall_ret("M3", "main", "r", "x", &["a"]);
    b.finish()
}

fn all_programs() -> Vec<(&'static str, Program)> {
    vec![
        ("local", local_program()),
        ("through_param", through_param_program()),
        ("field", field_program()),
        ("two_targets", two_targets_program()),
        ("global", global_program()),
        ("never_reaches", never_reaches_program()),
        ("callback_arg", callback_arg_program()),
        ("returned", returned_program()),
    ]
}

// =========================================================================
// The tests
// =========================================================================

// `x = &f; x(a)`: the callee operand holds the allocation `&f`, so the call
// is decided in `main` outright. `a` lands on `f`'s `par_0` — argument 0 is
// the first real argument, not the callee — and `&f` does not.
#[test]
fn a_local_function_pointer_is_resolved_unconditionally() {
    let h = run_hybrid(&local_program());
    assert_eq!(
        resolved(&h, "M3"),
        BTreeSet::from([(p("main"), p("f"), true)])
    );
    assert_eq!(callees(&h, "main", "M3"), procs(&["f"]));
    assert_eq!(pt(&h, "main", "x"), set(&["{&f}"]));
    assert_eq!(pt(&h, "main", "r"), set(&["{la}"]));
    assert_eq!(seen(&h, "f"), set(&["{la}"]));
}

// `g(p, a) { p(a) }` called with `&f` and with `&h`: `g` decides its call
// once per witnessed target, each under `par_0@g : $fn:target`, and each caller
// discharges only its own. The two callers' arguments never mix in what the
// calls return. They do in the targets' `$Seen` globals: a flow from a
// parameter into a global is published under `{true}` (the frame is
// context-insensitive on the write side), so `g`'s `$Seen.f ⊇ par_1@g` and
// `$Seen.h ⊇ par_1@g` hold at both callers.
#[test]
fn a_function_pointer_parameter_is_decided_per_caller() {
    let h = run_hybrid(&through_param_program());
    let g = p("g");
    let summary = h.summaries().remove(&g).unwrap_or_default();
    for t in ["f", "h"] {
        let want = Guarded {
            constraint: Constraint::Path {
                sup: AccessPath::ret(),
                sub: AccessPath::param(1),
            },
            cond: fn_guard(AccessPath::param(0), t),
        };
        assert!(
            summary.contains(&want),
            "g's summary lacks {}: {:?}",
            want.show(cx(g)),
            render_summary(&g, &summary)
        );
    }
    assert_eq!(
        resolved(&h, "G1"),
        BTreeSet::from([(g, p("f"), false), (g, p("h"), false)])
    );
    assert_eq!(callees(&h, "m1", "G1"), procs(&["f"]));
    assert_eq!(callees(&h, "m2", "G1"), procs(&["h"]));
    assert_eq!(pt(&h, "m1", "res"), set(&["{lo1}"]));
    assert_eq!(pt(&h, "m2", "res"), set(&["{lo2}"]));
    assert_eq!(seen(&h, "f"), set(&["{lo1}", "{lo2}"]));
    assert_eq!(seen(&h, "h"), set(&["{lo1}", "{lo2}"]));
}

// `o.cb = &f; g(o)` with `g(q) { t = q.cb; t() }`: the demand on
// `par_0@g.cb` reaches `main`, which finds `&f` there and decides the call.
#[test]
fn a_function_pointer_in_a_field_is_decided_by_the_caller() {
    let h = run_hybrid(&field_program());
    assert_eq!(
        resolved(&h, "G2"),
        BTreeSet::from([(p("g"), p("f"), false)])
    );
    assert_eq!(callees(&h, "main", "G2"), procs(&["f"]));
    assert_eq!(pt(&h, "main", "res"), set(&["{lm@f}"]));
    let summary = h.summaries().remove(&p("g")).unwrap_or_default();
    let want = Guarded {
        constraint: Constraint::Tag {
            sup: AccessPath::ret(),
            sub: alloc("lm@f"),
        },
        cond: fn_guard(AccessPath::param(0).field("cb"), "f"),
    };
    assert!(
        summary.contains(&want),
        "g's summary lacks {}: {:?}",
        want.show(cx(p("g"))),
        render_summary(&p("g"), &summary)
    );
}

// Two addresses assigned into `x`: the call goes to both, unconditionally.
#[test]
fn a_pointer_with_two_targets_calls_both() {
    let h = run_hybrid(&two_targets_program());
    assert_eq!(
        resolved(&h, "M4"),
        BTreeSet::from([(p("main"), p("f"), true), (p("main"), p("h"), true)])
    );
    assert_eq!(callees(&h, "main", "M4"), procs(&["f", "h"]));
    assert_eq!(seen(&h, "f"), set(&["{la}"]));
    assert_eq!(seen(&h, "h"), set(&["{la}"]));
}

// `$G.fp = &f` in one entry, `x = $G.fp; x()` in another: the frame gives
// `x` the value `&f`, which decides the call outright. No guard or demand is
// stated over a global.
#[test]
fn a_function_pointer_read_from_a_global_is_resolved() {
    let h = run_hybrid(&global_program());
    assert_eq!(
        resolved(&h, "M3"),
        BTreeSet::from([(p("main"), p("f"), true)])
    );
    assert_eq!(callees(&h, "main", "M3"), procs(&["f"]));
    assert_eq!(pt(&h, "main", "r"), set(&["{la}"]));
    let s = stmt("M3");
    assert!(
        !h.demand().iter().any(|(_, t, _)| *t == s),
        "{:?}",
        h.demand()
    );
}

// `&f` is the only function whose address is taken, so `FNPTR_SIG` has a
// single target, but `y` holds an ordinary object: the call through `y`
// goes nowhere. The call through `x` in the same procedure still reaches
// `f`. This catches an indirect call devirtualized by `sig_size == 1`.
#[test]
fn a_call_through_a_non_function_value_reaches_nothing() {
    let h = run_hybrid(&never_reaches_program());
    assert_eq!(resolved(&h, "M4"), BTreeSet::new());
    assert_eq!(call_sites(&h, "M4"), BTreeSet::new());
    assert_eq!(callees(&h, "main", "M4"), BTreeSet::new());
    assert_eq!(pt(&h, "main", "r"), BTreeSet::new());

    assert_eq!(
        resolved(&h, "M5"),
        BTreeSet::from([(p("main"), p("f"), true)])
    );
    assert_eq!(call_sites(&h, "M5"), BTreeSet::from([(p("main"), p("f"))]));
    assert_eq!(pt(&h, "main", "s"), set(&["{la}"]));
    assert_eq!(seen(&h, "f"), set(&["{la}"]));
}

// `x = &f; y = &h; x(y)`: only `x` is the callee operand. `y` is argument
// 0, so `f`'s `par_0` gets `&h`; `h` is never called; and the callee and
// argument operands do not leak into each other through their vertices.
#[test]
fn a_callback_passed_as_argument_0_is_not_the_callee() {
    let h = run_hybrid(&callback_arg_program());
    assert_eq!(
        resolved(&h, "M3"),
        BTreeSet::from([(p("main"), p("f"), true)])
    );
    assert_eq!(callees(&h, "main", "M3"), procs(&["f"]));
    assert_eq!(pt(&h, "main", "x"), set(&["{&f}"]));
    assert_eq!(pt(&h, "main", "y"), set(&["{&h}"]));
    assert_eq!(seen(&h, "f"), set(&["{&h}"]));
    assert_eq!(seen(&h, "h"), BTreeSet::new());
}

// `x = mk(); x(a)` where `mk` returns `&f`: the value arrives through the
// known call's result vertex and decides the call outright.
#[test]
fn a_returned_function_pointer_is_resolved() {
    let h = run_hybrid(&returned_program());
    assert_eq!(
        resolved(&h, "M3"),
        BTreeSet::from([(p("main"), p("f"), true)])
    );
    assert_eq!(callees(&h, "main", "M3"), procs(&["f"]));
    assert_eq!(pt(&h, "main", "r"), set(&["{la}"]));
}

// The analysis's entry points and reports take a program with a
// `CALLEE_SLOT` actual without panicking, and no program holds a
// placeholder as a value.
#[test]
fn every_entry_point_takes_a_callee_slot_actual() {
    for (name, prog) in all_programs() {
        assert!(
            prog.actual_arg.iter().any(|(_, i, _, _)| *i == CALLEE_SLOT),
            "{name}"
        );
        prog.validate().unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(families::edb_size(&prog) > 0, "{name}");
        let h = run_hybrid(&prog);
        for (q, summary) in &h.summaries() {
            let _ = render_summary(q, summary);
        }
        let report = h.report();
        let _ = report.dispatches();
        for (s, q, _) in &prog.in_proc {
            let _ = report.decisions_of(q, s);
            let _ = report.callees_of(q, s);
            let _ = report.accessors_of(q, s);
        }
        let _ = format!("{:?} {:?} {:?}", h.points(), h.edge(), h.resolve());
        let _ = h.relation_sizes_summary();
    }
    common::assert_no_placeholder_values(
        all_programs()
            .into_iter()
            .map(|(name, prog)| (name, run_hybrid(&prog))),
    );
}
