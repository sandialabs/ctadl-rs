//! Android intents as a critical kind.
//!
//! An intent send `intent_send(s, k)` is critical. Its intent is the operand
//! at `INTENT_SLOT`, and the strings at the intent's `<component>`,
//! `<action>` and `<type>` decide it: a component name selects the manifest
//! components of kind `k` with that name (explicit), an action the filters
//! of kind `k` for it, with a MIME type that matches the intent's type when
//! the filter names one (implicit). Strings are `PtVal::Const` values, so a
//! string that arrives through a parameter is demanded up to the callers,
//! witnessed there, and the send is decided under the guard that the
//! parameter path holds it (`Guard::IndexConst`, which states exactly
//! that).
//!
//! A decision is a `resolve` row, so the receiver's entry method is
//! instantiated at the send like a callee. The intent is delivered one way,
//! to the receiver's parameters that `IntentKind::delivered_to` names: an activity
//! at `this.<intent>` and `par_1`, a receiver at `par_2`, a service at
//! `par_1`. Nothing the receiver writes reaches the sender's intent.
//!
//! The receivers here record what they receive in the global frame:
//! `$Seen.r` is what `r` got, over the whole program, or might have: a
//! write into a global is pooled whatever its guard, so it
//! over-approximates.

mod common;

use std::collections::BTreeSet;

use common::B;
use ctadl_index_simple::access_path::{AccessPath, Show};
use ctadl_index_simple::analysis::{HybridAnalysis, run_hybrid};
use ctadl_index_simple::cond::Guard;
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names::{self, cnst, cx, global_id, stmt, var};

