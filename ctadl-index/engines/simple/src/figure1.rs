//! Figure 1 of the paper, encoded in the [`crate::ir`] schema.
//!
//! This is the reference program the whole POC is aimed at, so it lives in
//! the library rather than in the example that prints it: the analysis tests
//! in `tests/` and the `figure1` example both build on it.
//!
//! ```java
//!  1 public class Obj{}
//!  2 public interface X{
//!  3   Obj poly(Obj obj);
//!  4 }
//!  5 public class Y implements X{
//!  7   public Obj poly(Obj obj){
//!  8     return obj;
//!  9   }
//! 10 }
//! 11 public class Z implements X{
//! 13   public Obj poly(Obj obj){
//! 14     return new Obj();
//! 15   }
//! 16 }
//! 17 public class FacadeImpl{
//! 18   public X id(X x){
//! 19     X tv = x;
//! 20     return tv;
//! 21   }
//! 22   public Obj foo(X x, Obj obj){
//! 24     X tx = id(x);
//! 25     return tx.poly(obj);
//! 26   }
//! 27   public Obj mid(X x, Obj obj){
//! 28     return foo(x, obj);
//! 29   }
//! 30   public Obj bar1(Obj obj){
//! 31     return mid(new Y(), obj);
//! 32   }
//! 33   public Obj bar2(Obj obj){
//! 34     return mid(new Z(), obj);
//! 35   }
//! 36   public void service(){
//! 37     Obj first = new Obj();
//! 38     Obj second = bar1(first);
//! 39     Obj third = bar2(first);
//! 40     assert(first == second);
//! 41     assert(first != third);
//! 42   }
//! 43 }
//! ```
//!
//! Nested expressions are flattened into temporaries (`t31`, `r25`, ...) and
//! every statement gets a label naming its source line. `service()` is the
//! entry procedure; the interesting statement is `L25`, the virtual call whose
//! callee is only pinned down once the context fixes `tx`'s type.

use std::collections::BTreeMap;

use crate::access_path::{AccessPath, Constraint, Summary};
use crate::ir::*;
use crate::names;

pub fn p(x: &str) -> Proc {
    names::proc_(x)
}
fn s(x: &str) -> Stmt {
    names::stmt(x)
}
fn v(x: &str) -> Var {
    names::var(x)
}
fn l(x: &str) -> Alloc {
    names::alloc(x)
}
fn t(x: &str) -> Type {
    names::ty(x)
}
fn g(x: &str) -> Sig {
    names::sig(x)
}

