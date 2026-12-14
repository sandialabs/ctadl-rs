//! Indirect calls through tables at offsets, the `JNIEnv` shape:
//! `t = p.[8].deref; t()` decided by a function
//! value stored at an adjusted offset of what the caller passed.
//!
//! `demand`, `witness` and guard resolution need no offset matching of their
//! own: each looks up one whole key of `points`. The rules that fill those
//! keys, destination-side congruence through `edge_at_offset` and the read
//! through the global frame through `frame_offset_key`, already match an
//! offset source against an offset key with `adjusted_rest`. These tests pin
//! that down end to end, through decisions and guards.
//!
//! Every program has the target `f() { m = new M; return m; }` and the
//! dispatcher `g(p) { t = p<rd>; r = t(); return r; }`; `main` is an entry
//! that ends in `res = g(…)`, directly or through a forwarder.

mod common;

use std::collections::BTreeSet;

use common::B;
use ctadl_index_simple::access_path::Show;
use ctadl_index_simple::analysis::{CALLEE_SLOT, HybridAnalysis, run_hybrid};
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names::{cx, names, proc_, stmt, var};
use ctadl_ir::cir::{Offset, PathSegment};

/// Parses `.f.[8].deref` into accessors. The empty string is the empty path.
fn path(s: &str) -> Path {
    Path::from_accesses(
        s.split('.')
            .filter(|seg| !seg.is_empty())
            .map(|seg| {
                if let Some(k) = seg.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
                    PathSegment::Offset(Offset(k.parse().expect("offset")))
                } else if seg == "deref" {
                    PathSegment::Deref
                } else {
                    PathSegment::Field(seg.into())
                }
            })
            .collect::<Vec<_>>(),
    )
}

/// `y<d> = x<s>` in `owner`.
fn asg(b: &mut B, st: &str, owner: &str, y: impl IntoRoot, d: &str, x: impl IntoRoot, s: &str) {
    b.assign_path(st, owner, y, path(d), x, path(s));
}

/// `$pcode.ram`, a pcode-style memory global.
fn ram() -> Root {
    global("pcode", "ram")
}

/// `f() { m = new M; return m; }`.
fn target(b: &mut B) {
    b.proc_("f", &[]);
    b.alloc("F1", "f", "m@f", "lm@f", "M");
    b.ret("f", "m@f");
}

/// `g(p) { t = p<rd>; r = t(); return r; }`, the call at `G2`.
fn dispatcher(b: &mut B, rd: &str) {
    b.proc_("g", &["p@g"]);
    asg(b, "G1", "g", "t@g", "", "p@g", rd);
    b.fcall_ret("G2", "g", "r@g", "t@g", &[]);
    b.ret("g", "r@g");
}

/// `set(p, v) { p.deref = v; }`.
fn setter(b: &mut B) {
    b.proc_("set", &["p@s", "v@s"]);
    asg(b, "S1", "set", "p@s", ".deref", "v@s", "");
}

fn entry(b: &mut B, name: &str) {
    b.proc_(name, &[]);
    b.prog.entry.push((proc_(name),));
}

/// `G2`'s decisions, rendered `holder -> callee {conds}`.
fn resolved(h: &HybridAnalysis) -> BTreeSet<String> {
    let s = stmt("G2");
    h.resolve()
        .iter()
        .filter(|(_, t, _, _)| *t == s)
        .map(|(m, _, c, cs)| {
            let n = names();
            format!(
                "{} -> {} {}",
                n.function_name(*m),
                n.function_name(*c),
                cs.show(cx(*m))
            )
        })
        .collect()
}

