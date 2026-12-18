use super::*;

use smallvec::smallvec;
use std::collections::HashSet;

use super::visit::Visitor;
use crate::cir::call::*;
use crate::indexvec;

// def F(p, q)
// {
//   a = q;
//   p = a;
//   return p;
// }
fn function_f() -> FunctionData {
    let mut f = FunctionData::default();
    f.set_name("F".to_string());
    f.set_return_type(ReturnType { arity: 1 });
    f.params.push(ParameterType::SharedFields);
    f.params.push(ParameterType::SharedFields);
    let a_idx = f.intern_local("a");
    let blocks = f.blocks.blocks_mut();
    let _start = blocks.push(BasicBlockData::new(Some(Terminator::new_kind(
        TerminatorKind::Goto {
            targets: vec![BasicBlockIdx::new(1)].into(),
        },
    ))));
    let body = blocks.push(BasicBlockData::new(None));
    {
        let a = AccessPath::from(VariableRef::new_local_idx(a_idx));
        let p = AccessPath::from(VariableRef::new_parameter(ParameterIdx::new(0)));
        let q = AccessPath::from(VariableRef::new_parameter(ParameterIdx::new(1)));
        let stmts: IndexVec<StatementIdx, _> = indexvec![
            Statement::new_kind(StatementKind::assign(a.base.clone(), [Exp::from(q)])),
            Statement::new_kind(StatementKind::assign(
                p.base.clone(),
                [Exp::from(a.clone())]
            )),
        ];
        let body_block = &mut f[body];
        body_block.extend(stmts);
        body_block.terminator = Some(Terminator::new_kind(TerminatorKind::Return {
            args: smallvec![Exp::from(p)],
        }));
    }
    f
}

//def G(b) {
//  a = 1;
//  c = F(a, b);
//  return c;
//}
fn function_g() -> FunctionData {
    let mut g = FunctionData {
        name: "G".to_string(),
        ..Default::default()
    };
    g.set_return_type(ReturnType { arity: 1 });
    g.params.push(ParameterType::SharedFields);
    let a_idx = g.intern_local("a");
    let c_idx = g.intern_local("c");
    let a = AccessPath::from(VariableRef::new_local_idx(a_idx));
    let b = AccessPath::from(VariableRef::new_parameter(ParameterIdx::new(0)));
    let c = AccessPath::from(VariableRef::new_local_idx(c_idx));
    let call_edges = CallEdges::Explicit(thin_vec::thin_vec!["F".to_string()]);
    let style = CallStyle::DirectCall { call_edges };
    let stmts: IndexVec<StatementIdx, _> = indexvec![
        Statement::new_kind(StatementKind::assign(
            a.base.clone(),
            [Exp::Bytes(1u8.to_be_bytes().to_vec())]
        )),
        Statement::new_kind(StatementKind::CallAssign {
            style,
            rets: vec![VariableRef::new_local_idx(c_idx)].into(),
            args: vec![Exp::from(a), Exp::from(b)].into()
        }),
    ];
    let blocks = g.blocks.blocks_mut();
    let body = blocks.push(BasicBlockData::new(Some(Terminator::new_kind(
        TerminatorKind::Return {
            args: vec![Exp::from(c)].into(),
        },
    ))));
    let body_block = &mut g[body];
    body_block.extend(stmts);
    g
}

// c1 is never set anywhere.
//def G1(b) {
//  a = 1;
//  c = F(a, b);
//  return c1;
//}
fn function_g1() -> FunctionData {
    let mut g = FunctionData {
        name: "G1".to_string(),
        ..Default::default()
    };
    g.set_return_type(ReturnType { arity: 1 });
    g.params.push(ParameterType::SharedFields);
    let a_idx = g.intern_local("a");
    let c_idx = g.intern_local("c");
    let c1_idx = g.intern_local("c1");
    let a = AccessPath::from(VariableRef::new_local_idx(a_idx));
    let b = AccessPath::from(VariableRef::new_parameter(ParameterIdx::new(0)));
    let _c = AccessPath::from(VariableRef::new_local_idx(c_idx));
    let c1 = AccessPath::from(VariableRef::new_local_idx(c1_idx));
    let call_edges = CallEdges::Explicit(thin_vec::thin_vec!["F".to_string()]);
    let style = CallStyle::DirectCall { call_edges };
    let stmts: IndexVec<StatementIdx, _> = indexvec![
        Statement::new_kind(StatementKind::assign(
            a.base.clone(),
            [Exp::Bytes(1u8.to_be_bytes().to_vec())]
        )),
        Statement::new_kind(StatementKind::CallAssign {
            style,
            rets: vec![VariableRef::new_local_idx(c_idx)].into(),
            args: vec![Exp::from(a), Exp::from(b)].into()
        }),
    ];
    let blocks = g.blocks.blocks_mut();
    let body = blocks.push(BasicBlockData::new(Some(Terminator::new_kind(
        TerminatorKind::Return {
            args: vec![Exp::from(c1)].into(),
        },
    ))));
    let body_block = &mut g[body];
    body_block.extend(stmts);
    g
}