/// Build the EDB for Figure 1.
pub fn program() -> Program {
    let mut prog = Program::default();

    // -- types ------------------------------------------------------------
    prog.direct_subtype = vec![(t("Y"), t("X")), (t("Z"), t("X"))];

    prog.lookup = vec![
        (t("Y"), g("poly(Obj)"), p("Y.poly")),
        (t("Z"), g("poly(Obj)"), p("Z.poly")),
    ];

    // -- procedures -------------------------------------------------------
    prog.procedure = [
        "Y.poly",
        "Z.poly",
        "FacadeImpl.id",
        "FacadeImpl.foo",
        "FacadeImpl.mid",
        "FacadeImpl.bar1",
        "FacadeImpl.bar2",
        "FacadeImpl.service",
    ]
    .map(|n| (p(n),))
    .to_vec();

    prog.proc_type = vec![
        (p("Y.poly"), t("Y")),
        (p("Z.poly"), t("Z")),
        (p("FacadeImpl.id"), t("FacadeImpl")),
        (p("FacadeImpl.foo"), t("FacadeImpl")),
        (p("FacadeImpl.mid"), t("FacadeImpl")),
        (p("FacadeImpl.bar1"), t("FacadeImpl")),
        (p("FacadeImpl.bar2"), t("FacadeImpl")),
        (p("FacadeImpl.service"), t("FacadeImpl")),
    ];

    prog.proc_sig = vec![(p("Y.poly"), g("poly(Obj)")), (p("Z.poly"), g("poly(Obj)"))];

    prog.entry = vec![(p("FacadeImpl.service"),)];

    // Parameter 0 is the receiver (`this`).
    prog.formal = vec![
        (p("Y.poly"), 0, v("this@Y.poly")),
        (p("Y.poly"), 1, v("obj@Y.poly")),
        (p("Z.poly"), 0, v("this@Z.poly")),
        (p("Z.poly"), 1, v("obj@Z.poly")),
        (p("FacadeImpl.id"), 0, v("this@id")),
        (p("FacadeImpl.id"), 1, v("x@id")),
        (p("FacadeImpl.foo"), 0, v("this@foo")),
        (p("FacadeImpl.foo"), 1, v("x@foo")),
        (p("FacadeImpl.foo"), 2, v("obj@foo")),
        (p("FacadeImpl.mid"), 0, v("this@mid")),
        (p("FacadeImpl.mid"), 1, v("x@mid")),
        (p("FacadeImpl.mid"), 2, v("obj@mid")),
        (p("FacadeImpl.bar1"), 0, v("this@bar1")),
        (p("FacadeImpl.bar1"), 1, v("obj@bar1")),
        (p("FacadeImpl.bar2"), 0, v("this@bar2")),
        (p("FacadeImpl.bar2"), 1, v("obj@bar2")),
        (p("FacadeImpl.service"), 0, v("this@service")),
    ];

    prog.ret = vec![
        (p("Y.poly"), 0, v("obj@Y.poly")),   // 8
        (p("Z.poly"), 0, v("t14")),          // 14
        (p("FacadeImpl.id"), 0, v("tv")),    // 20
        (p("FacadeImpl.foo"), 0, v("r25")),  // 25
        (p("FacadeImpl.mid"), 0, v("r28")),  // 28
        (p("FacadeImpl.bar1"), 0, v("r31")), // 31
        (p("FacadeImpl.bar2"), 0, v("r34")), // 34
    ];

    // -- statements -------------------------------------------------------
    prog.in_proc = vec![
        (s("L14"), p("Z.poly"), 0),
        (s("L19"), p("FacadeImpl.id"), 0),
        (s("L24"), p("FacadeImpl.foo"), 0),
        (s("L25"), p("FacadeImpl.foo"), 1),
        (s("L28"), p("FacadeImpl.mid"), 0),
        (s("L31a"), p("FacadeImpl.bar1"), 0),
        (s("L31b"), p("FacadeImpl.bar1"), 1),
        (s("L34a"), p("FacadeImpl.bar2"), 0),
        (s("L34b"), p("FacadeImpl.bar2"), 1),
        (s("L37"), p("FacadeImpl.service"), 0),
        (s("L38"), p("FacadeImpl.service"), 1),
        (s("L39"), p("FacadeImpl.service"), 2),
    ];

    prog.alloc = vec![
        (s("L14"), v("t14"), l("l14")),   // new Obj() in Z.poly
        (s("L31a"), v("t31"), l("l31")),  // new Y()
        (s("L34a"), v("t34"), l("l34")),  // new Z()
        (s("L37"), v("first"), l("l37")), // new Obj()
    ];

    prog.alloc_type = vec![
        (l("l14"), t("Obj")),
        (l("l31"), t("Y")),
        (l("l34"), t("Z")),
        (l("l37"), t("Obj")),
    ];

    prog.push_assign(s("L19"), v("tv"), fields(&[]), v("x@id"), fields(&[])); // X tv = x;

    prog.direct_call = vec![
        (s("L24"), p("FacadeImpl.id")),
        (s("L28"), p("FacadeImpl.foo")),
        (s("L31b"), p("FacadeImpl.mid")),
        (s("L34b"), p("FacadeImpl.mid")),
        (s("L38"), p("FacadeImpl.bar1")),
        (s("L39"), p("FacadeImpl.bar2")),
    ];

    // The one critical call: tx.poly(obj).
    prog.virtual_call = vec![(s("L25"), v("tx"), g("poly(Obj)"))];

    prog.actual_arg = vec![
        (s("L24"), 0, v("this@foo"), fields(&[])),
        (s("L24"), 1, v("x@foo"), fields(&[])),
        (s("L25"), 0, v("tx"), fields(&[])),
        (s("L25"), 1, v("obj@foo"), fields(&[])),
        (s("L28"), 0, v("this@mid"), fields(&[])),
        (s("L28"), 1, v("x@mid"), fields(&[])),
        (s("L28"), 2, v("obj@mid"), fields(&[])),
        (s("L31b"), 0, v("this@bar1"), fields(&[])),
        (s("L31b"), 1, v("t31"), fields(&[])),
        (s("L31b"), 2, v("obj@bar1"), fields(&[])),
        (s("L34b"), 0, v("this@bar2"), fields(&[])),
        (s("L34b"), 1, v("t34"), fields(&[])),
        (s("L34b"), 2, v("obj@bar2"), fields(&[])),
        (s("L38"), 0, v("this@service"), fields(&[])),
        (s("L38"), 1, v("first"), fields(&[])),
        (s("L39"), 0, v("this@service"), fields(&[])),
        (s("L39"), 1, v("first"), fields(&[])),
    ];

    prog.bind_ret = vec![
        (s("L24"), 0, v("tx")),
        (s("L25"), 0, v("r25")),
        (s("L28"), 0, v("r28")),
        (s("L31b"), 0, v("r31")),
        (s("L34b"), 0, v("r34")),
        (s("L38"), 0, v("second")),
        (s("L39"), 0, v("third")),
    ];

    prog.apply_cha_k1();
    prog
}

