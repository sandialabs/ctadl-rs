//! Path-to-path assignments: every copy, load and
//! store is one `assign` row `y.d = x.s`, and either side may carry any number
//! of accessors. These tests pin down what the rules must derive from
//! multi-segment paths on either side.

use std::collections::{BTreeMap, BTreeSet};

use ctadl_index_simple::access_path::{AccessPath, PtVal, Show};
use ctadl_index_simple::analysis::{Fact, HybridAnalysis, run_hybrid};
use ctadl_index_simple::cond::{Cond, Guard, HybridSummary};
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names::{alloc, cx, proc_, sig, stmt, ty, var};

mod common;

fn p(x: &str) -> Proc {
    proc_(x)
}

/// Appends `in_proc` rows with consecutive line numbers per procedure, so the
/// programs below read like their source.
#[derive(Default)]
struct B {
    prog: Program,
    lines: BTreeMap<String, usize>,
}

impl B {
    /// The program built, its virtual calls devirtualized as the simple
    /// design's rules do ([`Program::apply_cha_k1`]): one target is a direct
    /// call, two or more stay critical, and none calls nothing.
    fn finish(mut self) -> Program {
        self.prog.apply_cha_k1();
        self.prog
    }

    fn proc_(&mut self, name: &str, formals: &[&str]) {
        self.prog.procedure.push((p(name),));
        for (i, f) in formals.iter().enumerate() {
            self.prog.formal.push((p(name), i as ArgIdx, var(f)));
        }
    }

    fn stmt(&mut self, st: &str, owner: &str) {
        let n = self.lines.entry(owner.to_string()).or_insert(0);
        self.prog.in_proc.push((stmt(st), p(owner), *n));
        *n += 1;
    }

    /// `y.d = x.src`, both paths of fields. A `&str` root is a local.
    fn assign(
        &mut self,
        st: &str,
        owner: &str,
        y: impl IntoRoot,
        d: &[&str],
        x: impl IntoRoot,
        src: &[&str],
    ) {
        self.stmt(st, owner);
        self.prog
            .push_assign(stmt(st), y, fields(d), x, fields(src));
    }

    fn alloc(&mut self, st: &str, owner: &str, var_: &str, site: &str, ty_: &str) {
        self.stmt(st, owner);
        self.prog.alloc.push((stmt(st), var(var_), alloc(site)));
        self.prog.alloc_type.push((alloc(site), ty(ty_)));
    }

    fn call(&mut self, st: &str, owner: &str, callee: &str, args: &[&str], ret: Option<&str>) {
        self.stmt(st, owner);
        self.prog.direct_call.push((stmt(st), p(callee)));
        for (i, a) in args.iter().enumerate() {
            self.prog
                .actual_arg
                .push((stmt(st), i as ArgIdx, var(a), fields(&[])));
        }
        if let Some(r) = ret {
            self.prog.bind_ret.push((stmt(st), 0, var(r)));
        }
    }

    fn ret(&mut self, owner: &str, v: &str) {
        self.prog.ret.push((p(owner), 0, var(v)));
    }

    /// `ret = recv.poly(args…)`, a critical call: `recv` is operand 0.
    fn vcall(&mut self, st: &str, owner: &str, recv: &str, args: &[&str], ret: &str) {
        self.stmt(st, owner);
        self.prog
            .virtual_call
            .push((stmt(st), var(recv), sig("poly(Obj)")));
        for (i, a) in std::iter::once(&recv).chain(args).enumerate() {
            self.prog
                .actual_arg
                .push((stmt(st), i as ArgIdx, var(a), fields(&[])));
        }
        self.prog.bind_ret.push((stmt(st), 0, var(ret)));
    }
}

fn rendered(summaries: &BTreeMap<Proc, HybridSummary>, proc_: &str) -> Vec<String> {
    summaries
        .get(&p(proc_))
        .map(|s| s.iter().map(|c| c.show(cx(p(proc_))).to_string()).collect())
        .unwrap_or_default()
}

