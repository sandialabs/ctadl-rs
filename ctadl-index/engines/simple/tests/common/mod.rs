//! Checks and program builders shared by the integration tests.
//!
//! Names are ctadl ids through [`ctadl_index_simple::names`]: `p("m")` is the procedure `m`,
//! and every builder method takes names.

// Each test binary includes this module and uses only part of it.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use ctadl_index::facts::FlowVariable;
use ctadl_index_simple::access_path::{AccessPath, Base, BaseExt, PtVal, Show};
use ctadl_index_simple::analysis::HybridAnalysis;
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names::{alloc, global_id, proc_, sig, stmt, ty, var};
use ctadl_index_simple::names::{cx, names};
use ctadl_ir::cir::{Offset, PathSegment};

/// True for the per-call vertices: nodes that values flow through, never
/// values themselves.
fn is_placeholder(b: &FlowVariable) -> bool {
    matches!(b.base(), Base::Arg(..) | Base::ArgRet(..))
}

/// Every `points` row whose value is a `PtVal::Path` rooted at a
/// placeholder, rendered `proc: key ∋ value`. A placeholder may be the key
/// of a row, never its value: only published roots (`par_i@p`, `ret@p`) are
/// symbolic values.
pub fn placeholder_values(h: &HybridAnalysis) -> Vec<String> {
    h.points()
        .iter()
        .filter(|(_, _, v, _)| matches!(v, PtVal::Path(w) if is_placeholder(&w.base)))
        .map(|(p, key, v, _)| {
            format!(
                "{}: {} ∋ {}",
                names().function_name(*p),
                key.show(cx(*p)),
                v.show(cx(*p))
            )
        })
        .collect()
}

/// Fails on the first program in `programs` whose analysis has a
/// placeholder as a value, after counting the offenders in every program.
pub fn assert_no_placeholder_values<'a>(
    programs: impl IntoIterator<Item = (&'a str, HybridAnalysis)>,
) {
    let mut failures = Vec::new();
    for (name, h) in programs {
        let bad = placeholder_values(&h);
        if !bad.is_empty() {
            failures.push(format!(
                "{name}: {} rows, e.g. {:?}",
                bad.len(),
                &bad[..bad.len().min(3)]
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "placeholders appear as points-to values:\n{}",
        failures.join("\n")
    );
}

/// The procedure named `x`.
pub fn p(x: &str) -> Proc {
    proc_(x)
}

/// The procedures named in `items`.
pub fn procs(items: &[&str]) -> BTreeSet<Proc> {
    items.iter().map(|s| p(s)).collect()
}

pub fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// Parses `.f.[8].deref.#value` into accessors, exactly as written (not
/// normalized). The empty string is the empty path.
pub fn acc(s: &str) -> Vec<PathSegment> {
    s.split('.')
        .filter(|seg| !seg.is_empty())
        .map(|seg| {
            if let Some(k) = seg.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
                PathSegment::Offset(Offset(k.parse().expect("offset")))
            } else if seg == "deref" {
                PathSegment::Deref
            } else if seg == "#value" {
                PathSegment::Value
            } else {
                PathSegment::Field(seg.into())
            }
        })
        .collect()
}

/// The [`Path`] of [`acc`]'s accessors.
pub fn path(s: &str) -> Path {
    Path::from_accesses(acc(s))
}

/// What the program wrote anywhere into `$Seen.name`, the global frame's
/// value there, rendered.
pub fn seen(h: &HybridAnalysis, name: &str) -> BTreeSet<String> {
    h.points_to_path(&GLOBAL_FRAME, &AccessPath::global(global_id("Seen", name)))
        .iter()
        .map(|v| v.show(cx(GLOBAL_FRAME)).to_string())
        .collect()
}

/// The callees `s` reaches from `proc_` unconditionally, per the report.
pub fn callees(h: &HybridAnalysis, proc_: &str, s: &str) -> BTreeSet<Proc> {
    h.report().callees_of(&p(proc_), &stmt(s))
}

/// The `resolve` rows for `s`, as `(holder, callee, holds always)`.
pub fn resolved(h: &HybridAnalysis, s: &str) -> BTreeSet<(Proc, Proc, bool)> {
    let s = stmt(s);
    h.resolve()
        .iter()
        .filter(|(_, t, _, _)| *t == s)
        .map(|(m, _, callee, cs)| (*m, *callee, cs.holds_always()))
        .collect()
}

/// Each of `args` as an actual with the empty path: the variable itself.
fn bare<'a>(args: &[&'a str]) -> Vec<(&'a str, Path)> {
    args.iter().map(|a| (*a, fields(&[]))).collect()
}

/// Appends `in_proc` rows with consecutive line numbers per procedure, so the
/// programs below read like their source.
#[derive(Default)]
pub struct B {
    pub prog: Program,
    lines: BTreeMap<String, usize>,
}