/// The summaries a compositional, context-insensitive pointer analysis
/// computes for Figure 1's procedures — the paper's Figure 2 — written as
/// access-path constraints rooted at symbolic variables (`par_i@p`,
/// `ret@p`).
///
/// Figure 1 has no field or index accesses, so every path here is a bare
/// symbolic root; paths with `.f`/`[c]`/`[π]` suffixes are exercised in the
/// `access_path` module's tests. The imprecision the paper is after is
/// visible in `foo`/`mid`/`bar1`/`bar2`: inlining both `poly`
/// implementations makes every summary say the result may be *either* the
/// argument or `l14`, which is why `service()`'s assertions can't be
/// verified without Hybrid Inlining.
pub fn figure2_summaries() -> BTreeMap<Proc, Summary> {
    let ret = AccessPath::ret;
    let par = AccessPath::param;
    let l14 = || names::alloc("l14");

    let mut summaries = BTreeMap::new();

    // Figure 2(b): id() is an identity procedure. The locals tv and x have
    // been transitively eliminated, leaving only symbolic roots.
    summaries.insert(
        p("FacadeImpl.id"),
        Summary::from([Constraint::Path {
            sup: ret(),
            sub: par(1),
        }]),
    );

    // Figure 2(c): Y.poly returns its argument.
    summaries.insert(
        p("Y.poly"),
        Summary::from([Constraint::Path {
            sup: ret(),
            sub: par(1),
        }]),
    );

    // Figure 2(d): Z.poly returns a fresh Obj allocated at l14.
    summaries.insert(
        p("Z.poly"),
        Summary::from([Constraint::Tag {
            sup: ret(),
            sub: l14(),
        }]),
    );

    // Figure 2(e): summarizing foo() inlines *both* poly implementations at
    // L25, since tx's type is unknown without a context; mid() inherits the
    // same imprecision.
    for q in ["FacadeImpl.foo", "FacadeImpl.mid"] {
        summaries.insert(
            p(q),
            Summary::from([
                Constraint::Path {
                    sup: ret(),
                    sub: par(2),
                },
                Constraint::Tag {
                    sup: ret(),
                    sub: l14(),
                },
            ]),
        );
    }

    // Figure 2(f): bar1() pins the receiver to Y (and bar2() to Z), but the
    // context-insensitive summaries of mid() have already merged the two
    // callees, so both still admit both results.
    for q in ["FacadeImpl.bar1", "FacadeImpl.bar2"] {
        summaries.insert(
            p(q),
            Summary::from([
                Constraint::Path {
                    sup: ret(),
                    sub: par(1),
                },
                Constraint::Tag {
                    sup: ret(),
                    sub: l14(),
                },
            ]),
        );
    }

    summaries
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::access_path::{Base, BaseExt, Show};
    use crate::names::{cx, names};
    use std::collections::HashSet;

    #[test]
    fn every_statement_is_in_exactly_one_procedure() {
        let prog = program();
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
            .chain(prog.direct_call.iter().map(|(s, ..)| s))
            .chain(prog.virtual_call.iter().map(|(s, ..)| s))
            .chain(prog.actual_arg.iter().map(|(s, ..)| s))
            .chain(prog.bind_ret.iter().map(|(s, ..)| s));
        for st in mentioned {
            assert!(
                declared.contains(st),
                "{} has no in_proc fact",
                names().statement_name(*st)
            );
        }
    }

    #[test]
    fn callsite_arities_match_the_callee() {
        let prog = program();
        let arity = |proc: &Proc| prog.formal.iter().filter(|(q, ..)| q == proc).count();
        for (site, callee) in &prog.direct_call {
            let args = prog.actual_arg.iter().filter(|(s, ..)| s == site).count();
            assert_eq!(
                args,
                arity(callee),
                "arity mismatch at {} -> {}",
                names().statement_name(*site),
                names().function_name(*callee)
            );
        }
    }

    #[test]
    fn the_virtual_callsite_dispatches_to_both_implementations() {
        let prog = program();
        let (_, _, sig) = &prog.virtual_call[0];
        let targets: Vec<_> = prog
            .lookup
            .iter()
            .filter(|(_, g, _)| g == sig)
            .map(|(_, _, p)| names().function_name(*p).to_string())
            .collect();
        assert_eq!(targets, vec!["Y.poly", "Z.poly"]);
    }

    #[test]
    fn summary_paths_are_rooted_at_symbolic_variables() {
        // Published summaries have had their locals eliminated (§2.1), so
        // every path is rooted at a par_i@p or ret@p, never a Base::Var.
        for (owner, summary) in figure2_summaries() {
            for constraint in &summary {
                for path in constraint.paths() {
                    assert!(
                        !matches!(path.base.base(), Base::Var(_)),
                        "local root in summary of {}: {}",
                        names().function_name(owner),
                        constraint.show(cx(owner))
                    );
                }
            }
        }
    }

    #[test]
    fn summary_roots_exist_in_the_edb() {
        let prog = program();
        let procs: HashSet<&Proc> = prog.procedure.iter().map(|(p,)| p).collect();
        let sites: HashSet<&Alloc> = prog.alloc.iter().map(|(_, _, l)| l).collect();
        for (owner, summary) in figure2_summaries() {
            assert!(
                procs.contains(&owner),
                "summary for unknown proc {}",
                names().function_name(owner)
            );
            for constraint in &summary {
                for path in constraint.paths() {
                    match path.base.base() {
                        Base::Param(i) => assert!(
                            prog.formal
                                .iter()
                                .any(|(fp, fi, _)| *fp == owner && *fi == i),
                            "{} names a formal the EDB lacks",
                            path.show(cx(owner))
                        ),
                        Base::Ret(i) => assert!(
                            prog.ret.iter().any(|(rp, ri, _)| *rp == owner && *ri == i),
                            "{} names a return the EDB lacks",
                            path.show(cx(owner))
                        ),
                        // Figure 2 is the context-insensitive oracle: no
                        // locals, and no deferred critical statements.
                        _ => unreachable!("{} has no place in Figure 2", path.show(cx(owner))),
                    }
                }
                if let Constraint::Tag { sub: site, .. } = constraint {
                    assert!(
                        sites.contains(site),
                        "unknown allocation site {}",
                        names::object_name(*site)
                    );
                }
            }
        }
    }

    #[test]
    fn id_summary_matches_figure_2b() {
        let summaries = figure2_summaries();
        let rendered: Vec<String> = summaries[&p("FacadeImpl.id")]
            .iter()
            .map(|c| c.show(cx(p("FacadeImpl.id"))).to_string())
            .collect();
        assert_eq!(rendered, ["ret@FacadeImpl.id ⊇ par_1@FacadeImpl.id"]);
    }
}