// global g;
// def F(p)
// {
//   store $g.bar := p;
//   x = $g.bar;
//   return x;
// }
fn program_h() -> Program {
    let mut program = Program::default();
    let g = program.declare_global("g", None);
    program.functions.push(FunctionData::default());
    let h = &mut program.functions[0.into()];
    h.set_name("F".to_string());
    h.params.push(ParameterType::SharedFields);
    let blocks = h.blocks.blocks_mut();
    let _start = blocks.push(BasicBlockData::new(Some(Terminator::new_kind(
        TerminatorKind::Goto {
            targets: vec![BasicBlockIdx::new(1)].into(),
        },
    ))));
    let body = blocks.push(BasicBlockData::new(None));
    {
        let p = AccessPath::from(VariableRef::new_parameter(ParameterIdx::new(0)));
        let global_ref = VariableRef::global(g);
        let x = VariableRef::new_local_idx(h.intern_local("x"));
        let stmts: IndexVec<StatementIdx, _> = indexvec![
            Statement::new_kind(StatementKind::store(
                AccessPath::from(global_ref.clone()),
                PathSegment::field("bar"),
                Exp::from(p.clone()),
            )),
            Statement::new_kind(StatementKind::assign(
                x.clone(),
                [Exp::path(AccessPath::new(
                    global_ref.clone(),
                    [PathSegment::field("bar")],
                ))],
            )),
        ];
        h.return_type = ReturnType { arity: 1 };
        let body_block = &mut h[body];
        body_block.extend(stmts);
        body_block.terminator = Some(Terminator::new_kind(TerminatorKind::Return {
            args: smallvec![Exp::variable(x)],
        }));
    }
    program
}

// Call this after running ssa. Checks some SSA properties and verifies the AST.
fn check_ssa_func(f: &FunctionData) {
    let mut verify = CirVerify::default();
    verify.visit_function_data(FunctionIdx::new(0), f);
    assert_eq!(Ok(()), verify.take_error());

    SsaCheck::default().visit_function_data(FunctionIdx::new(0), f);
}

#[test]
fn test_ssa_function_f() {
    let f = function_f();
    let mut f_ssa = f.clone();
    log::trace!("{f}");
    transform(&mut f_ssa, false);
    log::trace!("{f_ssa}");
    check_ssa_func(&f_ssa);
}

#[test]
fn test_ssa_function_g() {
    let g = function_g();
    let mut g_ssa = g.clone();
    log::trace!("{g}");
    transform(&mut g_ssa, false);
    check_ssa_func(&g_ssa);
    // The parameter's entry binding and the body; there is no entry binding of a global.
    assert_eq!(g_ssa[0.into()].len(), 4);
    assert!(g_ssa[0.into()].terminator_opt().is_some());
}

#[test]
fn test_ssa_function_g1() {
    let g = function_g1();
    let mut g_ssa = g.clone();
    log::trace!("{g}");
    transform(&mut g_ssa, false);
    check_ssa_func(&g_ssa);
    // The parameter's entry binding and the body; there is no entry binding of a global.
    assert_eq!(g_ssa[0.into()].len(), 4);
    assert!(g_ssa[0.into()].terminator_opt().is_some());
}

#[test]
fn test_ssa_function_h() {
    let mut p = program_h();
    log::trace!("{p}");
    transform_program(&mut p, false);
    check_ssa_func(&p.functions[0.into()]);
}