impl B {
    /// The program built, its virtual calls devirtualized by
    /// [`Program::apply_cha_k1`].
    pub fn finish(mut self) -> Program {
        self.prog.apply_cha_k1();
        self.prog
    }

    pub fn proc_(&mut self, name: &str, formals: &[&str]) {
        self.prog.procedure.push((p(name),));
        for (i, f) in formals.iter().enumerate() {
            self.prog.formal.push((p(name), i as ArgIdx, var(f)));
        }
    }

    /// [`B::proc_`], and an entry of the program.
    pub fn entry(&mut self, name: &str, formals: &[&str]) {
        self.proc_(name, formals);
        self.prog.entry.push((p(name),));
    }

    /// Declares `par_i@owner` as passing its argument as `ty`. A formal with
    /// no declaration is [`FormalType::Shared`].
    pub fn formal_type(&mut self, owner: &str, i: ArgIdx, ty: FormalType) {
        self.prog.formal_type.push((p(owner), i, ty));
    }

    pub fn stmt(&mut self, st: &str, owner: &str) {
        let n = self.lines.entry(owner.to_string()).or_insert(0);
        self.prog.in_proc.push((stmt(st), p(owner), *n));
        *n += 1;
    }

    /// `y.d = x.src`, both paths of fields. A `&str` root is a local.
    pub fn assign(
        &mut self,
        st: &str,
        owner: &str,
        y: impl IntoRoot,
        d: &[&str],
        x: impl IntoRoot,
        src: &[&str],
    ) {
        self.assign_path(st, owner, y, fields(d), x, fields(src));
    }

    /// `y.d = x.src` with any accessors. Panics if the program is then
    /// invalid ([`Program::validate`]), e.g. when `y.d` is an address.
    pub fn assign_path(
        &mut self,
        st: &str,
        owner: &str,
        y: impl IntoRoot,
        d: Path,
        x: impl IntoRoot,
        src: Path,
    ) {
        self.stmt(st, owner);
        self.prog.push_assign(stmt(st), y, d, x, src);
        if let Err(e) = self.prog.validate() {
            panic!("invalid program: {e}");
        }
    }

    pub fn alloc(&mut self, st: &str, owner: &str, var_: &str, site: &str, ty_: &str) {
        self.stmt(st, owner);
        self.prog.alloc.push((stmt(st), var(var_), alloc(site)));
        self.prog.alloc_type.push((alloc(site), ty(ty_)));
    }

    pub fn call(&mut self, st: &str, owner: &str, callee: &str, args: &[&str]) {
        self.call_paths(st, owner, callee, &bare(args));
    }

    /// `callee(a_0.p_0, a_1.p_1, …)`: [`B::call`] with an access path for
    /// each actual, any accessors. Panics if the program is then invalid
    /// ([`Program::validate`]), e.g. when an actual's path is void.
    pub fn call_paths(&mut self, st: &str, owner: &str, callee: &str, args: &[(&str, Path)]) {
        self.stmt(st, owner);
        self.prog.direct_call.push((stmt(st), p(callee)));
        self.push_actuals(st, 0, args);
    }

    /// The `actual_arg` rows of `args` at slots `first`, `first + 1`, ….
    fn push_actuals(&mut self, st: &str, first: ArgIdx, args: &[(&str, Path)]) {
        for (i, (a, path)) in args.iter().enumerate() {
            self.prog
                .actual_arg
                .push((stmt(st), first + i as ArgIdx, var(a), *path));
        }
        if let Err(e) = self.prog.validate() {
            panic!("invalid program: {e}");
        }
    }

    /// `recv.poly(args…)`, a critical call: `recv` is operand 0.
    pub fn vcall(&mut self, st: &str, owner: &str, recv: &str, args: &[&str]) {
        self.vcall_paths(st, owner, recv, &bare(args));
    }

    /// `recv.poly(a_1.p_1, …)`: [`B::vcall`] with an access path for each
    /// argument after the receiver, which stays a bare variable.
    pub fn vcall_paths(&mut self, st: &str, owner: &str, recv: &str, args: &[(&str, Path)]) {
        self.stmt(st, owner);
        self.prog
            .virtual_call
            .push((stmt(st), var(recv), sig("poly(Obj)")));
        self.push_actuals(st, 0, &[(recv, fields(&[]))]);
        self.push_actuals(st, 1, args);
    }

    /// `var = &proc` in `owner`: the function value `&proc` is the
    /// allocation `"&proc"` of type `"$fn:proc"`, which dispatches
    /// [`FNPTR_SIG`] to `proc`. The type and lookup rows are added once per
    /// `proc`, however many times its address is taken.
    pub fn fnaddr(&mut self, st: &str, owner: &str, var_: &str, proc_: &str) {
        self.stmt(st, owner);
        let site = alloc(&format!("&{proc_}"));
        let t = ty(&format!("$fn:{proc_}"));
        self.prog.alloc.push((stmt(st), var(var_), site));
        let at = (site, t);
        if !self.prog.alloc_type.contains(&at) {
            self.prog.alloc_type.push(at);
        }
        let lk = (t, sig(FNPTR_SIG), p(proc_));
        if !self.prog.lookup.contains(&lk) {
            self.prog.lookup.push(lk);
        }
    }