/// `pt(ω)` in `proc_` for a path off a local, rendered.
fn pt(h: &HybridAnalysis, proc_: &str, var: &str, path: &[&str]) -> BTreeSet<String> {
    let w = AccessPath::with_accessors(AccessPath::var(var).base, fields(path));
    h.points_to_path(&p(proc_), &w)
        .iter()
        .map(|v| v.show(cx(p(proc_))).to_string())
        .collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// ```text
/// foo(p, v) { p.f.g = v; }                 // or: l = p.f; l.g = v;
/// bar(q)    { r = q.f.g; return r; }       // or: t = q.f; r = t.g;
/// main()    { o = new O; x = new X; foo(o, x); r = bar(o); }
/// ```
///
/// `foo_composed` and `bar_composed` choose between the multi-segment form
/// and the chain of one-segment assigns that `compose_loads` would fold
/// into it.
fn store_then_load(foo_composed: bool, bar_composed: bool) -> Program {
    let mut b = B::default();

    b.proc_("foo", &["p@foo", "v@foo"]);
    if foo_composed {
        b.assign("F1", "foo", "p@foo", &["f", "g"], "v@foo", &[]);
    } else {
        b.assign("F1", "foo", "l@foo", &[], "p@foo", &["f"]);
        b.assign("F2", "foo", "l@foo", &["g"], "v@foo", &[]);
    }

    b.proc_("bar", &["q@bar"]);
    if bar_composed {
        b.assign("B1", "bar", "r@bar", &[], "q@bar", &["f", "g"]);
    } else {
        b.assign("B1", "bar", "t@bar", &[], "q@bar", &["f"]);
        b.assign("B2", "bar", "r@bar", &[], "t@bar", &["g"]);
    }
    b.ret("bar", "r@bar");

    b.proc_("main", &[]);
    b.prog.entry.push((p("main"),));
    b.alloc("M1", "main", "o", "lo", "O");
    b.alloc("M2", "main", "x", "lx", "X");
    b.call("M3", "main", "foo", &["o", "x"], None);
    b.call("M4", "main", "bar", &["o"], Some("r"));
    b.finish()
}

// The headline case: a store whose destination has two segments
// lands on the formal's two-segment path in the published summary, and a
// caller that reads the same path back through another callee sees the
// stored object. Under the old IR this needed a temporary per segment.
#[test]
#[ignore = "red: phase 13"]
fn a_two_segment_store_reaches_the_formal() {
    let h = run_hybrid(&store_then_load(true, false));
    let summaries = h.summaries();
    assert_eq!(rendered(&summaries, "foo"), ["par_0@foo.f.g ⊇ par_1@foo"]);
    assert_eq!(rendered(&summaries, "bar"), ["ret@bar ⊇ par_0@bar.f.g"]);
    assert_eq!(pt(&h, "main", "r", &[]), set(&["{lx}"]));
}

// Suffix congruence makes ctadl-rs's `compose_loads` pass unnecessary here:
// a chain of one-segment assigns and its composed multi-segment form must
// publish the same summaries and give the caller the same points-to sets, in
// every combination of the two forms.
#[test]
#[ignore = "red: phase 13"]
fn load_chain_matches_composed_path() {
    let composed = run_hybrid(&store_then_load(true, true));
    assert_eq!(
        rendered(&composed.summaries(), "foo"),
        ["par_0@foo.f.g ⊇ par_1@foo"]
    );
    assert_eq!(
        rendered(&composed.summaries(), "bar"),
        ["ret@bar ⊇ par_0@bar.f.g"]
    );
    for (foo_composed, bar_composed) in [(false, false), (false, true), (true, false)] {
        let h = run_hybrid(&store_then_load(foo_composed, bar_composed));
        assert_eq!(
            h.summaries(),
            composed.summaries(),
            "foo composed: {foo_composed}, bar composed: {bar_composed}"
        );
        assert_eq!(pt(&h, "main", "r", &[]), set(&["{lx}"]));
    }
}

// The store rule with the split `d = [] · d`: a store through a local that
// holds a symbolic path lands on that path extended by the whole
// destination. `l` holds `par_0.f`, so `l.g = a` is `par_0.f.g ⊇ a`.
#[test]
#[ignore = "red: phase 13"]
fn a_store_through_a_loaded_local_lands_on_the_formal_path() {
    let mut b = B::default();
    b.proc_("h", &["p", "a"]);
    b.assign("H1", "h", "l", &[], "p", &["f"]); // l = p.f
    b.assign("H2", "h", "l", &["g"], "a", &[]); // l.g = a
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h.summaries(), "h"), ["par_0@h.f.g ⊇ par_1@h"]);
}