/// SSA leaves a global alone (G4): after the whole pipeline, no reference to `$g` is
/// versioned, no statement binds `$g` at the entry, and no phi mentions it; the program
/// verifies with its globals table.
#[test]
fn test_ssa_never_versions_a_global() {
    let mut p = program_h();
    run_pipeline(&mut p, Pipeline::index_default());
    p.verify().unwrap();
    let f = &p.functions[0.into()];
    let mut globals = 0;
    for (_, block) in f.blocks.iter_enumerated() {
        for s in block.statements.iter() {
            if let StatementKind::Phi { dest, operands } = &s.kind {
                assert!(!dest.variable.is_global(), "{s:?}");
                assert!(
                    operands.iter().all(|(_, v)| !v.variable.is_global()),
                    "{s:?}"
                );
            }
            assert!(
                s.iter_dst_var().all(|v| !v.variable.is_global()),
                "a global is defined: {s:?}"
            );
            for v in s.iter_src_var().filter(|v| v.variable.is_global()) {
                assert_eq!(v.version, None, "{s:?}");
                globals += 1;
            }
        }
    }
    assert!(globals >= 1, "the global's references were lost:\n{p}");
    let dump = p.to_string();
    assert!(dump.contains("$g.bar"), "{dump}");
    assert!(!dump.contains("$g_"), "{dump}");
}

#[test]
fn test_prune_unreachable() {
    let mut f = FunctionData {
        name: "PruneMe".to_string(),
        return_type: ReturnType { arity: 0 },
        ..Default::default()
    };
    let blocks = f.blocks.blocks_mut();

    // Block 0: goto 1
    blocks.push(BasicBlockData::new(Some(Terminator::new_kind(
        TerminatorKind::Goto {
            targets: smallvec![BasicBlockIdx::new(1)],
        },
    ))));

    // Block 1: return
    blocks.push(BasicBlockData::new(Some(Terminator::new_kind(
        TerminatorKind::Return { args: smallvec![] },
    ))));

    // Block 2: unreachable, goto 1
    blocks.push(BasicBlockData::new(Some(Terminator::new_kind(
        TerminatorKind::Goto {
            targets: smallvec![BasicBlockIdx::new(1)],
        },
    ))));

    assert_eq!(f.blocks.num_nodes(), 3);

    // Transform with prune=true
    transform(&mut f, true);

    // Should have 2 blocks + 1 exit block (from complete()) = 3 blocks
    // If it didn't prune, it would have 4 blocks (and panic)
    assert_eq!(f.blocks.num_nodes(), 3);
}

/// Checks for multiply-defined variables
#[derive(Default, Debug)]
struct SsaCheck {
    defs: HashSet<VariableRef>,
}

impl Visitor for SsaCheck {
    fn visit_statement_kind(&mut self, stmt: &StatementKind, location: Location) {
        self.super_statement_kind(stmt, location);
        for dst in stmt.iter_dst_var() {
            assert!(self.defs.insert(dst.clone()), "multiple definitions: {dst}");
        }
    }
}

/// The cleanup passes are documented as doing nothing to a program that has already been
/// through them. This test checks the claim instead of taking it on trust.
///
/// Note what this does not check. [`transform`] requires that the function is not already in
/// SSA form, and it means it: `complete` moves returns into a new exit block every time it
/// runs, so running the whole [`Pipeline::index_default`] a second time makes the control-flow
/// graph bigger. Running the pipeline twice is safe only for the passes that say they are safe
/// to repeat.
#[test]
fn test_pipeline_cleanups_are_noops_after_index_default() {
    let cleanups = Pipeline {
        ssa: false,
        ..Pipeline::index_default()
    };
    for mut program in [program_f(), program_h()] {
        run_pipeline(&mut program, Pipeline::index_default());
        // `Program` does not implement `PartialEq`. Printing it gives the full IR dump, and
        // comparing dumps is what "the passes changed nothing" means here anyway.
        let once = program.to_string();
        run_pipeline(&mut program, cleanups);
        assert_eq!(
            once,
            program.to_string(),
            "a cleanup pass changed an already-preprocessed program"
        );
        for (idx, f) in program.functions.iter_enumerated() {
            let mut verify = CirVerify::default();
            verify.visit_function_data(idx, f);
            assert_eq!(Ok(()), verify.take_error());
        }
    }
}