    /// `fp(args…)`, an indirect call: `fp` is the operand at
    /// [`CALLEE_SLOT`] and the arguments keep slots 0, 1, ….
    pub fn fcall(&mut self, st: &str, owner: &str, fp: &str, args: &[&str]) {
        self.stmt(st, owner);
        self.prog.indirect_call.push((stmt(st), var(fp)));
        self.prog
            .actual_arg
            .push((stmt(st), CALLEE_SLOT, var(fp), fields(&[])));
        for (i, a) in args.iter().enumerate() {
            self.prog
                .actual_arg
                .push((stmt(st), i as ArgIdx, var(a), fields(&[])));
        }
    }

    /// `send(intent)`: an intent send of kind `kind`, its intent the local
    /// `intent` at [`INTENT_SLOT`].
    pub fn intent_send(&mut self, st: &str, owner: &str, kind: IntentKind, intent: &str) {
        self.stmt(st, owner);
        self.prog.intent_send.push((stmt(st), kind));
        self.push_actuals(st, INTENT_SLOT, &[(intent, fields(&[]))]);
    }

    /// `ret = fp(args…)`: [`B::fcall`] with its result bound.
    pub fn fcall_ret(&mut self, st: &str, owner: &str, ret: &str, fp: &str, args: &[&str]) {
        self.fcall(st, owner, fp, args);
        self.bind_ret_slot(st, 0, ret);
    }

    /// An entry `main` that allocates `o` and `v` fresh, at `lo@main` and
    /// `lv@main`, with line numbers `main1` and `main2`.
    pub fn entry_with_fresh_o_v(&mut self, main: &str) {
        self.entry(main, &[]);
        self.alloc(&format!("{main}1"), main, "o", &format!("lo@{main}"), "Obj");
        self.alloc(&format!("{main}2"), main, "v", &format!("lv@{main}"), "Obj");
    }

    /// `ret = recv.poly(args…)`: [`B::vcall`] with its result bound.
    pub fn vcall_ret(&mut self, st: &str, owner: &str, ret: &str, recv: &str, args: &[&str]) {
        self.vcall(st, owner, recv, args);
        self.bind_ret_slot(st, 0, ret);
    }

    /// `ret = callee(args…)`: [`B::call`] with its result bound.
    pub fn call_ret(&mut self, st: &str, owner: &str, ret: &str, callee: &str, args: &[&str]) {
        self.call(st, owner, callee, args);
        self.bind_ret_slot(st, 0, ret);
    }

    /// `return v` in `owner`: return slot 0.
    pub fn ret(&mut self, owner: &str, v: &str) {
        self.ret_slot(owner, 0, v);
    }

    /// `v` leaves `owner` through its return slot `i`. In dex, slot 1 is
    /// the exception: `throw v` is `ret_slot(owner, 1, v)`.
    pub fn ret_slot(&mut self, owner: &str, i: RetIdx, v: &str) {
        self.prog.ret.push((p(owner), i, var(v)));
    }

    /// `v` receives result slot `i` of the call `st`. Slot 1 is a catch
    /// handler's variable.
    pub fn bind_ret_slot(&mut self, st: &str, i: RetIdx, v: &str) {
        self.prog.bind_ret.push((stmt(st), i, var(v)));
    }
}

/// `Y.poly` and `Z.poly`, and the lookup table that dispatches to them.
pub fn poly_lib() -> B {
    let mut b = B::default();
    b.prog.lookup = vec![
        (ty("Y"), sig("poly(Obj)"), p("Y.poly")),
        (ty("Z"), sig("poly(Obj)"), p("Z.poly")),
    ];
    b.proc_("Y.poly", &["this@Y", "p@Y", "q@Y"]);
    b.assign("Y1", "Y.poly", "p@Y", &["f"], "q@Y", &[]); // p.f = q
    b.proc_("Z.poly", &["this@Z", "p@Z", "q@Z"]);
    b
}

/// `hc(x, o, v) { x.poly(o, v); }`, the call decided by `hc`'s callers, and
/// one entry caller per receiver type in `types`: `mc<T>() { o, v fresh;
/// x = new T; hc(x, o, v); }`.
pub fn caller_decided_program(types: &[&str]) -> Program {
    let mut b = poly_lib();
    b.proc_("hc", &["x@hc", "o@hc", "v@hc"]);
    b.vcall("C1", "hc", "x@hc", &["o@hc", "v@hc"]);
    for ty in types {
        let main = format!("mc{ty}");
        b.entry_with_fresh_o_v(&main);
        b.alloc(&format!("{main}3"), &main, "x", &format!("lx@{main}"), ty);
        b.call(&format!("{main}4"), &main, "hc", &["x", "o", "v"]);
    }
    b.finish()
}