// The store rule with a non-empty prefix split `d = k · rest`: the store
// `y.f.g = a` lands on whatever `y.f` holds, extended by `.g`. `y.f` holds
// `par_0`, so the summary says `par_0.g ⊇ a`. A rule that only looks at what
// the bare base `y` holds (the old one-segment store rule) misses it.
#[test]
#[ignore = "red: phase 13"]
fn a_store_below_a_stored_field_lands_on_what_the_field_holds() {
    let mut b = B::default();
    b.proc_("h", &["p", "a"]);
    b.assign("H1", "h", "y", &["f"], "p", &[]); // y.f = p
    b.assign("H2", "h", "y", &["f", "g"], "a", &[]); // y.f.g = a
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h.summaries(), "h"), ["par_0@h.g ⊇ par_1@h"]);
}

// A multi-segment source copies what the whole path holds, not a prefix of
// it: `y = x.f.g` publishes `ret ⊇ par_0.f.g`, and in a caller that stored
// `b` at `o.f` and `a` at `o.f.g`, the result holds `a` only.
#[test]
#[ignore = "red: phase 13"]
fn a_multi_segment_source_reads_the_whole_path() {
    let mut b = B::default();
    b.proc_("get", &["x"]);
    b.assign("G1", "get", "y", &[], "x", &["f", "g"]); // y = x.f.g
    b.ret("get", "y");

    b.proc_("main", &[]);
    b.alloc("M1", "main", "o", "lo", "O");
    b.alloc("M2", "main", "a", "la", "A");
    b.alloc("M3", "main", "b", "lb", "B");
    b.assign("M4", "main", "o", &["f"], "b", &[]); // o.f = b
    b.assign("M5", "main", "o", &["f", "g"], "a", &[]); // o.f.g = a
    b.call("M6", "main", "get", &["o"], Some("r"));

    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h.summaries(), "get"), ["ret@get ⊇ par_0@get.f.g"]);
    assert_eq!(pt(&h, "main", "r", &[]), set(&["{la}"]));
}

// Suffix congruence across a multi-segment source, `y ⊇ x.f.g ⟹ y.h ⊇
// x.f.g.h`, on both of its sides. Source side: reading `y.h` after
// `y = x.f.g` publishes `par_0.f.g.h`, a path no statement names whole.
// Destination side: a value stored at `x.f.g.h` is read back through `y.h`.
#[test]
#[ignore = "red: phase 13"]
fn suffix_congruence_extends_a_multi_segment_source() {
    let mut b = B::default();
    b.proc_("get", &["x"]);
    b.assign("G1", "get", "y", &[], "x", &["f", "g"]); // y = x.f.g
    b.assign("G2", "get", "z", &[], "y", &["h"]); // z = y.h
    b.ret("get", "z");

    b.proc_("m", &[]);
    b.alloc("M1", "m", "a", "la", "A");
    b.assign("M2", "m", "x", &["f", "g", "h"], "a", &[]); // x.f.g.h = a
    b.assign("M3", "m", "y", &[], "x", &["f", "g"]); // y = x.f.g
    b.assign("M4", "m", "z", &[], "y", &["h"]); // z = y.h

    let h = run_hybrid(&b.finish());
    assert_eq!(
        rendered(&h.summaries(), "get"),
        ["ret@get ⊇ par_0@get.f.g.h"]
    );
    assert_eq!(pt(&h, "m", "y", &["h"]), set(&["{la}"]));
    assert_eq!(pt(&h, "m", "z", &[]), set(&["{la}"]));
}