fn p(x: &str) -> Proc {
    names::proc_(x)
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn procs(items: &[&str]) -> BTreeSet<Proc> {
    items.iter().map(|s| p(s)).collect()
}

fn f(name: &str) -> Path {
    fields(&[name])
}

fn entry(b: &mut B, name: &str) {
    b.proc_(name, &[]);
    b.prog.entry.push((p(name),));
}

/// `name(this, b) { i = this.<intent>; $Seen.name = i; }`, the entry method
/// of an activity.
fn activity(b: &mut B, name: &str) {
    let (this, bundle, i) = (
        format!("this@{name}"),
        format!("b@{name}"),
        format!("i@{name}"),
    );
    b.proc_(name, &[&this, &bundle]);
    b.assign_path(
        &format!("{name}1"),
        name,
        i.as_str(),
        fields(&[]),
        this.as_str(),
        f(INTENT_FIELD),
    );
    b.assign(
        &format!("{name}2"),
        name,
        global("Seen", name),
        &[],
        i.as_str(),
        &[],
    );
}

/// `name(this, ctx, i) { $Seen.name = i; }`, the entry method of a
/// broadcast receiver.
fn receiver(b: &mut B, name: &str) {
    let i = format!("i@{name}");
    b.proc_(name, &[&format!("this@{name}"), &format!("ctx@{name}"), &i]);
    b.assign(
        &format!("{name}1"),
        name,
        global("Seen", name),
        &[],
        i.as_str(),
        &[],
    );
}

/// `owner`: `i = new Intent` at `site`, then `i.<field> = "value"` for each
/// pair, statements `{st}a`, `{st}b`, ….
fn build_intent(b: &mut B, st: &str, owner: &str, i: &str, site: &str, sets: &[(&str, &str)]) {
    b.alloc(&format!("{st}a"), owner, i, site, "Intent");
    for (n, (field, value)) in sets.iter().enumerate() {
        let c = format!("c{n}@{owner}");
        let s1 = format!("{st}c{n}");
        b.stmt(&s1, owner);
        b.prog
            .const_assign
            .push((stmt(s1.as_str()), var(c.as_str()), cnst(value)));
        b.assign_path(
            &format!("{st}s{n}"),
            owner,
            i,
            f(field),
            c.as_str(),
            fields(&[]),
        );
    }
}

fn component(b: &mut B, name: &str, kind: IntentKind, recv: &str) {
    b.prog.intent_component.push((cnst(name), kind, p(recv)));
}

fn filter(b: &mut B, action: &str, mime: &str, kind: IntentKind, recv: &str) {
    b.prog
        .intent_filter
        .push((cnst(action), cnst(mime), kind, p(recv)));
}

/// What the receiver `r` got anywhere: the frame's `$Seen.r`.
fn seen(h: &HybridAnalysis, r: &str) -> BTreeSet<String> {
    h.points_to_path(&GLOBAL_FRAME, &AccessPath::global(global_id("Seen", r)))
        .iter()
        .map(|v| v.show(cx(GLOBAL_FRAME)).to_string())
        .collect()
}

/// The receivers `s` reaches from `proc_` unconditionally, per the report.
fn callees(h: &HybridAnalysis, proc_: &str, s: &str) -> BTreeSet<Proc> {
    h.report().callees_of(&p(proc_), &stmt(s))
}

/// The `resolve` rows for `s`, as `(holder, receiver, holds always)`.
fn resolved(h: &HybridAnalysis, s: &str) -> BTreeSet<(Proc, Proc, bool)> {
    let s = stmt(s);
    h.resolve()
        .iter()
        .filter(|(_, t, _, _)| *t == s)
        .map(|(m, _, r, cs)| (*m, *r, cs.holds_always()))
        .collect()
}

/// The guards of `s`'s decision to `recv`, one rendered set per condition.
fn guards(h: &HybridAnalysis, s: &str, recv: &str) -> BTreeSet<BTreeSet<String>> {
    let s = stmt(s);
    h.resolve()
        .iter()
        .filter(|(_, t, r, _)| *t == s && *r == p(recv))
        .flat_map(|(m, _, _, cs)| {
            cs.iter().map(|c| {
                c.guards()
                    .iter()
                    .map(|g| g.show(cx(*m)).to_string())
                    .collect()
            })
        })
        .collect()
}

/// `par_i@q.field ∋ value`, rendered.
fn holds(q: &str, i: ArgIdx, field: &str, value: &str) -> String {
    let w = AccessPath::param(i).field(field);
    Guard::index_is(w, cnst(value)).show(cx(p(q))).to_string()
}

// =========================================================================
// Decided locally
// =========================================================================

// ```text
// main() { i = new Intent; i.<component> = "LR;"; startActivity(i); }
// component "LR;" (activity) → R.onCreate
// ```
#[test]
fn an_explicit_intent_starts_the_named_component() {
    let mut b = B::default();
    activity(&mut b, "R.onCreate");
    component(&mut b, "LR;", IntentKind::Activity, "R.onCreate");
    entry(&mut b, "main");
    build_intent(&mut b, "M1", "main", "i", "li", &[(COMPONENT_FIELD, "LR;")]);
    b.intent_send("M2", "main", IntentKind::Activity, "i");
    let h = run_hybrid(&b.finish());
    assert_eq!(
        resolved(&h, "M2"),
        [(p("main"), p("R.onCreate"), true)].into()
    );
    assert_eq!(callees(&h, "main", "M2"), procs(&["R.onCreate"]));
    assert_eq!(seen(&h, "R.onCreate"), set(&["{li}"]));
}

// The component exists, but as a receiver: an activity send does not start it.
#[test]
fn a_component_of_another_kind_is_not_started() {
    let mut b = B::default();
    activity(&mut b, "R.onCreate");
    component(&mut b, "LR;", IntentKind::Receiver, "R.onCreate");
    entry(&mut b, "main");
    build_intent(&mut b, "M1", "main", "i", "li", &[(COMPONENT_FIELD, "LR;")]);
    b.intent_send("M2", "main", IntentKind::Activity, "i");
    let h = run_hybrid(&b.finish());
    assert!(resolved(&h, "M2").is_empty());
    assert!(seen(&h, "R.onCreate").is_empty());
}

// An intent with no string at its component or action is decided nowhere.
#[test]
fn an_intent_naming_nothing_is_not_delivered() {
    let mut b = B::default();
    activity(&mut b, "R.onCreate");
    component(&mut b, "LR;", IntentKind::Activity, "R.onCreate");
    entry(&mut b, "main");
    build_intent(
        &mut b,
        "M1",
        "main",
        "i",
        "li",
        &[(COMPONENT_FIELD, "LOther;")],
    );
    b.intent_send("M2", "main", IntentKind::Activity, "i");
    let h = run_hybrid(&b.finish());
    assert!(resolved(&h, "M2").is_empty());
    assert!(callees(&h, "main", "M2").is_empty());
}

// ```text
// main() { i = new Intent; i.<action> = "A"; sendBroadcast(i); }
// filter "A" (receiver, no type) → Rcv.onReceive
// ```
// A broadcast receiver gets the intent at `par_2`.
#[test]
fn an_implicit_intent_reaches_a_filter_for_its_action() {
    let mut b = B::default();
    receiver(&mut b, "Rcv.onReceive");
    filter(&mut b, "A", "", IntentKind::Receiver, "Rcv.onReceive");
    filter(&mut b, "B", "", IntentKind::Receiver, "Other.onReceive");
    entry(&mut b, "main");
    build_intent(&mut b, "M1", "main", "i", "li", &[(ACTION_FIELD, "A")]);
    b.intent_send("M2", "main", IntentKind::Receiver, "i");
    let h = run_hybrid(&b.finish());
    assert_eq!(callees(&h, "main", "M2"), procs(&["Rcv.onReceive"]));
    assert_eq!(seen(&h, "Rcv.onReceive"), set(&["{li}"]));
}

// An intent of type `image/png` matches a filter for `image/*`, not one for
// `text/plain`. A filter with no type matches whatever the intent's type,
// as in T (`ctadl-index/src/index_engine/mod.rs:1728-1734`).
#[test]
fn a_filter_s_mime_type_must_match_the_intent_s_type() {
    let mut b = B::default();
    for r in ["R1.onReceive", "R2.onReceive", "R3.onReceive"] {
        receiver(&mut b, r);
    }
    filter(&mut b, "A", "image/*", IntentKind::Receiver, "R1.onReceive");
    filter(
        &mut b,
        "A",
        "text/plain",
        IntentKind::Receiver,
        "R2.onReceive",
    );
    filter(&mut b, "A", "", IntentKind::Receiver, "R3.onReceive");
    entry(&mut b, "main");
    build_intent(
        &mut b,
        "M1",
        "main",
        "i",
        "li",
        &[(ACTION_FIELD, "A"), (TYPE_FIELD, "image/png")],
    );
    b.intent_send("M2", "main", IntentKind::Receiver, "i");
    let h = run_hybrid(&b.finish());
    assert_eq!(
        callees(&h, "main", "M2"),
        procs(&["R1.onReceive", "R3.onReceive"])
    );
}

// A filter that names a type needs the intent to have one.
#[test]
fn a_typed_filter_ignores_an_intent_with_no_type() {
    let mut b = B::default();
    receiver(&mut b, "R1.onReceive");
    filter(&mut b, "A", "image/*", IntentKind::Receiver, "R1.onReceive");
    entry(&mut b, "main");
    build_intent(&mut b, "M1", "main", "i", "li", &[(ACTION_FIELD, "A")]);
    b.intent_send("M2", "main", IntentKind::Receiver, "i");
    let h = run_hybrid(&b.finish());
    assert!(resolved(&h, "M2").is_empty());
}

#[test]
fn mime_matching_follows_t() {
    assert!(mime_matches("image/png", "image/png"));
    assert!(mime_matches("*/*", "text/plain"));
    assert!(mime_matches("image/*", "image/png"));
    assert!(!mime_matches("image/*", "text/plain"));
    assert!(!mime_matches("image/png", "image/jpeg"));
    assert!(!mime_matches("image", "image/png"));
}

// =========================================================================
// Decided through a parameter, under a guard
// =========================================================================

// ```text
// go(i) { startActivity(i); }
// m1() { i = new Intent; i.<component> = "LR1;"; go(i); }
// m2() { i = new Intent; i.<component> = "LR2;"; go(i); }
// ```
// `go` decides its send once per witnessed component, each under the guard
// that its parameter's `<component>` holds that name; each caller
// discharges one.
#[test]
fn a_component_through_a_parameter_is_decided_per_caller() {
    let mut b = B::default();
    activity(&mut b, "R1.onCreate");
    activity(&mut b, "R2.onCreate");
    component(&mut b, "LR1;", IntentKind::Activity, "R1.onCreate");
    component(&mut b, "LR2;", IntentKind::Activity, "R2.onCreate");
    b.proc_("go", &["i@go"]);
    b.intent_send("G1", "go", IntentKind::Activity, "i@go");
    for (m, r) in [("m1", "LR1;"), ("m2", "LR2;")] {
        entry(&mut b, m);
        build_intent(
            &mut b,
            &format!("{m}_1"),
            m,
            "i",
            &format!("l{m}"),
            &[(COMPONENT_FIELD, r)],
        );
        b.call(&format!("{m}_2"), m, "go", &["i"]);
    }
    let h = run_hybrid(&b.finish());
    assert_eq!(
        resolved(&h, "G1"),
        [
            (p("go"), p("R1.onCreate"), false),
            (p("go"), p("R2.onCreate"), false)
        ]
        .into()
    );
    assert_eq!(
        guards(&h, "G1", "R1.onCreate"),
        [set(&[&holds("go", 0, COMPONENT_FIELD, "LR1;")])].into()
    );
    assert_eq!(callees(&h, "m1", "G1"), procs(&["R1.onCreate"]));
    assert_eq!(callees(&h, "m2", "G1"), procs(&["R2.onCreate"]));
    // The frame is context-insensitive on the write side: `go` publishes
    // each receiver's `$Seen.r ⊇ par_0@go` under `{true}`, so both callers'
    // intents reach both `$Seen` globals, though each is sent to one.
    assert_eq!(seen(&h, "R1.onCreate"), set(&["{lm1}", "{lm2}"]));
    assert_eq!(seen(&h, "R2.onCreate"), set(&["{lm1}", "{lm2}"]));
}

// ```text
// go(i, c) { i.<component> = c; startActivity(i); }
// main() { i = new Intent; c = "LR;"; go(i, c); }
// ```
// The name arrives as a string parameter rather than in the intent. The
// analysis is flow-insensitive and has no strong update, so `i.<component>`
// may also hold whatever the caller put there, `par_0@go.<component>`: the
// decision holds under either guard, and `main` discharges the one on
// `par_1`.
#[test]
fn a_component_name_passed_as_a_string_is_decided_by_the_caller() {
    let mut b = B::default();
    activity(&mut b, "R.onCreate");
    component(&mut b, "LR;", IntentKind::Activity, "R.onCreate");
    b.proc_("go", &["i@go", "c@go"]);
    b.assign_path("G1", "go", "i@go", f(COMPONENT_FIELD), "c@go", fields(&[]));
    b.intent_send("G2", "go", IntentKind::Activity, "i@go");
    entry(&mut b, "main");
    b.alloc("M1", "main", "i", "li", "Intent");
    b.stmt("M2", "main");
    b.prog
        .const_assign
        .push((stmt("M2"), var("c"), cnst("LR;")));
    b.call("M3", "main", "go", &["i", "c"]);
    let h = run_hybrid(&b.finish());
    assert_eq!(
        guards(&h, "G2", "R.onCreate"),
        [
            set(&[&Guard::index_is(AccessPath::param(1), cnst("LR;"))
                .show(cx(p("go")))
                .to_string()]),
            set(&[&holds("go", 0, COMPONENT_FIELD, "LR;")]),
        ]
        .into()
    );
    assert_eq!(callees(&h, "main", "G2"), procs(&["R.onCreate"]));
    assert_eq!(seen(&h, "R.onCreate"), set(&["{li}"]));
}

// ```text
// go(i) { sendBroadcast(i); }
// m1() { i = new Intent; i.<action> = "A"; i.<type> = "image/png"; go(i); }
// m2() { i = new Intent; i.<action> = "A"; i.<type> = "text/plain"; go(i); }
// filter "A" "image/*" → R1.onReceive
// ```
// Both strings arrive through the parameter: the decision holds under the
// conjunction of the two guards, and only `m1` meets both.
#[test]
fn an_action_and_a_type_through_a_parameter_are_a_conjunction() {
    let mut b = B::default();
    receiver(&mut b, "R1.onReceive");
    filter(&mut b, "A", "image/*", IntentKind::Receiver, "R1.onReceive");
    b.proc_("go", &["i@go"]);
    b.intent_send("G1", "go", IntentKind::Receiver, "i@go");
    for (m, t) in [("m1", "image/png"), ("m2", "text/plain")] {
        entry(&mut b, m);
        build_intent(
            &mut b,
            &format!("{m}_1"),
            m,
            "i",
            &format!("l{m}"),
            &[(ACTION_FIELD, "A"), (TYPE_FIELD, t)],
        );
        b.call(&format!("{m}_2"), m, "go", &["i"]);
    }
    let h = run_hybrid(&b.finish());
    assert_eq!(
        guards(&h, "G1", "R1.onReceive"),
        [set(&[
            &holds("go", 0, ACTION_FIELD, "A"),
            &holds("go", 0, TYPE_FIELD, "image/png"),
        ])]
        .into()
    );
    assert_eq!(callees(&h, "m1", "G1"), procs(&["R1.onReceive"]));
    assert!(callees(&h, "m2", "G1").is_empty());
    // `m2`'s intent reaches `$Seen.R1.onReceive` all the same: `go`
    // publishes the receiver's write into it under `{true}` (the frame is
    // context-insensitive on the write side).
    assert_eq!(seen(&h, "R1.onReceive"), set(&["{lm1}", "{lm2}"]));
}

// ```text
// go(i) { t = "image/png"; i.<type> = t; sendBroadcast(i); }
// main() { i = new Intent; i.<action> = "A"; go(i); }
// ```
// The type is local and the action arrives through the parameter: one
// guard, on the action.
#[test]
fn a_local_type_and_an_action_through_a_parameter_need_one_guard() {
    let mut b = B::default();
    receiver(&mut b, "R1.onReceive");
    filter(&mut b, "A", "image/*", IntentKind::Receiver, "R1.onReceive");
    b.proc_("go", &["i@go"]);
    b.stmt("G1", "go");
    b.prog
        .const_assign
        .push((stmt("G1"), var("t@go"), cnst("image/png")));
    b.assign_path("G2", "go", "i@go", f(TYPE_FIELD), "t@go", fields(&[]));
    b.intent_send("G3", "go", IntentKind::Receiver, "i@go");
    entry(&mut b, "main");
    build_intent(&mut b, "M1", "main", "i", "li", &[(ACTION_FIELD, "A")]);
    b.call("M2", "main", "go", &["i"]);
    let h = run_hybrid(&b.finish());
    assert_eq!(
        guards(&h, "G3", "R1.onReceive"),
        [set(&[&holds("go", 0, ACTION_FIELD, "A")])].into()
    );
    assert_eq!(callees(&h, "main", "G3"), procs(&["R1.onReceive"]));
}

// =========================================================================
// Delivery is one way
// =========================================================================

/// `R.onCreate(this, b) { x = new X; this.<intent>.f = x; }` and
/// `S.onStartCommand(this, i) { y = new Y; i.g = y; }`: receivers that write
/// into the intent they got.
fn writing_receivers(b: &mut B) {
    b.proc_("R.onCreate", &["this@R", "b@R"]);
    b.alloc("R1", "R.onCreate", "x@R", "lx", "X");
    b.assign_path(
        "R2",
        "R.onCreate",
        "this@R",
        fields(&[INTENT_FIELD, "f"]),
        "x@R",
        fields(&[]),
    );
    component(b, "LR;", IntentKind::Activity, "R.onCreate");
    b.proc_("S.onStartCommand", &["this@S", "i@S"]);
    b.alloc("S1", "S.onStartCommand", "y@S", "ly", "Y");
    b.assign("S2", "S.onStartCommand", "i@S", &["g"], "y@S", &[]);
    component(b, "LS;", IntentKind::StartedService, "S.onStartCommand");
}

// The sender's own intent object: what the receiver writes into its copy
// does not come back.
#[test]
fn a_receiver_s_writes_do_not_reach_a_local_intent() {
    let mut b = B::default();
    writing_receivers(&mut b);
    entry(&mut b, "main");
    build_intent(&mut b, "M1", "main", "i", "li", &[(COMPONENT_FIELD, "LR;")]);
    b.intent_send("M2", "main", IntentKind::Activity, "i");
    build_intent(&mut b, "M3", "main", "j", "lj", &[(COMPONENT_FIELD, "LS;")]);
    b.intent_send("M4", "main", IntentKind::StartedService, "j");
    let h = run_hybrid(&b.finish());
    assert_eq!(callees(&h, "main", "M2"), procs(&["R.onCreate"]));
    assert_eq!(callees(&h, "main", "M4"), procs(&["S.onStartCommand"]));
    let pt = |v: &str, fld: &str| h.points_to_path(&p("main"), &AccessPath::var(v).field(fld));
    assert!(pt("i", "f").is_empty(), "{:?}", pt("i", "f"));
    assert!(pt("j", "g").is_empty(), "{:?}", pt("j", "g"));
}

// The same through a parameter: `go(i) { send(i); }`. The delivery argument
// points to the symbolic `par_0@go`, and the store rule must not move the receiver's
// write onto it, so `go` publishes nothing about `par_0.f` or `par_0.g`.
#[test]
fn a_receiver_s_writes_do_not_reach_the_sender_s_parameter() {
    let mut b = B::default();
    writing_receivers(&mut b);
    b.proc_("go", &["i@go", "j@go"]);
    b.intent_send("G1", "go", IntentKind::Activity, "i@go");
    b.intent_send("G2", "go", IntentKind::StartedService, "j@go");
    entry(&mut b, "main");
    build_intent(&mut b, "M1", "main", "i", "li", &[(COMPONENT_FIELD, "LR;")]);
    build_intent(&mut b, "M2", "main", "j", "lj", &[(COMPONENT_FIELD, "LS;")]);
    b.call("M3", "main", "go", &["i", "j"]);
    let h = run_hybrid(&b.finish());
    assert_eq!(callees(&h, "main", "G1"), procs(&["R.onCreate"]));
    assert_eq!(callees(&h, "main", "G2"), procs(&["S.onStartCommand"]));
    let published: Vec<String> = h
        .summaries()
        .get(&p("go"))
        .map(|s| s.iter().map(|g| g.show(cx(p("go"))).to_string()).collect())
        .unwrap_or_default();
    assert!(published.is_empty(), "{published:?}");
    let pt = |v: &str, fld: &str| h.points_to_path(&p("main"), &AccessPath::var(v).field(fld));
    assert!(pt("i", "f").is_empty(), "{:?}", pt("i", "f"));
    assert!(pt("j", "g").is_empty(), "{:?}", pt("j", "g"));
}

// =========================================================================
// Input checks
// =========================================================================

// The schema: an intent send's operand is at `INTENT_SLOT`.
#[test]
fn an_intent_send_takes_its_intent_at_the_intent_slot() {
    let mut b = B::default();
    entry(&mut b, "main");
    b.alloc("M1", "main", "i", "li", "Intent");
    b.intent_send("M2", "main", IntentKind::Activity, "i");
    assert!(b.prog.actual_arg.iter().any(|(s, i, v, _)| *s == stmt("M2")
        && *i == ctadl_index_simple::analysis::INTENT_SLOT
        && *v == var("i")));
}