/// `pt(res)` in `main`, rendered.
fn res(h: &HybridAnalysis) -> BTreeSet<String> {
    h.points_to(&proc_("main"), "res")
        .iter()
        .map(|v| v.show(cx(proc_("main"))).to_string())
        .collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// `g` decides `G2` to `f` under the guard over `w`, and `main` discharges it.
fn assert_dispatched(h: &HybridAnalysis, w: &str) {
    assert_eq!(resolved(h), set(&[&format!("g -> f {{{w} ⇝ f}}")]));
    assert_eq!(res(h), set(&["{lm@f}"]));
}

// ```text
// main() { env = new E; tbl = new T; env.deref = tbl; fp = &f;
//          tbl.[16].deref = fp; res = g(env); }
// g reads p.deref.[16].deref
// ```
// The `JNIEnv` layout itself: the environment points at the table, and the
// entry is a function pointer at an offset of it. No adjustment.
#[test]
#[ignore = "red: phase 13"]
fn a_jnienv_shaped_table_entry_decides_the_call() {
    let mut b = B::default();
    target(&mut b);
    dispatcher(&mut b, ".deref.[16].deref");
    entry(&mut b, "main");
    b.alloc("M1", "main", "env", "le", "E");
    b.alloc("M2", "main", "tbl", "lt", "T");
    asg(&mut b, "M3", "main", "env", ".deref", "tbl", "");
    b.fnaddr("M4", "main", "fp", "f");
    asg(&mut b, "M5", "main", "tbl", ".[16].deref", "fp", "");
    b.call_ret("M6", "main", "res", "g", &["env"]);
    assert_dispatched(&run_hybrid(&b.finish()), "par_0@g.deref.[16].deref");
}

// ```text
// main() { tbl = new T; fp = &f; tbl.[16].deref = fp; e = tbl.[8]; res = g(e); }
// g reads p.[8].deref
// ```
// The witness is at `Arg.[8].deref`, which only an adjusted match of
// `e ⊇ tbl.[8]` against the key `tbl.[16].deref` fills.
#[test]
#[ignore = "red: phase 13"]
fn a_pointer_into_the_table_is_matched_with_an_adjustment() {
    let mut b = B::default();
    target(&mut b);
    dispatcher(&mut b, ".[8].deref");
    entry(&mut b, "main");
    b.alloc("M2", "main", "tbl", "lt", "T");
    b.fnaddr("M4", "main", "fp", "f");
    asg(&mut b, "M5", "main", "tbl", ".[16].deref", "fp", "");
    asg(&mut b, "M6", "main", "e", "", "tbl", ".[8]");
    b.call_ret("M7", "main", "res", "g", &["e"]);
    assert_dispatched(&run_hybrid(&b.finish()), "par_0@g.[8].deref");
}

// The same entry with the table read at the wrong offset: `[8]` then
// `[8].deref` is `[16].deref`, the entry is at `[20].deref`. Nothing is
// witnessed or decided.
#[test]
#[ignore = "red: phase 13"]
fn an_entry_at_another_offset_decides_nothing() {
    let mut b = B::default();
    target(&mut b);
    dispatcher(&mut b, ".[8].deref");
    entry(&mut b, "main");
    b.alloc("M2", "main", "tbl", "lt", "T");
    b.fnaddr("M4", "main", "fp", "f");
    asg(&mut b, "M5", "main", "tbl", ".[20].deref", "fp", "");
    asg(&mut b, "M6", "main", "e", "", "tbl", ".[8]");
    b.call_ret("M7", "main", "res", "g", &["e"]);
    let h = run_hybrid(&b.finish());
    assert!(resolved(&h).is_empty());
    assert!(h.witness().is_empty());
    assert!(res(&h).is_empty());
}

// `res = g(tbl.[8])`: an address actual instead of a copy.
#[test]
#[ignore = "red: phase 13"]
fn an_address_actual_into_the_table_decides_the_call() {
    let mut b = B::default();
    target(&mut b);
    dispatcher(&mut b, ".[8].deref");
    entry(&mut b, "main");
    b.alloc("M2", "main", "tbl", "lt", "T");
    b.fnaddr("M4", "main", "fp", "f");
    asg(&mut b, "M5", "main", "tbl", ".[16].deref", "fp", "");
    b.call_paths("M7", "main", "g", &[("tbl", path(".[8]"))]);
    b.bind_ret_slot("M7", 0, "res");
    assert_dispatched(&run_hybrid(&b.finish()), "par_0@g.[8].deref");
}

// The callee operand is itself a path actual, `(p.[8].deref)()`, with no
// local copy in between.
#[test]
#[ignore = "red: phase 13"]
fn a_callee_operand_with_a_path_decides_the_call() {
    let mut b = B::default();
    target(&mut b);
    b.proc_("g", &["p@g"]);
    b.stmt("G2", "g");
    b.prog.indirect_call.push((stmt("G2"), var("p@g")));
    b.prog
        .actual_arg
        .push((stmt("G2"), CALLEE_SLOT, var("p@g"), path(".[8].deref")));
    b.bind_ret_slot("G2", 0, "r@g");
    b.ret("g", "r@g");
    entry(&mut b, "main");
    b.alloc("M2", "main", "tbl", "lt", "T");
    b.fnaddr("M4", "main", "fp", "f");
    asg(&mut b, "M5", "main", "tbl", ".[16].deref", "fp", "");
    asg(&mut b, "M6", "main", "e", "", "tbl", ".[8]");
    b.call_ret("M7", "main", "res", "g", &["e"]);
    assert_dispatched(&run_hybrid(&b.finish()), "par_0@g.[8].deref");
}

// ```text
// h(q) { r = g(q.[8]); return r; }
// main() { tbl = new T; fp = &f; tbl.[16].deref = fp; res = h(tbl); }
// ```
// Demand lifts through the forwarder with the offsets merged:
// `par_0@g.[8].deref` becomes `par_0@h.[16].deref`.
#[test]
#[ignore = "red: phase 13"]
fn demand_lifts_through_an_address_actual_with_the_offsets_merged() {
    let mut b = B::default();
    target(&mut b);
    dispatcher(&mut b, ".[8].deref");
    b.proc_("h", &["q@h"]);
    b.call_paths("H1", "h", "g", &[("q@h", path(".[8]"))]);
    b.bind_ret_slot("H1", 0, "r@h");
    b.ret("h", "r@h");
    entry(&mut b, "main");
    b.alloc("M2", "main", "tbl", "lt", "T");
    b.fnaddr("M4", "main", "fp", "f");
    asg(&mut b, "M5", "main", "tbl", ".[16].deref", "fp", "");
    b.call_ret("M7", "main", "res", "h", &["tbl"]);
    let h = run_hybrid(&b.finish());
    let demand: BTreeSet<String> = h
        .demand()
        .iter()
        .map(|(q, _, w)| format!("{}: {}", names().function_name(*q), w.show(cx(*q))))
        .collect();
    assert_eq!(
        demand,
        set(&["g: par_0@g.[8].deref", "h: par_0@h.[16].deref"])
    );
    assert_dispatched(&h, "par_0@g.[8].deref");
}

// ```text
// init(t) { fp = &f; t.[16].deref = fp; }
// main() { tbl = new T; init(tbl.[-8]); res = g(tbl); }   // g reads p.[8].deref
// ```
// The entry is written by a callee through an address actual, at
// `tbl.[-8].[16].deref`, i.e. `tbl.[8].deref`.
#[test]
#[ignore = "red: phase 13"]
fn an_entry_stored_through_an_address_actual_decides_the_call() {
    let mut b = B::default();
    target(&mut b);
    dispatcher(&mut b, ".[8].deref");
    b.proc_("init", &["t@i"]);
    b.fnaddr("I1", "init", "fp@i", "f");
    asg(&mut b, "I2", "init", "t@i", ".[16].deref", "fp@i", "");
    entry(&mut b, "main");
    b.alloc("M2", "main", "tbl", "lt", "T");
    b.call_paths("M3", "main", "init", &[("tbl", path(".[-8]"))]);
    b.call_ret("M7", "main", "res", "g", &["tbl"]);
    assert_dispatched(&run_hybrid(&b.finish()), "par_0@g.[8].deref");
}

// ```text
// h(q) { fp = &f; set(q.[16], fp); r = g(q); return r; }   // g reads p.[16].deref
// main() { tbl = new T; res = h(tbl); }
// ```
// The entry is written through a parameter, so `h` holds it at the symbolic
// `par_0@h.[16].deref` and `main` witnesses it through `h`'s summary.
#[test]
#[ignore = "red: phase 13"]
fn an_entry_stored_through_a_parameter_decides_the_call() {
    let mut b = B::default();
    target(&mut b);
    dispatcher(&mut b, ".[16].deref");
    setter(&mut b);
    b.proc_("h", &["q@h"]);
    b.fnaddr("H0", "h", "fp@h", "f");
    b.call_paths(
        "H1",
        "h",
        "set",
        &[("q@h", path(".[16]")), ("fp@h", path(""))],
    );
    b.call_ret("H2", "h", "r@h", "g", &["q@h"]);
    b.ret("h", "r@h");
    entry(&mut b, "main");
    b.alloc("M2", "main", "tbl", "lt", "T");
    b.call_ret("M7", "main", "res", "h", &["tbl"]);
    assert_dispatched(&run_hybrid(&b.finish()), "par_0@g.[16].deref");
}

// ```text
// init() { fp = &f; $ram.[108].deref = fp; }       // entry
// main() { x = $ram.[100]; res = g(x); }           // entry; g reads p.[8].deref
// ```
// pcode's layout: the table is in the one memory global, and `main` reads
// it through the frame with the adjustment `[8]`.
#[test]
#[ignore = "red: phase 13"]
fn a_table_in_the_global_frame_is_matched_with_an_adjustment() {
    let mut b = B::default();
    target(&mut b);
    dispatcher(&mut b, ".[8].deref");
    entry(&mut b, "init");
    b.fnaddr("I1", "init", "fp@i", "f");
    asg(&mut b, "I2", "init", ram(), ".[108].deref", "fp@i", "");
    entry(&mut b, "main");
    asg(&mut b, "M1", "main", "x", "", ram(), ".[100]");
    b.call_ret("M7", "main", "res", "g", &["x"]);
    assert_dispatched(&run_hybrid(&b.finish()), "par_0@g.[8].deref");
}