/// `Y.poly(this, obj) { return obj; }` and `Z.poly(this, obj) { return new
/// Obj; }`, the lookup table that dispatches to them, and
/// `h(x, p, a) { t = x.poly(p); t.g = a; }`, whose summary is the
/// conditional `par_1@h.g ⊇ par_2@h if par_0@h ⇝ Y.poly`.
fn conditional_store_lib() -> B {
    let mut b = B::default();
    b.prog.lookup = vec![
        (ty("Y"), sig("poly(Obj)"), p("Y.poly")),
        (ty("Z"), sig("poly(Obj)"), p("Z.poly")),
    ];
    b.proc_("Y.poly", &["this@Y", "obj@Y"]);
    b.ret("Y.poly", "obj@Y");
    b.proc_("Z.poly", &["this@Z", "obj@Z"]);
    b.alloc("Z1", "Z.poly", "z14", "l14", "Obj");
    b.ret("Z.poly", "z14");

    b.proc_("h", &["x", "p", "a"]);
    b.vcall("H1", "h", "x", &["p"], "t"); // t = x.poly(p)
    b.assign("H2", "h", "t", &["g"], "a", &[]); // t.g = a
    b
}

/// `h` called from an entry passing a `Y` and one passing a `Z`.
fn conditional_base_program() -> Program {
    let mut b = conditional_store_lib();
    for (main, ty) in [("mainY", "Y"), ("mainZ", "Z")] {
        b.proc_(main, &[]);
        b.alloc(&format!("{main}1"), main, "r", &format!("lr@{main}"), ty);
        b.alloc(&format!("{main}2"), main, "o", &format!("lo@{main}"), "Obj");
        b.alloc(&format!("{main}3"), main, "a", &format!("la@{main}"), "Obj");
        b.call(&format!("{main}4"), main, "h", &["r", "o", "a"], None);
    }
    b.finish()
}

// The store rule must keep the condition of the `points` value it stores
// through. `t = x.poly(p)` holds `par_1` only if `par_0` dispatches to the
// identity `Y.poly`, so `t.g = a` publishes `par_1.g ⊇ par_2` under that
// guard. A caller passing a `Y` discharges it; a caller passing a `Z` must
// not see the store at all.
#[test]
#[ignore = "red: phase 13"]
fn a_conditional_base_keeps_its_condition_through_the_store() {
    let h = run_hybrid(&conditional_base_program());
    assert_eq!(
        rendered(&h.summaries(), "h"),
        ["par_1@h.g ⊇ par_2@h if par_0@h ⇝ Y.poly"]
    );
    assert_eq!(pt(&h, "mainY", "o", &["g"]), set(&["{la@mainY}"]));
    assert_eq!(pt(&h, "mainZ", "o", &["g"]), set(&[]));
}

/// `k(x, p, a) { h(x, p, a); }`, called from a `Y` and a `Z` entry.
fn conditional_summary_program() -> Program {
    let mut b = conditional_store_lib();
    b.proc_("k", &["x@k", "p@k", "a@k"]);
    b.call("K1", "k", "h", &["x@k", "p@k", "a@k"], None);
    for (main, ty) in [("mainY", "Y"), ("mainZ", "Z")] {
        b.proc_(main, &[]);
        b.alloc(&format!("{main}1"), main, "r", &format!("lr@{main}"), ty);
        b.alloc(&format!("{main}2"), main, "o", &format!("lo@{main}"), "Obj");
        b.alloc(&format!("{main}3"), main, "a", &format!("la@{main}"), "Obj");
        b.call(&format!("{main}4"), main, "k", &["r", "o", "a"], None);
    }
    b.finish()
}

// The store rule on an instantiated edge keeps that edge's condition.
// `k(x, p, a) { h(x, p, a); }` instantiates `p.g ⊇ a` under `x ⇝ Y.poly`,
// which resolves onto `par_0@k`. The store moves onto `par_1@k`, which `p`
// holds unconditionally, so `k` publishes the renamed guard alone. An entry
// passing a `Y` sees the store; one passing a `Z` does not.
#[test]
#[ignore = "red: phase 13"]
fn a_conditional_summary_stores_through_a_formal_under_the_renamed_guard() {
    let h = run_hybrid(&conditional_summary_program());
    assert_eq!(
        rendered(&h.summaries(), "k"),
        ["par_1@k.g ⊇ par_2@k if par_0@k ⇝ Y.poly"]
    );
    assert_eq!(pt(&h, "mainY", "o", &["g"]), set(&["{la@mainY}"]));
    assert_eq!(pt(&h, "mainZ", "o", &["g"]), set(&[]));
}