/// `tag()` records which passes ran, so it has to give different names to pipelines that a
/// report might compare.
#[test]
fn test_pipeline_tag() {
    assert_eq!(
        Pipeline::index_default().tag(),
        "dt+co+m2r(w8)+ssa(prune)+cp"
    );
    assert_eq!(
        Pipeline::index_default().prune(false).tag(),
        "dt+co+m2r(w8)+ssa+cp"
    );
    assert_eq!(Pipeline::ssa_only().tag(), "ssa(prune)");
    assert_eq!(Pipeline::ssa_only().prune(false).tag(), "ssa");
    assert_eq!(Pipeline::none().tag(), "none");
    // Pruning does nothing without SSA, and the tag says so instead of suggesting that a pass
    // ran.
    assert_eq!(Pipeline::none().prune(true).tag(), "none");
}

/// Running the pipeline on several threads hands each thread whole functions, so it has to give
/// the same program as running it on one.
#[test]
fn test_pipeline_threads_match_serial() {
    let program = || {
        let mut program = Program::default();
        for _ in 0..16 {
            program
                .functions
                .extend(program_f().functions.iter().cloned());
            program
                .functions
                .extend(program_h().functions.iter().cloned());
        }
        program
    };
    let mut serial = program();
    run_pipeline(&mut serial, Pipeline::index_default());
    let mut parallel = program();
    run_pipeline_with_threads(&mut parallel, Pipeline::index_default(), 4);
    assert!(serial.to_string().contains("phi "), "SSA ran");
    assert_eq!(serial.to_string(), parallel.to_string());
}

/// Checks that `Pipeline::none()` really runs no passes.
#[test]
fn test_pipeline_none_is_identity() {
    let mut program = program_f();
    let before = program.to_string();
    run_pipeline(&mut program, Pipeline::none());
    assert_eq!(before, program.to_string());
}

fn program_f() -> Program {
    let mut program = Program::default();
    program.functions.push(function_f());
    program
}

// Pruned SSA.
//
// Each test CFG below has a variable whose phi minimal SSA would place but no use observes, and
// one whose phi a use does observe. `phi_placements` names phis by (block, unversioned variable)
// so the pruned and minimal forms can be compared even though their version numbers differ.

fn local(f: &mut FunctionData, name: &str) -> VariableRef {
    VariableRef::new_local_idx(f.intern_local(name))
}

fn konst(n: u8) -> Exp {
    Exp::Bytes(vec![n])
}

fn goto(targets: &[usize]) -> Option<Terminator> {
    Some(Terminator::new_kind(TerminatorKind::Goto {
        targets: targets.iter().map(|&t| BasicBlockIdx::new(t)).collect(),
    }))
}

fn assign(dest: &VariableRef, sources: impl IntoIterator<Item = Exp>) -> Statement {
    Statement::new_kind(StatementKind::assign(dest.clone(), sources))
}

// def Diamond(p) {
//   if (..) { x = 1; t = 1; p = 1; } else { x = 2; t = 2; }
//   return x;
// }
//
// `x` is returned, so it needs a phi at the join. `p` is rebound but its rebinding never reaches
// the caller, and `t` is never read, so neither gets one.
fn function_diamond() -> FunctionData {
    let mut f = FunctionData {
        name: "Diamond".to_string(),
        ..Default::default()
    };
    f.set_return_type(ReturnType { arity: 1 });
    f.params.push(ParameterType::SharedFields);
    let x = local(&mut f, "x");
    let t = local(&mut f, "t");
    let p = VariableRef::new_parameter(ParameterIdx::new(0));
    let blocks = f.blocks.blocks_mut();
    blocks.push(BasicBlockData::new(goto(&[1, 2])));
    let mut b1 = BasicBlockData::new(goto(&[3]));
    b1.extend([
        assign(&x, [konst(1)]),
        assign(&t, [konst(1)]),
        assign(&p, [konst(1)]),
    ]);
    blocks.push(b1);
    let mut b2 = BasicBlockData::new(goto(&[3]));
    b2.extend([assign(&x, [konst(2)]), assign(&t, [konst(2)])]);
    blocks.push(b2);
    blocks.push(BasicBlockData::new(Some(Terminator::new_kind(
        TerminatorKind::Return {
            args: smallvec![Exp::variable(x)],
        },
    ))));
    f
}

