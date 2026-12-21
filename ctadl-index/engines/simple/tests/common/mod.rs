//! Checks and program builders shared by the integration tests.
//!
//! Names are ctadl ids through [`ctadl_index_simple::names`]: `p("m")` is the procedure `m`,
//! and every builder method takes names.

// Each test binary includes this module and uses only part of it.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use ctadl_index::facts::schema;
use ctadl_index::facts::{CallTargetObject, CondId, FlowVariable, GuardKind, Str};
use ctadl_index_simple::access_path::{AccessPath, Base, BaseExt, PtVal, Show};
use ctadl_index_simple::analysis::{Decision, HybridAnalysis};
use ctadl_index_simple::cond::{Cond, Guard};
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

/// The callees `s` reaches from `proc_` unconditionally, per the report. Fails unless the
/// saved settlement agrees with the report ([`settles_as_report`]).
pub fn callees(h: &HybridAnalysis, proc_: &str, s: &str) -> BTreeSet<Proc> {
    settles_as_report(h);
    h.report().callees_of(&p(proc_), &stmt(s))
}

/// The four tables the index saves for its conditional rows (design D1).
#[derive(Default)]
pub struct CondTables {
    pub cond_edge: Vec<schema::cond_edge::Record>,
    pub cond_call: Vec<schema::cond_call::Record>,
    pub cond_guard: Vec<schema::cond_guard::Record>,
    pub settle: Vec<schema::settle::Record>,
}

/// The conditional tables the index saves for the finished analysis `h`. The engine writes
/// them empty until it has a settlement pass, and so does this; the pass replaces this body
/// with the writers the engine saves through.
pub fn cond_tables(h: &HybridAnalysis) -> CondTables {
    let t = ctadl_index_simple::output::conditional(h, &h.settle());
    CondTables {
        cond_edge: t.cond_edge,
        cond_call: t.cond_call,
        cond_guard: t.cond_guard,
        settle: t.settle,
    }
}

/// One guard of a saved condition, named by content, since a `cond_id` is numbered per run:
/// its function, kind and access path, and its outcomes (a guard holds if any one does).
pub type GuardName = (
    Proc,
    GuardKind,
    FlowVariable,
    Path,
    BTreeSet<(Option<CallTargetObject>, Option<Str>)>,
);

/// Each saved condition's guards, by its `cond_id`: the `cond_guard` rows grouped by
/// condition and guard number. Every `cond_id` has rows; `true` is a null `settle.cond_id`.
pub fn guards_by_cond(
    rows: &[schema::cond_guard::Record],
) -> BTreeMap<CondId, BTreeSet<GuardName>> {
    type Key = (CondId, u32);
    let mut by_key: BTreeMap<Key, (Proc, GuardKind, FlowVariable, Path, BTreeSet<_>)> =
        BTreeMap::new();
    for (f, c, n, kind, var, path, outcome, outcome_str) in rows {
        let guard = by_key
            .entry((*c, *n))
            .or_insert_with(|| (*f, *kind, *var, *path, BTreeSet::new()));
        assert_eq!(
            (guard.0, guard.1, guard.2, guard.3),
            (*f, *kind, *var, *path),
            "the rows of guard {n} of {c:?} are over one access path"
        );
        guard.4.insert((*outcome, *outcome_str));
    }
    let mut out: BTreeMap<CondId, BTreeSet<GuardName>> = BTreeMap::new();
    for ((c, _), guard) in by_key {
        out.entry(c).or_default().insert(guard);
    }
    out
}

/// The guards of the analysis's condition `c`, closed in `holder`, named as
/// [`guards_by_cond`] names a saved one's.
pub fn guard_names(holder: Proc, c: &Cond) -> BTreeSet<GuardName> {
    c.guards()
        .iter()
        .map(|g| {
            let (kind, outcomes): (_, BTreeSet<_>) = match g {
                Guard::Class { .. } => (
                    GuardKind::Class,
                    g.classes().iter().map(|t| (Some(*t), None)).collect(),
                ),
                Guard::IndexConst { .. } => (
                    GuardKind::IndexConst,
                    g.consts().iter().map(|s| (None, Some(*s))).collect(),
                ),
                Guard::IndexAlloc { .. } => (GuardKind::IndexAlloc, [(None, None)].into()),
            };
            (holder, kind, g.path().base, g.path().accessors, outcomes)
        })
        .collect()
}