// A guard renamed onto a per-call vertex. At the known call `K1: h(x, p, a)`
// in `k`, `h`'s `par_1@h.g ⊇ par_2@h if par_0@h ⇝ Y.poly` lands between
// K1's own vertices, `⟨K1⟩:arg1.g ⊇ ⟨K1⟩:arg2`, with its guard on
// `⟨K1⟩:arg0`. That guard is open in `k`, so the fact is staged, and it
// resolves through the wiring `⟨K1⟩:arg0 ⊇ x@k` onto `par_0@k`. `k`
// publishes the same summary as before.
#[test]
#[ignore = "red: phase 13"]
fn a_guard_on_an_argument_vertex_resolves_through_the_wiring() {
    let h = run_hybrid(&conditional_summary_program());
    let s = stmt("K1");
    let dispatch = |recv: AccessPath| Guard::dispatch_to(recv, sig("poly(Obj)"), p("Y.poly"));
    let (sup, sub) = (AccessPath::arg(s, 1).field("g"), AccessPath::arg(s, 2));

    let open = Cond::from_guards([dispatch(AccessPath::arg(s, 0))]);
    assert!(!open.is_closed_in(p("k"), p("k")));
    assert!(
        h.raw().contains(&(p("k"), Fact::Edge(sup, sub), open)),
        "{:?}",
        h.raw()
            .iter()
            .filter(|(q, _, _)| *q == p("k"))
            .collect::<Vec<_>>()
    );

    let closed = Cond::from_guards([dispatch(AccessPath::param(0))]);
    let cs = h
        .edge()
        .iter()
        .find(|(q, a, b, _)| *q == p("k") && *a == sup && *b == sub)
        .map(|(_, _, _, cs)| cs.clone());
    assert!(
        cs.as_ref()
            .is_some_and(|cs| cs.iter().any(|c| *c == closed)),
        "{cs:?}"
    );
    // Nothing rebased straight onto `k`'s actuals.
    assert!(!h.edge().iter().any(|(q, a, b, _)| *q == p("k")
        && *a == AccessPath::var("p@k").field("g")
        && *b == AccessPath::var("a@k")),);

    assert_eq!(
        rendered(&h.summaries(), "k"),
        ["par_1@k.g ⊇ par_2@k if par_0@k ⇝ Y.poly"]
    );
    assert_eq!(pt(&h, "mainY", "o", &["g"]), set(&["{la@mainY}"]));
    assert_eq!(pt(&h, "mainZ", "o", &["g"]), set(&[]));
}

/// `k2(x, y, p, a) { t = x.poly(p); h(y, t, a); }`, called with every
/// combination of `Y` and `Z` receivers.
fn conjoined_conditions_program() -> Program {
    let mut b = conditional_store_lib();
    b.proc_("k2", &["x@k2", "y@k2", "p@k2", "a@k2"]);
    b.vcall("K21", "k2", "x@k2", &["p@k2"], "t@k2"); // t = x.poly(p)
    b.call("K22", "k2", "h", &["y@k2", "t@k2", "a@k2"], None);
    for tx in ["Y", "Z"] {
        for ty in ["Y", "Z"] {
            let main = format!("main{tx}{ty}");
            let main = main.as_str();
            b.proc_(main, &[]);
            b.alloc(&format!("{main}1"), main, "r1", &format!("lr1@{main}"), tx);
            b.alloc(&format!("{main}2"), main, "r2", &format!("lr2@{main}"), ty);
            b.alloc(&format!("{main}3"), main, "o", &format!("lo@{main}"), "Obj");
            b.alloc(&format!("{main}4"), main, "a", &format!("la@{main}"), "Obj");
            b.call(
                &format!("{main}5"),
                main,
                "k2",
                &["r1", "r2", "o", "a"],
                None,
            );
        }
    }
    b.finish()
}