// def Loop() {
//   i = 0;
//   while (..) { i = i + 1; d = i; }
//   return i;
// }
//
// `i` is loop-carried and returned, so the header needs a phi for it. `d` is assigned in the
// body but never read, so the header gets no phi for it.
fn function_loop() -> FunctionData {
    let mut f = FunctionData {
        name: "Loop".to_string(),
        ..Default::default()
    };
    f.set_return_type(ReturnType { arity: 1 });
    let i = local(&mut f, "i");
    let d = local(&mut f, "d");
    let blocks = f.blocks.blocks_mut();
    let mut b0 = BasicBlockData::new(goto(&[1]));
    b0.extend([assign(&i, [konst(0)])]);
    blocks.push(b0);
    blocks.push(BasicBlockData::new(goto(&[2, 3])));
    let mut b2 = BasicBlockData::new(goto(&[1]));
    b2.extend([
        assign(&i, [Exp::variable(i.clone()), konst(1)]),
        assign(&d, [Exp::variable(i.clone())]),
    ]);
    blocks.push(b2);
    blocks.push(BasicBlockData::new(Some(Terminator::new_kind(
        TerminatorKind::Return {
            args: smallvec![Exp::variable(i)],
        },
    ))));
    f
}

type Placement = (BasicBlockIdx, Variable);

/// Every phi in `f`, as (block, unversioned variable).
fn phi_placements(f: &FunctionData) -> HashSet<Placement> {
    let mut out = HashSet::new();
    for (bb, data) in f.blocks.iter_enumerated() {
        for s in data.iter() {
            if let StatementKind::Phi { dest, .. } = &s.kind {
                assert!(
                    out.insert((bb, dest.variable)),
                    "two phis for {dest} in {bb:?}"
                );
            }
        }
    }
    out
}

/// The phis of `f` that some non-phi statement or terminator reaches through phi operands: the
/// phis a use can observe. Pruned SSA must place exactly these.
fn live_phi_placements(f: &FunctionData) -> HashSet<Placement> {
    let mut phis: HashMap<VariableRef, (BasicBlockIdx, Vec<VariableRef>)> = HashMap::new();
    let mut work: Vec<VariableRef> = Vec::new();
    for (bb, data) in f.blocks.iter_enumerated() {
        for s in data.iter() {
            if let StatementKind::Phi { dest, operands } = &s.kind {
                let ops = operands.iter().map(|(_, v)| v.clone()).collect();
                phis.insert(dest.clone(), (bb, ops));
            } else {
                work.extend(s.iter_src_var().cloned());
            }
        }
        work.extend(data.terminator().iter_src_var().cloned());
    }
    let mut live: HashSet<VariableRef> = HashSet::new();
    while let Some(v) = work.pop() {
        if let Some((_, ops)) = phis.get(&v)
            && live.insert(v)
        {
            work.extend(ops.iter().cloned());
        }
    }
    live.into_iter().map(|v| (phis[&v].0, v.variable)).collect()
}

fn placements_named(p: &HashSet<Placement>, f: &FunctionData, name: &str) -> usize {
    let v = local(&mut f.clone(), name).variable;
    p.iter().filter(|(_, pv)| *pv == v).count()
}

fn all_test_functions() -> Vec<FunctionData> {
    let mut fs = vec![
        function_f(),
        function_g(),
        function_g1(),
        function_diamond(),
        function_loop(),
    ];
    fs.extend(program_h().functions.iter().cloned());
    fs
}

/// Pruned SSA places exactly the phis of minimal SSA that a use observes.
#[test]
fn test_pruned_phis_are_the_live_minimal_phis() {
    for f in all_test_functions() {
        let mut minimal = f.clone();
        transform_with(&mut minimal, true, PhiMode::Minimal);
        let mut pruned = f.clone();
        transform(&mut pruned, true);
        check_ssa_func(&pruned);
        assert_eq!(
            live_phi_placements(&minimal),
            phi_placements(&pruned),
            "{}: pruned phis differ from the live minimal phis",
            f.name
        );
        assert_eq!(phi_placements(&pruned), live_phi_placements(&pruned));
    }
}

#[test]
fn test_pruned_diamond() {
    let mut f = function_diamond();
    let mut minimal = f.clone();
    transform_with(&mut minimal, true, PhiMode::Minimal);
    transform(&mut f, true);
    check_ssa_func(&f);
    let (minimal, pruned) = (phi_placements(&minimal), phi_placements(&f));
    // Minimal SSA merges `t` at the join and again at the exit, which `complete` makes a join.
    assert_eq!(
        placements_named(&minimal, &f, "t"),
        2,
        "minimal SSA merges the dead `t`"
    );
    assert_eq!(placements_named(&pruned, &f, "t"), 0, "`t` is never read");
    assert_eq!(placements_named(&pruned, &f, "x"), 1, "`x` is returned");
    let p = VariableRef::new_parameter(ParameterIdx::new(0)).variable;
    assert!(
        !pruned.iter().any(|(_, v)| *v == p),
        "`p` is rebound but never read"
    );
}