/// The functions where a decision of `cond_call` settles, by the saved tables alone: starting
/// from the decision's conditions in its holder, each step up through a call settles every
/// guard still open by one `settle` row at that call, and leaves open in the caller the rows'
/// `by` guards, their conditions' guards and, when the call itself is conditional, one of its
/// `cond_call` conditions' guards. The decision settles where some chain of steps leaves no
/// guard open.
fn settled_by_tables(
    t: &CondTables,
    guards: &BTreeMap<CondId, BTreeSet<GuardName>>,
    holder: Proc,
    starts: &[CondId],
) -> BTreeSet<Proc> {
    let guards_of = |c: &CondId| {
        guards
            .get(c)
            .cloned()
            .unwrap_or_else(|| panic!("{c:?} has no cond_guard rows"))
    };
    let single = |c: &CondId| {
        let gs = guards_of(c);
        assert_eq!(
            gs.len(),
            1,
            "settle names a guard by a one-guard condition: {gs:?}"
        );
        gs.into_iter().next().unwrap()
    };
    // The settle rows of each callee guard, as (caller, call, what it leaves open there).
    type Alt = (Proc, Stmt, BTreeSet<GuardName>);
    let mut alts: BTreeMap<GuardName, Vec<Alt>> = BTreeMap::new();
    for (caller, insn, g, by, c) in &t.settle {
        let mut open = c.as_ref().map(guards_of).unwrap_or_default();
        open.extend(by.as_ref().map(single));
        alts.entry(single(g))
            .or_default()
            .push((*caller, *insn, open));
    }
    let mut call_conds: BTreeMap<(Proc, Stmt, Proc), Vec<BTreeSet<GuardName>>> = BTreeMap::new();
    for (f, insn, target, c) in &t.cond_call {
        call_conds
            .entry((*f, *insn, *target))
            .or_default()
            .push(guards_of(c));
    }

    let mut seen: BTreeSet<(Proc, BTreeSet<GuardName>)> = BTreeSet::new();
    let mut work: Vec<_> = starts.iter().map(|c| (holder, guards_of(c))).collect();
    let mut settled = BTreeSet::new();
    while let Some((q, open)) = work.pop() {
        if !seen.insert((q, open.clone())) {
            continue;
        }
        if open.is_empty() {
            settled.insert(q);
            continue;
        }
        // Per call into `q`, each open guard's alternatives there; a call with none for some
        // guard does not settle it.
        let mut at: BTreeMap<(Proc, Stmt), Vec<Vec<&BTreeSet<GuardName>>>> = BTreeMap::new();
        for (i, g) in open.iter().enumerate() {
            for (caller, insn, left) in alts.get(g).into_iter().flatten() {
                let per_guard = at
                    .entry((*caller, *insn))
                    .or_insert_with(|| vec![Vec::new(); open.len()]);
                per_guard[i].push(left);
            }
        }
        for ((caller, insn), per_guard) in at {
            if per_guard.iter().any(Vec::is_empty) {
                continue;
            }
            let mut choices = vec![BTreeSet::new()];
            for options in &per_guard {
                choices = choices
                    .iter()
                    .flat_map(|so_far| {
                        options.iter().map(move |left| {
                            let mut next: BTreeSet<GuardName> = so_far.clone();
                            next.extend(left.iter().cloned());
                            next
                        })
                    })
                    .collect();
            }
            for next in choices {
                match call_conds.get(&(caller, insn, q)) {
                    None => work.push((caller, next)),
                    Some(conds) => {
                        for c in conds {
                            let mut with_call = next.clone();
                            with_call.extend(c.iter().cloned());
                            work.push((caller, with_call));
                        }
                    }
                }
            }
        }
    }
    settled
}

/// Fails unless, for every conditional decision of a call or send in `h`, the functions where
/// composing `settle` rows up from the decision leaves no guard open (by the saved tables
/// alone) are those where [`HybridAnalysis::report`] settles it, and its `cond_call` rows are
/// its conditions. Returns the number of conditional decisions checked.
pub fn settles_as_report(h: &HybridAnalysis) -> usize {
    let t = cond_tables(h);
    let guards = guards_by_cond(&t.cond_guard);
    let report = h.report();
    let mut failures = Vec::new();
    let mut checked = 0;
    for (m, s, callee, rs) in h.resolve() {
        if rs.holds_always() {
            continue;
        }
        checked += 1;
        let what = format!(
            "{}: {s:?} -> {}",
            names().function_name(*m),
            names().function_name(*callee)
        );
        let starts: Vec<CondId> = t
            .cond_call
            .iter()
            .filter(|(f, insn, target, _)| (f, insn, target) == (m, s, callee))
            .map(|(.., c)| *c)
            .collect();
        let want: BTreeSet<_> = rs.iter().map(|c| guard_names(*m, c)).collect();
        let got: BTreeSet<_> = starts
            .iter()
            .map(|c| guards.get(c).cloned().unwrap_or_default())
            .collect();
        if got != want {
            failures.push(format!(
                "{what}: cond_call's conditions {got:?}, want the decision's {want:?}"
            ));
            continue;
        }
        let by_report: BTreeSet<Proc> = report
            .reach
            .iter()
            .filter(|(_, t2, d, cs)| t2 == s && *d == Decision::Call(*callee) && cs.holds_always())
            .map(|(q, ..)| *q)
            .collect();
        let by_tables = settled_by_tables(&t, &guards, *m, &starts);
        if by_tables != by_report {
            let show = |ps: &BTreeSet<Proc>| -> Vec<String> {
                ps.iter()
                    .map(|q| names().function_name(*q).into_owned())
                    .collect()
            };
            failures.push(format!(
                "{what}: settle settles it in {:?}, Report in {:?}",
                show(&by_tables),
                show(&by_report)
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "settle disagrees with Report on {} of {checked} conditional decisions:\n{}",
        failures.len(),
        failures.join("\n")
    );
    checked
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