// Both conditions at once: the instantiated edge's and the `points` row's.
// In `k2(x, y, p, a) { t = x.poly(p); h(y, t, a); }`, `h` instantiates
// `t.g ⊇ a` under `par_1@k2 ⇝ Y.poly`, and `t` holds `par_2@k2` only under
// `par_0@k2 ⇝ Y.poly`. The published store needs both; neither alone is
// sound. Of the four entries, only the one passing two `Y`s sees it.
#[test]
#[ignore = "red: phase 13"]
fn a_store_on_an_instantiated_edge_conjoins_both_conditions() {
    let h = run_hybrid(&conjoined_conditions_program());
    assert_eq!(
        rendered(&h.summaries(), "k2"),
        ["par_2@k2.g ⊇ par_3@k2 if par_0@k2 ⇝ Y.poly ∧ par_1@k2 ⇝ Y.poly"]
    );
    assert_eq!(pt(&h, "mainYY", "o", &["g"]), set(&["{la@mainYY}"]));
    for main in ["mainYZ", "mainZY", "mainZZ"] {
        assert_eq!(pt(&h, main, "o", &["g"]), set(&[]), "{main}");
    }
}

// A store published through two levels of known calls:
// `outer(o, v) { mid(o, v); }`, `mid(a, b) { leaf(a, b); }`,
// `leaf(p, q) { p.f = q; }`. Each level instantiates `x.f ⊇ y` on its own
// locals, which the store rule moves onto its own formals, so all three
// publish `par_0.f ⊇ par_1`, and an entry calling `outer` sees the store.
#[test]
#[ignore = "red: phase 13"]
fn a_store_publishes_through_a_chain_of_known_calls() {
    let mut b = B::default();
    b.proc_("leaf", &["p@leaf", "q@leaf"]);
    b.assign("L1", "leaf", "p@leaf", &["f"], "q@leaf", &[]); // p.f = q
    b.proc_("mid", &["a@mid", "b@mid"]);
    b.call("M1", "mid", "leaf", &["a@mid", "b@mid"], None);
    b.proc_("outer", &["o@outer", "v@outer"]);
    b.call("O1", "outer", "mid", &["o@outer", "v@outer"], None);
    b.proc_("main", &[]);
    b.prog.entry.push((p("main"),));
    b.alloc("E1", "main", "o", "lo", "Obj");
    b.alloc("E2", "main", "v", "lv", "Obj");
    b.call("E3", "main", "outer", &["o", "v"], None);

    let h = run_hybrid(&b.finish());
    let summaries = h.summaries();
    for proc_ in ["leaf", "mid", "outer"] {
        assert_eq!(
            rendered(&summaries, proc_),
            [format!("par_0@{proc_}.f ⊇ par_1@{proc_}")],
            "{proc_}"
        );
    }
    assert_eq!(pt(&h, "main", "o", &["f"]), set(&["{lv}"]));
}

// The split `d = k · rest` with `k` non-empty, on an instantiated edge.
// `c(p, v) { y.g = p; leaf2(y, v); }` with `leaf2(r, b) { r.g.f = b; }`
// instantiates `y.g.f ⊇ v`. `y` holds nothing symbolic, but `y.g` holds
// `par_0@c`, so the split `.g · .f` lands the store on `par_0@c.f`.
#[test]
#[ignore = "red: phase 13"]
fn a_store_on_an_instantiated_edge_lands_on_what_a_prefix_holds() {
    let mut b = B::default();
    b.proc_("leaf2", &["r@leaf2", "b@leaf2"]);
    b.assign("L1", "leaf2", "r@leaf2", &["g", "f"], "b@leaf2", &[]); // r.g.f = b
    b.proc_("c", &["p@c", "v@c"]);
    b.assign("C1", "c", "y@c", &["g"], "p@c", &[]); // y.g = p
    b.call("C2", "c", "leaf2", &["y@c", "v@c"], None);
    b.proc_("main", &[]);
    b.prog.entry.push((p("main"),));
    b.alloc("E1", "main", "o", "lo", "Obj");
    b.alloc("E2", "main", "v", "lv", "Obj");
    b.call("E3", "main", "c", &["o", "v"], None);

    let h = run_hybrid(&b.finish());
    assert_eq!(
        rendered(&h.summaries(), "leaf2"),
        ["par_0@leaf2.g.f ⊇ par_1@leaf2"]
    );
    assert_eq!(rendered(&h.summaries(), "c"), ["par_0@c.f ⊇ par_1@c"]);
    assert_eq!(pt(&h, "main", "o", &["f"]), set(&["{lv}"]));
}