#[test]
fn test_entry_write_back() {
    // `p` is reassigned on one branch of the diamond. Whatever its type, SSA keeps the entry
    // binding `p_0 = p` that codegen writes back at the return, and nothing merges `p` at the
    // join.
    for ty in [ParameterType::SharedFields, ParameterType::Shared] {
        let mut f = function_diamond();
        f.params.parameters[ParameterIdx::new(0)] = ty;
        transform(&mut f, true);
        check_ssa_func(&f);
        let p = VariableRef::new_parameter(ParameterIdx::new(0));
        let entry_binding = StatementKind::assign(p.with_version(0), [Exp::variable(p.clone())]);
        assert!(
            f.blocks[BasicBlockIdx::START_BLOCK]
                .statements
                .iter()
                .any(|st| st.kind == entry_binding),
            "{ty}: the entry binding of `p_0`"
        );
        assert!(
            !phi_placements(&f).iter().any(|(_, v)| *v == p.variable),
            "{ty}: no phi merges `p`"
        );
    }
}

#[test]
fn test_pruned_loop() {
    let mut f = function_loop();
    let mut minimal = f.clone();
    transform_with(&mut minimal, true, PhiMode::Minimal);
    transform(&mut f, true);
    check_ssa_func(&f);
    let (minimal, pruned) = (phi_placements(&minimal), phi_placements(&f));
    let header = BasicBlockIdx::new(1);
    let i = local(&mut f.clone(), "i").variable;
    let d = local(&mut f.clone(), "d").variable;
    assert!(
        minimal.contains(&(header, d)),
        "minimal SSA merges the dead `d`"
    );
    assert!(!pruned.contains(&(header, d)), "`d` is never read");
    assert!(pruned.contains(&(header, i)), "`i` is loop-carried");
}

/// Phi placement visits variables in a fixed order, so transforming the same function twice gives
/// the same phis in the same order.
#[test]
fn test_phi_order_deterministic() {
    // def Wide() { if (..) { x0 = 1; ..; x11 = 1; } else { x0 = 2; ..; x11 = 2; } y = x0..x11; return y; }
    let wide = || {
        let mut f = FunctionData {
            name: "Wide".to_string(),
            ..Default::default()
        };
        f.set_return_type(ReturnType { arity: 1 });
        let xs: Vec<_> = (0..12).map(|i| local(&mut f, &format!("x{i}"))).collect();
        let y = local(&mut f, "y");
        let blocks = f.blocks.blocks_mut();
        blocks.push(BasicBlockData::new(goto(&[1, 2])));
        let mut b1 = BasicBlockData::new(goto(&[3]));
        b1.extend(xs.iter().map(|x| assign(x, [konst(1)])));
        blocks.push(b1);
        let mut b2 = BasicBlockData::new(goto(&[3]));
        b2.extend(xs.iter().map(|x| assign(x, [konst(2)])));
        blocks.push(b2);
        let mut b3 = BasicBlockData::new(Some(Terminator::new_kind(TerminatorKind::Return {
            args: smallvec![Exp::variable(y.clone())],
        })));
        b3.extend([assign(&y, xs.iter().map(|x| Exp::variable(x.clone())))]);
        blocks.push(b3);
        f
    };
    let transformed = || {
        let mut f = wide();
        transform(&mut f, true);
        f.to_string()
    };
    let first = transformed();
    assert!(
        first.matches("phi ").count() >= 12,
        "join block has a phi per x_i"
    );
    for _ in 0..20 {
        assert_eq!(first, transformed());
    }
}

/// Every register row a differential pass names is one of the register's rows for the passes
/// (`docs/limitations.md`), written out here since this crate cannot read the register's mirror.
#[test]
fn differential_pass_rows_are_register_rows() {
    const PASS_ROWS: &[&str] = &["mem2reg window", "mem2reg full", "copy_prop"];
    for pass in differential_passes() {
        for row in pass.rows {
            assert!(
                PASS_ROWS.contains(row),
                "{}: `{row}` is not a pass row of the register",
                pass.name
            );
        }
    }
}