// `y.f = y` stores a variable below itself. The store rule then feeds suffix
// congruence with its own output, which only the path set bounds: the
// analysis must terminate, publish the one-step fact, and build no path the
// set does not admit.
#[test]
#[ignore = "red: phase 13"]
fn a_store_of_a_variable_below_itself_terminates() {
    let mut b = B::default();
    b.proc_("cyc", &["y"]);
    b.assign("C1", "cyc", "y", &["f"], "y", &[]); // y.f = y
    let h = run_hybrid(&b.finish());

    assert!(
        rendered(&h.summaries(), "cyc").contains(&"par_0@cyc.f ⊇ par_0@cyc".to_string()),
        "{:?}",
        rendered(&h.summaries(), "cyc")
    );
    let admitted = |w: &AccessPath| w.is_base() || h.paths().contains(&w.accessors);
    for (_, a, v, _) in h.points() {
        assert!(admitted(a), "{a:?}");
        if let PtVal::Path(w) = v {
            assert!(admitted(w), "{w:?}");
        }
    }
}

// A recursive procedure that stores through its parameter and passes the
// stored-through field to itself: `rec(p, v) { p.f = v; t = p.f; rec(t, v); }`.
// The recursive call instantiates `t.f ⊇ v`, and `t` holds `par_0.f` and,
// since `p.f` holds `v`, `par_1`. The store rule therefore publishes
// `par_0.f.f ⊇ par_1` and `par_1.f ⊇ par_1`, which the next instantiation
// feeds back in with longer paths. Only the path set bounds that loop: the
// analysis must terminate and build no path the set does not admit.
#[test]
#[ignore = "red: phase 13"]
fn a_recursive_store_through_a_parameter_terminates() {
    let mut b = B::default();
    b.proc_("rec", &["p", "v"]);
    b.assign("R1", "rec", "p", &["f"], "v", &[]); // p.f = v
    b.assign("R2", "rec", "t", &[], "p", &["f"]); // t = p.f
    b.call("R3", "rec", "rec", &["t", "v"], None);
    let h = run_hybrid(&b.finish());

    let summary = rendered(&h.summaries(), "rec");
    for fact in [
        "par_0@rec.f ⊇ par_1@rec",
        "par_0@rec.f.f ⊇ par_1@rec",
        "par_1@rec.f ⊇ par_1@rec",
    ] {
        assert!(
            summary.contains(&fact.to_string()),
            "{fact} not in {summary:?}"
        );
    }
    let admitted = |w: &AccessPath| w.is_base() || h.paths().contains(&w.accessors);
    for (_, a, v, _) in h.points() {
        assert!(admitted(a), "{a:?}");
        if let PtVal::Path(w) = v {
            assert!(admitted(w), "{w:?}");
        }
    }
}

// Placeholders are vertices, never values: no `points` row in the
// conditional-store programs holds a critical call's operand or result
// placeholder as a value.
#[test]
#[ignore = "red: phase 13"]
fn the_conditional_programs_hold_no_placeholder_value() {
    common::assert_no_placeholder_values([
        ("conditional_base", run_hybrid(&conditional_base_program())),
        (
            "conditional_summary",
            run_hybrid(&conditional_summary_program()),
        ),
        (
            "conjoined_conditions",
            run_hybrid(&conjoined_conditions_program()),
        ),
        ("store_then_load", run_hybrid(&store_then_load(true, true))),
    ]);
}
