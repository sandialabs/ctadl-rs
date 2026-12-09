//! Tests of the index engine (`ctadl_index::index_engine`) that lower real programs through
//! `codegen` first. They live in this crate because `codegen` does.

use crate::codegen::{CallResolutionStrategy, codegen_program};
use crate::facts::{FlowVariable, FunctionId, IdMap, Path};
use crate::index_engine::source_info::IndexSourceInfo;
use crate::index_engine::*;
use ctadl_ir::ProgramInfo;
use ctadl_ir::cir::builder::FunctionBuilder;
use ctadl_ir::cir::call::{CallEdges, CallObject, CallStyle};
use ctadl_ir::cir::{AccessPath, Exp, FunctionData, Functions, ParameterType, Program, ReturnType};
use std::num::NonZeroUsize;

/// Lowers one C translation unit. This function and [`index_program`] are test helpers
/// that belong to the engine. `ctadl-c` has almost the same helpers, but the engine keeps
/// its own thirty lines instead of reaching into a front end's private code. The crates
/// depend on each other in the other direction, and sharing them would need a
/// dev-dependency cycle in both directions.
fn program_from_string(src: &str) -> (ctadl_ir::Program, String) {
    let (program, failed, dump) =
        ctadl_c::parse_c_program(src).expect("Failed to parse C program.");
    assert!(!failed, "Input Program failed to parse without error");
    assert!(
        !dump.contains("<no terminator>"),
        "Parsed IR contains a block with no terminator:\n{dump}"
    );
    (program, dump)
}

/// Runs SSA, then code generation. Returns the facts the taint index runs on, and the
/// source info that names their functions.
fn index_program(program: ctadl_ir::Program) -> (IndexFacts, IndexSourceInfo) {
    let mut program_info = ProgramInfo {
        program,
        ..Default::default()
    };
    program_info.program.verify().unwrap();
    ctadl_ir::ssa::transform_program(&mut program_info.program, true);
    let mut facts = IndexFacts::default();
    let mut source_info = IndexSourceInfo::default();
    codegen_program(
        program_info,
        &mut facts,
        &mut source_info,
        CallResolutionStrategy::Mixed,
        Default::default(),
        &Default::default(),
    );
    (facts, source_info)
}

/// A program that touches every part of the rules: direct calls, summaries, field-sensitive
/// flows, and enough indirect calls (function-pointer parameter, function pointer in a
/// struct field, one target reaching two critical sites) that the hybrid-inlining relations
/// and their decision sets all get rows.
const SRC: &str = r"
    struct ops { int (*f)(int); int tag; };
    int id(int p) { return p; }
    int twice(int p) { return p + p; }
    int apply(int (*f)(int), int x) { return f(x); }
    int through(struct ops *o, int x) { return o->f(x); }
    int wrap(int a, int b) {
        struct ops o;
        o.f = id;
        o.tag = a;
        int r = apply(twice, b);
        int s = through(&o, r);
        return s + apply(id, a) + o.tag;
    }";

/// Adds a deep summary to [`SRC`]'s facts, `apply: ret.#value <-* arg1`, so that the deep
/// relations have rows wherever `apply` is called.
fn with_deep_fact(facts: &mut IndexFacts, id_map: &IdMap) {
    let value = Path::parse(".#value").unwrap();
    facts.deep_summary.push((
        func_id(id_map, "apply"),
        crate::facts::Root::formal((-1i16).into()),
        value,
        crate::facts::Root::formal(1i16.into()),
        Path::EMPTY,
    ));
}

/// The two engines are one rule text under two macros, so they must agree on every
/// relation they return, and on the sizes of the internal ones they do not. Run the parallel
/// engine on more threads than the program has functions so the rules actually interleave.
/// Both runs are treated as stopped, so they must also count the same `locals` rows per
/// function.
#[test_log::test]
fn parallel_engine_matches_serial() {
    let (program, _) = program_from_string(SRC);
    let (mut facts, source_info) = index_program(program);
    with_deep_fact(&mut facts, &source_info.sites);
    let id_map = Some(&source_info.sites);

    let config = stopped_config();
    let serial = taint_index_with_config(facts.clone(), config.clone(), id_map);
    let parallel = taint_index_with_config(
        facts,
        IndexConfig {
            parallelism: Parallelism::Threads(NonZeroUsize::new(8).unwrap()),
            ..config
        },
        id_map,
    );

    // The fixture only proves anything if the hybrid machinery actually ran.
    assert!(
        serial.stats.hybrid_resolvent > 0,
        "fixture derived no resolvents"
    );
    assert!(
        serial.stats.hybrid_context_assign > 0,
        "fixture derived no context_assign rows"
    );
    assert!(
        !serial.stats.heavy_functions.is_empty(),
        "fixture has no heavy function"
    );
    assert!(
        !serial.deep_assign.is_empty(),
        "fixture derived no deep site"
    );
    assert_eq!(
        serial.stats.profile.site_source_locals_always,
        parallel.stats.profile.site_source_locals_always
    );
    assert_same_index(serial, parallel);
}

/// The LSM storage holds the same relations as the tries, so the engine must derive the
/// same index, serial or parallel. A tiny write buffer makes every index spill into several
/// runs and merge them, and so does a tiny memory budget: one byte, which leaves room for no
/// buffer at all and writes every tuple as a run of its own, and a few KiB, which leaves
/// room for a few.
/// Every run is treated as stopped, so each must count the same `locals` rows per function.
#[test_log::test]
fn lsm_storage_matches_memory() {
    let (program, _) = program_from_string(SRC);
    let (facts, source_info) = index_program(program);
    let id_map = Some(&source_info.sites);

    let config = stopped_config();
    let memory = taint_index_with_config(facts.clone(), config.clone(), id_map);
    assert!(memory.stats.profile.bytes_per_row.is_empty());
    let default_limit = lsm::ascent_provider::DEFAULT_MEMTABLE_LIMIT;
    for threads in [1, 2, 4] {
        for (memtable_limit, budget) in [
            (4, None),
            (default_limit, Some(1)),
            (default_limit, Some(4 << 10)),
        ] {
            lsm::ascent_provider::set_memtable_limit(memtable_limit);
            lsm::set_memory_budget(budget);
            let on_lsm = taint_index_with_config(
                facts.clone(),
                IndexConfig {
                    storage: Storage::Lsm,
                    parallelism: Parallelism::from_jobs(threads),
                    ..config.clone()
                },
                id_map,
            );
            lsm::ascent_provider::set_memtable_limit(default_limit);
            lsm::set_memory_budget(None);
            // A change to a column type or an index list shows up here. `alias_of_formal` is
            // read by its first two columns, whose 12 bytes pad to 16 before the third
            // column's 4.
            let bytes_per_row: Vec<_> = on_lsm
                .stats
                .profile
                .bytes_per_row
                .iter()
                .map(|(rel, &bytes)| (rel.as_str(), bytes))
                .collect();
            assert_eq!(
                bytes_per_row,
                [
                    ("actual_param", 32),
                    ("alias_of_formal", 24),
                    ("assign_like", 40),
                    ("call_target_assign_like", 32),
                    ("call_target_edge", 32),
                    ("call_target_key", 24),
                    ("locals", 32),
                    ("locals_key", 24),
                    ("locals_key_wild", 24),
                    ("prog_store", 16),
                    ("reach_vp", 16),
                ]
            );
            assert_same_index(memory.clone(), on_lsm);
        }
    }
}

/// Under a memory budget, the LSM's write buffers never hold more than the budget together,
/// on one thread or several. The budget and the buffers' peak are process-wide, so the test
/// re-runs itself as a child process that runs nothing else, and the child does the checking.
#[test]
fn lsm_budget_bounds_write_buffers() {
    const CHILD_ENV: &str = "CTADL_TEST_LSM_BUDGET_BOUNDS_WRITE_BUFFERS";
    if std::env::var_os(CHILD_ENV).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "index_engine_tests::lsm_budget_bounds_write_buffers",
                "--test-threads",
                "1",
            ])
            .env(CHILD_ENV, "1")
            .status()
            .unwrap();
        assert!(status.success(), "the child failed");
        return;
    }
    let (program, _) = program_from_string(SRC);
    let (facts, source_info) = index_program(program);
    for threads in [1, 2, 4] {
        // Unbudgeted, the buffers peak above every budget below, so each one bites.
        let mut peaks = Vec::new();
        for budget in [None, Some(4 << 10), Some(8 << 10)] {
            lsm::set_memory_budget(budget);
            lsm::reset_memory_peak();
            taint_index_with_config(
                facts.clone(),
                IndexConfig {
                    storage: Storage::Lsm,
                    parallelism: Parallelism::from_jobs(threads),
                    ..IndexConfig::default()
                },
                Some(&source_info.sites),
            );
            assert_eq!(lsm::memory_in_use(), 0, "-j {threads}: buffers left behind");
            peaks.push(lsm::memory_peak());
            if let Some(budget) = budget {
                assert!(
                    lsm::memory_peak() <= budget,
                    "-j {threads}: the buffers peaked at {} bytes, over the budget of {budget}",
                    lsm::memory_peak()
                );
            }
        }
        assert!(
            peaks[0] > 8 << 10,
            "-j {threads}: unbudgeted, the buffers peaked at only {} bytes",
            peaks[0]
        );
    }
    lsm::set_memory_budget(None);
}

/// The default configuration, with each run treated as stopped at its fixpoint and any function
/// with a row able to be heavy.
fn stopped_config() -> IndexConfig {
    IndexConfig {
        force_partial: Some(1),
        ..IndexConfig::default()
    }
}

/// Asserts two runs of the same facts derived the same index: the same sizes of the internal
/// relations, and the same rows in every returned relation, compared as multisets.
///
/// The rows are compared by their raw ids. Both runs share one process and one set of facts,
/// so an id names the same function, variable, path or string in each.
fn assert_same_index(a: IndexResult, b: IndexResult) {
    // The internal relations first: a count that differs points straight at the rule group
    // that diverged, which the output diff below would only show as a symptom.
    let (s, p) = (&a.stats, &b.stats);
    assert_eq!(s.final_locals, p.final_locals, "locals");
    assert_eq!(
        s.reached_variables, p.reached_variables,
        "reached variables"
    );
    assert_eq!(
        s.hybrid_critical_summary, p.hybrid_critical_summary,
        "critical_summary"
    );
    assert_eq!(s.hybrid_resolvent, p.hybrid_resolvent, "resolvent");
    assert_eq!(
        s.hybrid_context_assign, p.hybrid_context_assign,
        "context_assign"
    );
    assert_eq!(
        s.hybrid_context_locals, p.hybrid_context_locals,
        "context_locals"
    );
    assert_eq!(
        s.hybrid_context_summary, p.hybrid_context_summary,
        "context_summary"
    );
    assert_eq!(s.heavy_functions, p.heavy_functions, "heavy functions");
    assert_eq!(
        s.locals_total, p.locals_total,
        "locals rows counted by function"
    );
    assert_eq!(s.top_share_percent, p.top_share_percent, "top share");
    for stats in [s, p] {
        if !stats.profile.reached_fixpoint {
            assert_eq!(
                stats.locals_total,
                stats.final_locals + stats.hybrid_context_locals,
                "the count by function missed locals rows"
            );
        }
    }
    // Every engine hands `assign_like` over grouped by function, before the multiset
    // comparison below throws the order away.
    for (side, result) in [("first", &a), ("second", &b)] {
        assert!(
            result.assign_like.is_sorted_by_key(|r| r.0),
            "{side} run's assign_like is not in function order"
        );
    }
    assert_same_rows("", a, b);
}

/// Asserts `a` and `b` hold the same rows in every returned relation, as multisets, and fails
/// naming the first relation that differs, prefixed by `context`. Ids are compared raw, as in
/// [`assert_same_index`].
fn assert_same_rows(context: &str, a: IndexResult, b: IndexResult) {
    // No `..`: a relation added to `IndexResult` has to be added here too.
    let IndexResult {
        summary,
        assign_like,
        call_target_assign_like,
        resolved_call,
        const_reaches,
        intent_pair,
        paths,
        external_function,
        global_flow,
        deep_summary,
        deep_assign,
        stats: _,
    } = a;
    assert_same_relation(context, "summary", summary, b.summary);
    assert_same_relation(context, "assign_like", assign_like, b.assign_like);
    assert_same_relation(
        context,
        "call_target_assign_like",
        call_target_assign_like,
        b.call_target_assign_like,
    );
    assert_same_relation(context, "resolved_call", resolved_call, b.resolved_call);
    assert_same_relation(context, "const_reaches", const_reaches, b.const_reaches);
    assert_same_relation(context, "intent_pair", intent_pair, b.intent_pair);
    assert_same_relation(context, "paths", paths, b.paths);
    assert_same_relation(
        context,
        "external_function",
        external_function,
        b.external_function,
    );
    assert_same_relation(context, "global_flow", global_flow, b.global_flow);
    assert_same_relation(context, "deep_summary", deep_summary, b.deep_summary);
    assert_same_relation(context, "deep_assign", deep_assign, b.deep_assign);
}

/// How many differing rows a failure of [`assert_same_relation`] prints.
const DELTAS_SHOWN: usize = 8;

/// Fails if `a` and `b` differ as multisets, naming `relation` and printing the first
/// [`DELTAS_SHOWN`] rows whose counts differ, with both counts.
fn assert_same_relation<T: Ord + std::fmt::Debug>(
    context: &str,
    relation: &str,
    mut a: Vec<T>,
    mut b: Vec<T>,
) {
    a.sort();
    b.sort();
    let mut deltas = multiset_diff::multiset_diff(&a, &b, T::cmp);
    let shown: Vec<String> = deltas
        .by_ref()
        .take(DELTAS_SHOWN)
        .map(|d| format!("\n  {:?}: {} vs {}", d.row, d.count_a, d.count_b))
        .collect();
    if shown.is_empty() {
        return;
    }
    let more = deltas.count();
    let more = if more > 0 {
        format!("\n  and {more} more")
    } else {
        String::new()
    };
    panic!(
        "{context}{relation} differs ({} vs {} rows); the rows whose counts differ, with each count:{}{more}",
        a.len(),
        b.len(),
        shown.concat()
    );
}

/// A run and a copy of it missing one `const_reaches` row differ, and the failure names the
/// relation.
#[test]
#[should_panic(expected = "const_reaches")]
fn assert_same_index_reports_const_reaches() {
    let mut f = FunctionData {
        name: "consts".to_string(),
        return_type: ReturnType { arity: 1 },
        ..Default::default()
    };
    let mut fb = FunctionBuilder::new(&mut f);
    let body = fb.add_block();
    let mut b = fb.at_block(body);
    let dst = b.new_local_var("dst");
    b.create_assign(dst.clone(), vec![Exp::new_str("hello")]);
    b.create_ret(vec![dst.into()]);
    let (mut facts, source_info) = index_program(Program::new(Functions::new([f])));
    // Strings propagate only in an intent frame.
    facts
        .intent_frame
        .push((func_id(&source_info.sites, "consts"),));
    let a = taint_index_with_config(facts, IndexConfig::default(), Some(&source_info.sites));
    // Not "const_reaches": the expected panic would match it.
    assert!(!a.const_reaches.is_empty(), "fixture propagated no string");
    let mut b = a.clone();
    b.const_reaches.pop();
    assert_same_index(a, b);
}

/// The three context joins are three ways to pair the same two relations, so they must
/// agree on every relation, internal and returned. Same fixture and same checks as the
/// engine test above.
#[test_log::test]
fn context_joins_agree() {
    let (program, _) = program_from_string(SRC);
    let (facts, source_info) = index_program(program);
    let id_map = Some(&source_info.sites);
    let run = |context_join| {
        taint_index_with_config(
            facts.clone(),
            IndexConfig {
                context_join,
                ..IndexConfig::default()
            },
            id_map,
        )
    };
    let scan = run(ContextJoin::Scan);
    for other in [ContextJoin::Sets, ContextJoin::Unfold] {
        let r = run(other);
        let (s, p) = (&scan.stats, &r.stats);
        assert_eq!(s.final_locals, p.final_locals, "{other}: locals");
        assert_eq!(s.hybrid_resolvent, p.hybrid_resolvent, "{other}: resolvent");
        assert_eq!(
            s.hybrid_context_assign, p.hybrid_context_assign,
            "{other}: context_assign"
        );
        assert_eq!(
            s.hybrid_context_locals, p.hybrid_context_locals,
            "{other}: context_locals"
        );
        assert_eq!(
            s.hybrid_context_summary, p.hybrid_context_summary,
            "{other}: context_summary"
        );
        assert!(
            s.hybrid_context_assign > 0,
            "fixture derived no context_assign rows"
        );
        assert_same_rows(&format!("{other}: "), scan.clone(), r);
    }
}

/// Offsets: arrays in a struct and pointer arithmetic, so paths end in offsets and the wild
/// splits, the trailing-offset splits and the offset adjustments of the candidate test all run.
const SRC_OFFSETS: &str = r"
    struct buf { int len; int data[4]; struct buf *next; };
    int get(struct buf *b, int i) { return b->data[1] + b->data[i]; }
    void put(struct buf *b, int v) { b->data[2] = v; b->next->data[1] = v; }
    int walk(struct buf *b, int v) {
        int *p = &b->data[0];
        p[3] = v;
        put(b, v);
        struct buf *c = b + 1;
        put(c, get(b, v));
        return get(c, 2) + *(p + 1);
    }";

/// A call target that crosses copies of the aggregates that hold it, so the call-target rules
/// test candidates that are not paths of the program.
const SRC_NESTED_TARGET: &str = r"
    struct ops { int (*f)(int); int tag; };
    struct box { struct ops o; struct ops *p; struct box *up; };
    int id(int x) { return x; }
    int call(struct box *b, int x) { return b->o.f(x) + b->p->f(x) + b->up->o.f(x); }
    int run(int x) {
        struct box b, c;
        b.o.f = id;
        c.o = b.o;
        c.p = &b.o;
        c.up = &b;
        b.up = &c;
        return call(&c, x) + call(&b, x);
    }";

/// Copies of every kind the SSA lowering makes: a chain of plain copies, loops whose phis
/// copy each other (entered by one value and by two), a call target copied before the call
/// through it, and a string copied before it is passed on.
const SRC_COPIES: &str = r#"
    struct ops { int (*f)(int); };
    int id(int x) { return x; }
    int first(char *p) { return p[0]; }
    int copies(int a, int n) {
        int x = a; int y = x; int z = y;
        for (int i = 0; i < n; i++) { int t = x; x = z; z = t; }
        int w = a;
        for (int j = 0; j < n; j++) { int t = w; w = t; }
        int p = a; int q = n;
        for (int k = 0; k < n; k++) { int t = p; p = q; q = t; }
        struct ops o; o.f = id;
        int (*g)(int) = o.f;
        int (*h)(int) = g;
        char *s = "hello"; char *u = s;
        return h(x) + z + w + p + q + first(u);
    }"#;

/// Collapsing copy cycles before the fixpoint derives the same index as running the fixpoint
/// on every copy.
#[test_log::test]
fn copy_cycles_preserve_the_index() {
    for src in [SRC, SRC_OFFSETS, SRC_NESTED_TARGET, SRC_COPIES] {
        let (program, _) = program_from_string(src);
        let (mut facts, source_info) = index_program(program);
        // Every function an intent frame, so strings propagate.
        let mut frames: Vec<_> = facts.formal_param.iter().map(|(f, _, _)| (*f,)).collect();
        frames.sort();
        frames.dedup();
        facts.intent_frame = frames;
        let id_map = Some(&source_info.sites);
        let run = |copy_cycles| {
            taint_index_with_config(
                facts.clone(),
                IndexConfig {
                    copy_cycles,
                    ..IndexConfig::default()
                },
                id_map,
            )
        };
        let (on, off) = (run(true), run(false));
        assert_eq!(off.stats.copy_cycle_members, 0);
        if src == SRC_COPIES {
            assert!(
                on.stats.copy_cycle_members > 0,
                "fixture collapsed no cycle"
            );
            assert!(!on.const_reaches.is_empty(), "fixture propagated no string");
            assert!(!on.resolved_call.is_empty(), "fixture resolved no call");
        }
        assert_same_rows("copy_cycles: ", on, off);
    }
}

/// The fixpoint interns no `Path`, `Str`, `CallTargetObject` or `CallDispatchKey`, on every
/// engine. The interners are process-wide and the other tests in this binary intern into them
/// from other threads, so the test re-runs itself as a child process that runs nothing else,
/// and the child does the checking.
#[test]
fn fixpoint_interns_nothing() {
    const CHILD_ENV: &str = "CTADL_TEST_FIXPOINT_INTERNS_NOTHING";
    if std::env::var_os(CHILD_ENV).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "index_engine_tests::fixpoint_interns_nothing",
                "--test-threads",
                "1",
            ])
            .env(CHILD_ENV, "1")
            .status()
            .unwrap();
        assert!(status.success(), "the child failed");
        return;
    }
    for src in [SRC, SRC_OFFSETS, SRC_NESTED_TARGET] {
        let (program, _) = program_from_string(src);
        let (mut facts, source_info) = index_program(program);
        if src == SRC {
            with_deep_fact(&mut facts, &source_info.sites);
        }
        for config in every_engine() {
            let what = format!("{:?} {:?}", config.parallelism, config.storage);
            let result = taint_index_with_config(facts.clone(), config, Some(&source_info.sites));
            let profile = &result.stats.profile;
            assert!(profile.reached_fixpoint, "{what}");
            assert!(
                result.stats.heavy_functions.is_empty(),
                "{what}: a fixpoint run scanned"
            );
            assert_eq!(profile.split_misses, 0, "{what}: split misses");
            let interned = &profile.memory.fixpoint_interned;
            assert_eq!(
                interned.keys().copied().collect::<Vec<_>>(),
                ["CallDispatchKey", "CallTargetObject", "Path", "Str"],
                "{what}"
            );
            assert!(
                interned.values().all(|&n| n == 0),
                "{what}: the fixpoint interned {interned:?}"
            );
        }
    }
}

/// The default configuration on each engine: in memory serial and on eight threads, and LSM
/// storage serial and on two and four threads.
fn every_engine() -> [IndexConfig; 5] {
    let threads = |n| Parallelism::Threads(NonZeroUsize::new(n).unwrap());
    [
        IndexConfig::default(),
        IndexConfig {
            parallelism: threads(8),
            ..IndexConfig::default()
        },
        IndexConfig {
            storage: Storage::Lsm,
            ..IndexConfig::default()
        },
        IndexConfig {
            storage: Storage::Lsm,
            parallelism: threads(2),
            ..IndexConfig::default()
        },
        IndexConfig {
            storage: Storage::Lsm,
            parallelism: threads(4),
            ..IndexConfig::default()
        },
    ]
}

/// A memory limit stops every engine. A one-byte limit stops each run at its first check, so
/// every engine keeps the same rows as the serial one; a limit no run reaches changes nothing.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test_log::test]
fn a_memory_limit_stops_every_engine() {
    let (program, _) = program_from_string(SRC);
    let (facts, source_info) = index_program(program);
    let run = |config: &IndexConfig, index_memory_limit| {
        taint_index_with_config(
            facts.clone(),
            IndexConfig {
                index_memory_limit,
                ..config.clone()
            },
            Some(&source_info.sites),
        )
    };
    let serial = IndexConfig::default();
    for config in every_engine() {
        let what = format!("{:?} {:?}", config.parallelism, config.storage);
        let stopped = run(&config, Some(1));
        let profile = &stopped.stats.profile;
        assert!(!profile.reached_fixpoint, "{what}");
        assert_eq!(
            profile.stop_reason,
            Some(stop::StopReason::MemoryLimit),
            "{what}"
        );
        assert_eq!(profile.memory_limit_bytes, Some(1), "{what}");
        assert!(profile.stop_footprint_bytes >= Some(1), "{what}");
        assert_same_index(run(&serial, Some(1)), stopped);

        let unreached = run(&config, Some(u64::MAX));
        let profile = &unreached.stats.profile;
        assert!(profile.reached_fixpoint, "{what}");
        assert_eq!(profile.stop_reason, None, "{what}");
        assert_eq!(profile.stop_footprint_bytes, None, "{what}");
        assert_same_index(run(&config, None), unreached);
    }
}

/// A program with a deep fact, dumped by the serial and the parallel engines, gives the same
/// sorted dump of every relation: sites print by their key, not by the ids each engine
/// numbered them with. A dump goes to the directory an environment variable names, so the test
/// re-runs itself once per engine as a child process that runs nothing else.
#[test]
fn dumps_agree_across_engines() {
    const CHILD_ENV: &str = "CTADL_TEST_DUMPS_AGREE_ENGINE";
    if let Some(engine) = std::env::var_os(CHILD_ENV) {
        let (program, _) = program_from_string(SRC);
        let (mut facts, source_info) = index_program(program);
        with_deep_fact(&mut facts, &source_info.sites);
        let config = if engine == "parallel" {
            IndexConfig {
                parallelism: Parallelism::Threads(NonZeroUsize::new(8).unwrap()),
                ..IndexConfig::default()
            }
        } else {
            IndexConfig::default()
        };
        let result = taint_index_with_config(facts, config, Some(&source_info.sites));
        assert!(
            !result.deep_assign.is_empty(),
            "fixture derived no deep site"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let dump = |engine: &str| {
        let out = dir.path().join(engine);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "index_engine_tests::dumps_agree_across_engines",
                "--test-threads",
                "1",
            ])
            .env(CHILD_ENV, engine)
            .env(crate::index_engine::dump::DUMP_ENV, &out)
            .status()
            .unwrap();
        assert!(status.success(), "the {engine} child failed");
        let mut files: Vec<(String, Vec<String>)> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| {
                let path = e.unwrap().path();
                let mut lines: Vec<String> = std::fs::read_to_string(&path)
                    .unwrap()
                    .lines()
                    .map(str::to_string)
                    .collect();
                lines.sort();
                (
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    lines,
                )
            })
            .collect();
        files.sort();
        files
    };
    let (serial, parallel) = (dump("serial"), dump("parallel"));
    let names = |d: &[(String, Vec<String>)]| d.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
    assert_eq!(names(&serial), names(&parallel));
    let site_rows = serial
        .iter()
        .find(|(n, _)| n == "site_out.tsv")
        .map(|(_, rows)| rows.clone())
        .unwrap_or_default();
    assert!(
        !site_rows.is_empty() && site_rows.iter().all(|r| r.contains("site<")),
        "site_out prints its sites by key: {site_rows:?}"
    );
    for ((name, a), (_, b)) in serial.iter().zip(&parallel) {
        assert_eq!(a, b, "{name}");
    }
}

/// The id codegen gave `name`. An exact lookup rather than a search: these programs are
/// built here, so the name in the fixture is the name in the id map.
fn func_id(id_map: &IdMap, name: &str) -> FunctionId {
    id_map
        .get_function_id(crate::facts::Function(name.into()))
        .unwrap_or_else(|| panic!("no function named {name:?}"))
}

/// `fn <name>(p) { return p; }`, or `{ return 7; }` when `pass_through` is false.
///
/// The constant-returning form is the whole point of the empty-summary fixture below: a
/// formal that reaches no out-formal derives no `summary` row, so the call site that
/// resolves to it instantiates nothing.
fn leaf(name: &str, pass_through: bool) -> FunctionData {
    let mut f = FunctionData {
        name: name.to_string(),
        return_type: ReturnType { arity: 1 },
        ..Default::default()
    };
    let mut fb = FunctionBuilder::new(&mut f);
    let p = fb.add_param(ParameterType::SharedFields);
    let body = fb.add_block();
    let mut b = fb.at_block(body);
    let ret: Exp = if pass_through {
        b.new_param_var(p).into()
    } else {
        b.new_int_exp(7)
    };
    b.create_ret(vec![ret]);
    f
}

/// `fn <name>(x) { fp = <target>; return fp(x); }`.
///
/// The target is established in the calling function itself, which is the arm the
/// local-dispatch bypass covers. The `ObjectRef` operand is what codegen turns into the
/// `call_target_assign` row that resolution follows to the call site; the `FuncPtrCall`
/// is what it turns into the `callee_info` row naming the site.
fn calls_stored_target(name: &str, target: &str) -> FunctionData {
    let mut f = FunctionData {
        name: name.to_string(),
        return_type: ReturnType { arity: 1 },
        ..Default::default()
    };
    let mut fb = FunctionBuilder::new(&mut f);
    let x = fb.add_param(ParameterType::SharedFields);
    let body = fb.add_block();
    let mut b = fb.at_block(body);
    let (fp, r, x) = (
        b.new_local_var("fp"),
        b.new_local_var("r"),
        b.new_param_var(x),
    );
    b.create_assign(
        fp.clone(),
        vec![Exp::ObjectRef(CallObject::FunctionPtr(target.into()))],
    );
    b.create_call(
        CallStyle::FuncPtrCall {
            callee: AccessPath::from(fp),
            signature: None,
        },
        vec![r.clone()],
        vec![x.into()],
    );
    b.create_ret(vec![r.into()]);
    f
}

/// `fn <name>(f, x) { return f(x); }`.
///
/// Nothing here establishes the target: it has to arrive from a caller, which is the arm
/// the resolvent path covers. On its own this function is also the unresolvable fixture,
/// since a site whose formal nothing reaches resolves to nothing.
fn calls_formal_target(name: &str) -> FunctionData {
    let mut f = FunctionData {
        name: name.to_string(),
        return_type: ReturnType { arity: 1 },
        ..Default::default()
    };
    let mut fb = FunctionBuilder::new(&mut f);
    let callee = fb.add_param(ParameterType::SharedFields);
    let x = fb.add_param(ParameterType::SharedFields);
    let body = fb.add_block();
    let mut b = fb.at_block(body);
    let (r, callee, x) = (
        b.new_local_var("r"),
        b.new_param_var(callee),
        b.new_param_var(x),
    );
    b.create_call(
        CallStyle::FuncPtrCall {
            callee: AccessPath::from(callee),
            signature: None,
        },
        vec![r.clone()],
        vec![x.into()],
    );
    b.create_ret(vec![r.into()]);
    f
}

/// `fn <name>(a) { return <callee>(<target>, a); }`: hands `target` to `callee`'s
/// function-pointer formal, which is what seeds the resolvent the formal arm needs.
fn passes_target(name: &str, callee: &str, target: &str) -> FunctionData {
    let mut f = FunctionData {
        name: name.to_string(),
        return_type: ReturnType { arity: 1 },
        ..Default::default()
    };
    let mut fb = FunctionBuilder::new(&mut f);
    let a = fb.add_param(ParameterType::SharedFields);
    let body = fb.add_block();
    let mut b = fb.at_block(body);
    let (r, a) = (b.new_local_var("r"), b.new_param_var(a));
    b.create_call(
        CallStyle::DirectCall {
            call_edges: CallEdges::Explicit(ctadl_ir::thin_vec![callee.to_string()]),
        },
        vec![r.clone()],
        vec![
            Exp::ObjectRef(CallObject::FunctionPtr(target.into())),
            a.into(),
        ],
    );
    b.create_ret(vec![r.into()]);
    f
}

/// Runs the index over an explicitly built program and hands back the result beside the
/// id map, which is what the `resolved_call` assertions need in order to name a callee.
fn index_functions(
    functions: impl IntoIterator<Item = FunctionData>,
) -> (IndexResult, IndexSourceInfo) {
    let program = Program::new(Functions::new(functions));
    let (facts, source_info) = index_program(program);
    let result = taint_index_with_config(facts, IndexConfig::default(), Some(&source_info.sites));
    (result, source_info)
}

/// `fn thrower(x) -> (normal, exception) { return ((), x); }` and
/// `fn catcher(a) { r, e = thrower(a); return (e, ()); }`: a value thrown out of a callee
/// reaches the caller's exception slot, and from there anything the caller does with it.
/// Java and CIL functions return arity 2, and the second slot is a formal like the first,
/// with a `formal_param` row of its own.
#[test]
fn exceptional_return_is_summarized() {
    let mut thrower = FunctionData {
        name: "thrower".to_string(),
        return_type: ReturnType { arity: 2 },
        ..Default::default()
    };
    {
        let mut fb = FunctionBuilder::new(&mut thrower);
        let x = fb.add_param(ParameterType::SharedFields);
        let body = fb.add_block();
        let mut b = fb.at_block(body);
        let x = b.new_param_var(x);
        b.create_ret(vec![Exp::new_bytes(Vec::new()), x.into()]);
    }
    let mut catcher = FunctionData {
        name: "catcher".to_string(),
        return_type: ReturnType { arity: 2 },
        ..Default::default()
    };
    {
        let mut fb = FunctionBuilder::new(&mut catcher);
        let a = fb.add_param(ParameterType::SharedFields);
        let body = fb.add_block();
        let mut b = fb.at_block(body);
        let (r, e, a) = (
            b.new_local_var("r"),
            b.new_local_var("e"),
            b.new_param_var(a),
        );
        b.create_call(
            CallStyle::DirectCall {
                call_edges: CallEdges::Explicit(ctadl_ir::thin_vec!["thrower".to_string()]),
            },
            vec![r, e.clone()],
            vec![a.into()],
        );
        b.create_ret(vec![e.into(), Exp::new_bytes(Vec::new())]);
    }
    let (result, si) = index_functions([thrower, catcher]);
    let (thrower, catcher) = (func_id(&si.sites, "thrower"), func_id(&si.sites, "catcher"));
    let has = |f: FunctionId, dst: i16, src: i16| {
        result.summary.iter().any(|(sf, d, dp, s, sp)| {
            *sf == f
                && d.as_formal().map(|i| *i) == Some(dst)
                && dp.is_empty()
                && s.as_formal().map(|i| *i) == Some(src)
                && sp.is_empty()
        })
    };
    assert!(has(thrower, -2, 0), "summary = {:?}", result.summary);
    assert!(has(catcher, -1, 0), "summary = {:?}", result.summary);
}

/// A site is resolved by either of two rules -- a target stored in the calling function,
/// or one arriving through a formal -- and `resolved_call` has an arm for each. One arm
/// alone would silently drop half the call graph.
#[test_log::test]
fn resolved_call_covers_both_dispatch_arms() {
    let (result, si) = index_functions([
        leaf("id", true),
        calls_stored_target("local_arm", "id"),
        calls_formal_target("formal_arm"),
        passes_target("drive", "formal_arm", "id"),
    ]);
    let id_map = &si.sites;
    let (id, local_arm, formal_arm) = (
        func_id(id_map, "id"),
        func_id(id_map, "local_arm"),
        func_id(id_map, "formal_arm"),
    );

    let resolved: Vec<(FunctionId, FunctionId)> = result
        .resolved_call
        .iter()
        .map(|(caller, _, target)| (*caller, *target))
        .collect();
    assert!(
        resolved.contains(&(local_arm, id)),
        "the locally stored target did not resolve; resolved_call = {:?}",
        result.resolved_call
    );
    assert!(
        resolved.contains(&(formal_arm, id)),
        "the target passed through a formal did not resolve; resolved_call = {:?}",
        result.resolved_call
    );
}

/// Only `Acct` defines `get`, so `callee_resolvents` names `Acct` and nothing names `Plain`.
const TWO_CLASSES_LUA: &str = r#"
local Acct = {}
Acct.__index = Acct
function Acct:get() return self end
local Plain = {}
Plain.__index = Plain
local function read(o) return o:get() end
read(setmetatable({}, Acct))
read(setmetatable({}, Plain))
"#;

/// A target no `callee_resolvents` row names is not propagated, and dropping it loses no
/// resolution: `Plain`'s tag goes nowhere, and `Acct`'s call still resolves.
#[test_log::test]
fn class_tags_nothing_resolves_are_not_propagated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.lua");
    std::fs::write(&path, TWO_CLASSES_LUA).unwrap();
    let mut info = ctadl_lua::import_lua(&path).unwrap();
    ctadl_ir::ssa::transform_program(&mut info.program, true);
    let (mut facts, mut si) = (IndexFacts::default(), IndexSourceInfo::default());
    codegen_program(
        info,
        &mut facts,
        &mut si,
        CallResolutionStrategy::Mixed,
        Default::default(),
        &Default::default(),
    );

    let named: std::collections::BTreeSet<_> =
        facts.callee_resolvents.iter().map(|r| r.0).collect();
    let unnamed = |o: &crate::facts::CallTargetObject| !named.contains(o);
    assert!(
        facts.call_target_assign.iter().any(|r| unnamed(&r.2)),
        "`Plain` must be tagged"
    );

    let result = taint_index_with_config(facts, IndexConfig::default(), Some(&si.sites));
    let (read, get) = (
        func_id(&si.sites, "m.read"),
        func_id(&si.sites, "m.Acct.get"),
    );
    assert!(
        result
            .resolved_call
            .iter()
            .any(|r| (r.0, r.2) == (read, get)),
        "`o:get()` resolves"
    );
    let wasted: Vec<_> = result
        .call_target_assign_like
        .iter()
        .filter(|r| unnamed(&r.3))
        .map(|(f, v, p, o)| format!("{}: {v:?}{p} {o}", func_name(Some(&si.sites), *f)))
        .collect();
    assert!(
        wasted.is_empty(),
        "unresolvable tags propagated: {wasted:#?}"
    );
}

/// `Leaky` overrides `get`, but only `Base` and `Inherits` are allocated, so `o:get()` runs
/// `Base.get` and nothing else.
const OVERRIDDEN_LUA: &str = r#"
local Base = {}
Base.__index = Base
function Base:get() return self end
local Leaky = setmetatable({}, { __index = Base })
Leaky.__index = Leaky
function Leaky:get() return self end
local Inherits = setmetatable({}, { __index = Base })
Inherits.__index = Inherits
local function read(o) return o:get() end
read(setmetatable({}, Base))
read(setmetatable({}, Inherits))
"#;

/// A receiver allocated as a class resolves to the method that class runs: its own, or the one
/// it inherits, never a subclass's override.
#[test_log::test]
fn an_allocated_class_resolves_to_its_own_method() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.lua");
    std::fs::write(&path, OVERRIDDEN_LUA).unwrap();
    let mut info = ctadl_lua::import_lua(&path).unwrap();
    ctadl_ir::ssa::transform_program(&mut info.program, true);
    let (mut facts, mut si) = (IndexFacts::default(), IndexSourceInfo::default());
    codegen_program(
        info,
        &mut facts,
        &mut si,
        CallResolutionStrategy::Hi,
        Default::default(),
        &Default::default(),
    );
    let result = taint_index_with_config(facts, IndexConfig::default(), Some(&si.sites));
    let read = func_id(&si.sites, "m.read");
    let targets: std::collections::BTreeSet<_> = result
        .resolved_call
        .iter()
        .filter(|r| r.0 == read)
        .map(|r| func_name(Some(&si.sites), r.2).to_string())
        .collect();
    assert_eq!(
        targets,
        ["m.Base.get".to_string()].into(),
        "`o:get()` resolves"
    );
}

// ---------------------------------------------------------------------------------------------
// Globals (G2, G5, G6 of `docs/ir.md`). A C global
// `g` is the global `$g`, whose storage is `$g.deref`.
// ---------------------------------------------------------------------------------------------

mod globals {
    use super::*;
    use crate::facts::{GLOBAL_FRAME, GlobalId, Root};

    fn index_c(src: &str) -> (IndexFacts, IndexSourceInfo, IndexResult) {
        let (facts, source_info) = index_program(program_from_string(src).0);
        let result = taint_index(facts.clone());
        (facts, source_info, result)
    }

    fn deref() -> Path {
        Path::parse(".deref").unwrap()
    }

    fn global(name: &str) -> GlobalId {
        GlobalId::new(name)
    }

    /// The call sites of `f` that the index resolved, whatever the target.
    fn resolved_in(result: &IndexResult, f: FunctionId) -> Vec<FunctionId> {
        result
            .resolved_call
            .iter()
            .filter(|(caller, ..)| *caller == f)
            .map(|(.., target)| *target)
            .collect()
    }

    /// A flow between two global paths is no function's summary row, however many
    /// functions call the one that makes it; it is an edge of the global frame, and is in
    /// `global_flow`.
    #[test]
    fn a_flow_between_two_globals_is_a_frame_edge_not_a_summary() {
        let (_, si, result) = index_c(
            r"
            int a; int b;
            void copy(void) { b = a; }
            void c1(void) { copy(); }
            void c2(void) { c1(); copy(); }",
        );
        assert!(
            !result
                .summary
                .iter()
                .any(|(_, d, _, s, _)| d.is_global() && s.is_global()),
            "no summary row has two global roots: {:#?}",
            result.summary
        );
        let edge = (global("b"), deref(), global("a"), deref());
        assert_eq!(result.global_flow, vec![edge], "{:#?}", result.global_flow);
        assert!(result.assign_like.contains(&(
            GLOBAL_FRAME,
            FlowVariable::global(edge.0),
            edge.1,
            FlowVariable::global(edge.2),
            edge.3
        )));
        // And nothing is passed for a global at a call (G5): no function has a summary at all.
        for f in ["copy", "c1", "c2"] {
            let f = func_id(&si.sites, f);
            assert!(
                result.summary.iter().all(|r| r.0 != f),
                "{:#?}",
                result.summary
            );
        }
    }

    /// A flow from a formal into a global, and from a global to the return, is a
    /// summary row rooted at the global, and a caller passing its own formal inherits the
    /// first.
    #[test]
    fn a_flow_between_a_formal_and_a_global_is_a_summary_rooted_at_the_global() {
        let (_, si, result) = index_c(
            r"
            int g;
            void put(int x) { g = x; }
            int get(void) { return g; }
            void outer(int y) { put(y); }",
        );
        let g = Root::global(global("g"));
        let (put, get, outer) = (
            func_id(&si.sites, "put"),
            func_id(&si.sites, "get"),
            func_id(&si.sites, "outer"),
        );
        let s = &result.summary;
        assert!(
            s.contains(&(put, g, deref(), 0i16.into(), Path::empty())),
            "{s:#?}"
        );
        assert!(
            s.contains(&(get, (-1i16).into(), Path::empty(), g, deref())),
            "{s:#?}"
        );
        assert!(
            s.contains(&(outer, g, deref(), 0i16.into(), Path::empty())),
            "{s:#?}"
        );
    }

    /// G6: a call target stored at a global path in one function resolves an indirect call
    /// through that path in a function no one calls, unconditionally; and the same when the
    /// target crosses a program-level edge first.
    #[test]
    fn a_target_stored_to_a_global_resolves_a_call_in_a_function_with_no_caller() {
        let (_, si, result) = index_c(
            r"
            void target(int x) {}
            void (*g)(int);
            void (*h)(int);
            void install(void) { g = target; }
            void move(void) { h = g; }
            void fire_g(int x) { g(x); }
            void fire_h(int x) { h(x); }",
        );
        let target = func_id(&si.sites, "target");
        for fire in ["fire_g", "fire_h"] {
            assert_eq!(
                resolved_in(&result, func_id(&si.sites, fire)),
                vec![target],
                "{fire}: {:#?}",
                result.resolved_call
            );
        }
    }

    /// Labels come down by the paths a function reads. A function that reads
    /// `$t.deref.a` gets the label stored there; one that reads only `$t.deref.b` gets nothing;
    /// one that reads the whole cell gets the label at its extension and resolves a call
    /// through a copy of it.
    #[test]
    fn labels_come_down_at_the_paths_a_function_reads() {
        let (_, si, result) = index_c(
            r"
            void target(int x) {}
            struct T { void (*a)(int); void (*b)(int); };
            struct T t;
            void install(void) { t.a = target; }
            void fire_a(int x) { t.a(x); }
            void fire_b(int x) { t.b(x); }
            void fire_copy(int x) { struct T l = t; l.a(x); }",
        );
        let target = func_id(&si.sites, "target");
        let fire_b = func_id(&si.sites, "fire_b");
        assert_eq!(
            resolved_in(&result, func_id(&si.sites, "fire_a")),
            vec![target]
        );
        assert_eq!(resolved_in(&result, fire_b), vec![]);
        assert!(
            result
                .call_target_assign_like
                .iter()
                .all(|(f, ..)| *f != fire_b),
            "a function that reads only `$t.deref.b` holds no label: {:#?}",
            result.call_target_assign_like
        );
        assert_eq!(
            resolved_in(&result, func_id(&si.sites, "fire_copy")),
            vec![target],
            "{:#?}",
            result.call_target_assign_like
        );
    }

    /// A flow between two globals that holds only under a decision is a conditional
    /// summary row of the function that makes it, applied by rule 3.2 at the caller whose call
    /// establishes the decision, where it becomes a frame edge. Without that caller there is no
    /// frame edge.
    #[test]
    fn a_conditional_flow_between_globals_lands_in_the_frame_at_its_establishing_caller() {
        let lib = r"
            int a; int b;
            void set(int *dst, int v) { *dst = v; }
            void run(void (*f)(int *, int)) { f(&b, a); }";
        let edge = (global("b"), deref(), global("a"), deref());

        let (_, _, alone) = index_c(lib);
        assert!(
            !alone.global_flow.contains(&edge),
            "{:#?}",
            alone.global_flow
        );

        let (_, _, called) = index_c(&format!("{lib}\nvoid main1(void) {{ run(set); }}"));
        assert!(
            called.global_flow.contains(&edge),
            "{:#?}",
            called.global_flow
        );
        assert!(
            !called
                .summary
                .iter()
                .any(|(_, d, _, s, _)| d.is_global() && s.is_global()),
            "{:#?}",
            called.summary
        );
    }

    /// A store through a whole copy of a global, `l = &g; l->f = v`, reaches the global's
    /// path, as a store through a copy of a formal does.
    #[test]
    fn a_store_through_a_copy_of_a_global_reaches_the_global() {
        let (_, si, result) = index_c(
            r"
            struct S { int f; };
            struct S g;
            void f(int v) { struct S *l = &g; l->f = v; }",
        );
        let f = func_id(&si.sites, "f");
        let gf = Path::parse(".deref.f").unwrap();
        assert!(
            result.summary.contains(&(
                f,
                Root::global(global("g")),
                gf,
                0i16.into(),
                Path::empty()
            )),
            "{:#?}",
            result.summary
        );
    }

    /// G3: two imports that declare one name declare one global, the same vertex in both,
    /// with a `globals` row per import; a name only one declares is its alone.
    #[test]
    fn two_imports_declaring_one_name_share_one_global() {
        let mut facts = IndexFacts::default();
        let mut si = IndexSourceInfo::default();
        for (name, src) in [
            (
                "one",
                "int shared; int mine; void put(int x) { shared = x; mine = x; }",
            ),
            ("two", "int shared; int get(void) { return shared; }"),
        ] {
            si.begin_import(name);
            let mut program_info = ProgramInfo {
                program: program_from_string(src).0,
                ..Default::default()
            };
            ctadl_ir::ssa::transform_program(&mut program_info.program, true);
            codegen_program(
                program_info,
                &mut facts,
                &mut si,
                CallResolutionStrategy::Mixed,
                Default::default(),
                &Default::default(),
            );
        }
        let mut rows: Vec<_> = facts
            .globals
            .iter()
            .map(|(g, i, _)| {
                (
                    g.name().to_string(),
                    si.import_name(*i).unwrap().to_string(),
                )
            })
            .collect();
        rows.sort();
        let row = |g: &str, i: &str| (g.to_string(), i.to_string());
        assert_eq!(
            rows,
            vec![
                row("mine", "one"),
                row("shared", "one"),
                row("shared", "two")
            ]
        );
        let (per_import, shared) = facts.global_declarations();
        assert_eq!(per_import.values().copied().collect::<Vec<_>>(), vec![2, 1]);
        assert_eq!(shared.len(), 1);
        assert_eq!(shared[0].0, global("shared"));

        // The flow in through one import's function and out through the other's is one
        // global's: `put`'s row and `get`'s row name the same root.
        let result = taint_index(facts);
        let g = Root::global(global("shared"));
        let put = func_id(&si.sites, "put");
        let get = func_id(&si.sites, "get");
        assert!(
            result
                .summary
                .contains(&(put, g, deref(), 0i16.into(), Path::empty()))
        );
        assert!(
            result
                .summary
                .contains(&(get, (-1i16).into(), Path::empty(), g, deref()))
        );
    }

    /// A library indexed alone contributes its summaries and its program-level flows to a
    /// consumer, by name: a flow in through one library function, held in a library global,
    /// moved to another by a third, and out through a fourth, is found in the consumer.
    #[test]
    fn a_summary_projects_global_flows_cross_into_its_consumer() {
        let (_, lib_si, lib) = index_c(
            r"
            int g; int h;
            void put(int x) { g = x; }
            void mv(void) { h = g; }
            int get(void) { return h; }",
        );
        assert_eq!(
            lib.global_flow,
            vec![(global("h"), deref(), global("g"), deref())]
        );

        let (mut facts, si) = index_program(
            program_from_string(
                r"
                void put(int);
                int get(void);
                int main1(int x) { put(x); return get(); }",
            )
            .0,
        );
        for (f, d, dp, s, sp) in &lib.summary {
            let name = lib_si.sites.get_function(*f).unwrap().clone();
            if let Some(f) = si.sites.get_function_id(name) {
                facts.summary.push((f, *d, *dp, *s, *sp));
            }
        }
        facts.global_flow = lib.global_flow.clone();
        let result = taint_index(facts.clone());
        let main1 = func_id(&si.sites, "main1");
        let endpoint = |var: FlowVariable, direction| crate::query_engine::QueryEndpoint {
            infunc: main1,
            vertex: crate::facts::FlowVertex::new(var, Path::empty()),
            labels: vec![crate::facts::Label("L".into())],
            direction,
            call_site: None,
            saturating: false,
        };
        let query = crate::query_engine::QueryFacts {
            formal_param: facts.formal_param,
            actual_param: facts.actual_param,
            call: facts.call,
            bodiless: Vec::new(),
            assign: result.assign_like,
            deep_assign: result.deep_assign,
            paths: result.paths,
            query: Default::default(),
            wildcard_sinks: Vec::new(),
            sanitizers: Vec::new(),
            endpoints: vec![
                (endpoint(
                    FlowVariable::formal_index(0i16.into()),
                    crate::facts::TaintDirection::Forward,
                ),),
                (endpoint(
                    FlowVariable::formal_index((-1i16).into()),
                    crate::facts::TaintDirection::Backward,
                ),),
            ],
        };
        let found = crate::query_engine::taint_analysis(query, Some(&si.sites));
        assert!(
            found
                .taint_edge
                .iter()
                .any(|e| e.0 == crate::facts::FlowEdge::Global),
            "the flow goes through the frame: {:#?}",
            found.taint_edge
        );
        assert!(
            found.taint.iter().any(|r| r.0 == main1
                && r.2 == FlowVariable::formal_index((-1i16).into())
                && r.4.direction == crate::facts::TaintDirection::Forward),
            "the return of `main1` is reached from its parameter"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Deep reads: deep sites, made at calls from hand-pushed deep summaries, and their site roots.
// ---------------------------------------------------------------------------------------------

mod deep {
    use super::*;
    use crate::facts::{InsnId, Root};

    fn ret() -> Root {
        Root::formal((-1i16).into())
    }

    fn arg(i: i16) -> Root {
        Root::formal(i.into())
    }

    fn path(s: &str) -> Path {
        if s.is_empty() {
            Path::EMPTY
        } else {
            Path::parse(s).unwrap()
        }
    }

    /// A deep summary of the function named first: `dst.p1 <-* src.p2`.
    type Deep<'a> = (&'a str, Root, &'a str, Root, &'a str);

    /// Lowers `src` and adds the deep summaries `deep`.
    fn lower(src: &str, deep: &[Deep<'_>]) -> (IndexFacts, IndexSourceInfo) {
        let (mut facts, si) = index_program(program_from_string(src).0);
        for (f, dst, p1, s, p2) in deep {
            facts
                .deep_summary
                .push((func_id(&si.sites, f), *dst, path(p1), *s, path(p2)));
        }
        (facts, si)
    }

    /// The serial, parallel and LSM engines.
    fn engines() -> [IndexConfig; 3] {
        [
            IndexConfig::default(),
            IndexConfig {
                parallelism: Parallelism::Threads(NonZeroUsize::new(8).unwrap()),
                ..IndexConfig::default()
            },
            IndexConfig {
                storage: Storage::Lsm,
                ..IndexConfig::default()
            },
        ]
    }

    /// The profile's counts of rows with a site source.
    fn site_counts(r: &IndexResult) -> (Option<usize>, Option<usize>, Option<usize>) {
        let p = &r.stats.profile;
        (
            p.site_source_locals_always,
            p.site_source_locals_conditional,
            p.max_sites_per_function,
        )
    }

    /// The profile's counts read after the fixpoint.
    fn deep_counts(
        r: &IndexResult,
    ) -> (
        Option<usize>,
        Option<usize>,
        Option<usize>,
        Option<usize>,
        Option<crate::index_engine::profile::DeepBounds>,
    ) {
        let p = &r.stats.profile;
        (
            p.deep_skip_calls,
            p.deep_skip_matches,
            p.deep_out_subsumed,
            p.deep_summary_subsumed,
            p.deep_bounds.clone(),
        )
    }

    /// Runs every engine on `facts`, checks that they agree, and returns the serial run.
    fn index_all(facts: &IndexFacts, si: &IndexSourceInfo) -> IndexResult {
        index_on(engines(), facts, si)
    }

    /// [`index_all`] on just `configs`, the first of which is the serial engine.
    fn index_on(
        configs: impl IntoIterator<Item = IndexConfig>,
        facts: &IndexFacts,
        si: &IndexSourceInfo,
    ) -> IndexResult {
        let mut configs = configs.into_iter();
        let serial = configs.next().unwrap();
        let a = taint_index_with_config(facts.clone(), serial, Some(&si.sites));
        assert!(a.stats.profile.reached_fixpoint);
        for config in configs {
            let what = format!("{:?} {:?}: ", config.parallelism, config.storage);
            let b = taint_index_with_config(facts.clone(), config, Some(&si.sites));
            assert_eq!(a.stats.final_locals, b.stats.final_locals, "{what}locals");
            assert_eq!(site_counts(&a), site_counts(&b), "{what}site counts");
            assert_eq!(deep_counts(&a), deep_counts(&b), "{what}deep counts");
            assert_same_rows(&what, a.clone(), b);
        }
        a
    }

    /// The call sites in `caller` that call `callee`.
    fn calls(facts: &IndexFacts, caller: FunctionId, callee: FunctionId) -> Vec<InsnId> {
        let mut insns: Vec<_> = facts
            .call
            .iter()
            .filter(|(_, t)| *t == callee)
            .map(|(site, _)| crate::index_engine::unpack_site(site))
            .filter(|s| s.func_id == caller)
            .map(|s| s.insn_id)
            .collect();
        insns.sort();
        insns
    }

    /// The `deep_assign` row a deep summary `n1.p1 <-* n2.p2` makes at call `insn` of `f`.
    fn deep_row(
        f: FunctionId,
        insn: InsnId,
        (n1, p1, n2, p2): (Root, &str, Root, &str),
    ) -> (FunctionId, FlowVariable, Path, FlowVariable, Path) {
        (
            f,
            FlowVariable::call_root(insn, n1),
            path(p1),
            FlowVariable::call_root(insn, n2),
            path(p2),
        )
    }

    fn sorted<T: Ord>(mut v: Vec<T>) -> Vec<T> {
        v.sort();
        v
    }

    /// A deep summary is instantiated at each unconditional call of its function, as a
    /// `deep_assign` edge between the call's vertices. It is not an `assign_like` edge.
    #[test_log::test]
    fn a_deep_summary_makes_a_deep_assign_at_each_unconditional_call() {
        let (facts, si) = lower(
            r"
            int g(int a);
            int f(int o) { int r1 = g(o); int r2 = g(r1); return r2; }",
            &[("g", ret(), ".#value", arg(0), "")],
        );
        let (f, g) = (func_id(&si.sites, "f"), func_id(&si.sites, "g"));
        let insns = calls(&facts, f, g);
        assert_eq!(insns.len(), 2);
        let result = index_all(&facts, &si);
        let expected: Vec<_> = insns
            .iter()
            .map(|i| deep_row(f, *i, (ret(), ".#value", arg(0), "")))
            .collect();
        assert_eq!(sorted(result.deep_assign.clone()), sorted(expected.clone()));
        for (f, y, _, x, _) in &expected {
            assert!(
                !result
                    .assign_like
                    .iter()
                    .any(|(g, v1, _, v2, _)| g == f && ((v1, v2) == (y, x) || (v1, v2) == (x, y))),
                "an assign_like edge between {y} and {x}: {:#?}",
                result.assign_like
            );
        }
        // `r2` reads `r1`, which holds the first site's result: `f` reads all of `o`.
        let mut deep = facts.deep_summary.clone();
        deep.push((f, ret(), path(".#value"), arg(0), Path::EMPTY));
        assert_eq!(sorted(result.deep_summary.clone()), sorted(deep));
        assert_eq!(site_counts(&result).2, Some(2));
    }

    /// A call resolved only through hybrid inlining holds under a decision, so a deep summary
    /// of its target makes no `deep_assign` there. A direct call of the same target does.
    #[test_log::test]
    fn a_conditional_call_makes_no_deep_assign() {
        let (facts, si) = lower(
            r"
            int twice(int p) { return p + p; }
            int apply(int (*f)(int), int x) { return f(x); }
            int wrap(int b) { return apply(twice, b); }
            int direct(int b) { return twice(b); }",
            &[("twice", ret(), "", arg(0), "")],
        );
        let (twice, apply, direct) = (
            func_id(&si.sites, "twice"),
            func_id(&si.sites, "apply"),
            func_id(&si.sites, "direct"),
        );
        let result = index_all(&facts, &si);
        assert!(
            result
                .resolved_call
                .iter()
                .any(|r| (r.0, r.2) == (apply, twice)),
            "the indirect call did not resolve: {:#?}",
            result.resolved_call
        );
        assert!(
            result.stats.hybrid_context_assign > 0,
            "the call is not conditional"
        );
        let expected: Vec<_> = calls(&facts, direct, twice)
            .iter()
            .map(|i| deep_row(direct, *i, (ret(), "", arg(0), "")))
            .collect();
        assert_eq!(expected.len(), 1);
        assert_eq!(result.deep_assign, expected);
        assert_eq!(site_counts(&result).1, Some(0));
    }

    /// Two deep summaries of one callee with one destination are one site, with an edge
    /// for each.
    #[test_log::test]
    fn two_deep_summaries_with_one_destination_share_a_site() {
        let (facts, si) = lower(
            r"
            int g(int a, int b);
            int f(int x, int y) { return g(x, y); }",
            &[("g", ret(), "", arg(0), ""), ("g", ret(), "", arg(1), "")],
        );
        let (f, g) = (func_id(&si.sites, "f"), func_id(&si.sites, "g"));
        let insn = calls(&facts, f, g)[0];
        let result = index_all(&facts, &si);
        assert_eq!(
            sorted(result.deep_assign.clone()),
            sorted(vec![
                deep_row(f, insn, (ret(), "", arg(0), "")),
                deep_row(f, insn, (ret(), "", arg(1), "")),
            ])
        );
        let profile = &result.stats.profile;
        assert_eq!(profile.max_sites_per_function, Some(1));
    }

    /// A site root flows like a formal inside its function, and never reaches a summary, the
    /// global frame or an edge: the output is the run's without the deep summary.
    #[test_log::test]
    fn site_roots_never_reach_the_output() {
        let src = r"
            int k;
            int g(int a);
            int f(int o) { int r = g(o); k = r; return r; }";
        let (plain, _) = lower(src, &[]);
        let (facts, si) = lower(src, &[("g", ret(), "", arg(0), "")]);
        let without = taint_index(plain);
        let result = index_all(&facts, &si);
        assert_eq!(result.deep_assign.len(), 1);
        assert!(
            result.stats.profile.site_source_locals_always.unwrap() > 1,
            "the site root did not flow"
        );
        assert!(
            result
                .summary
                .iter()
                .all(|(_, n1, _, n2, _)| !n1.is_site() && !n2.is_site())
        );
        let IndexResult {
            summary,
            assign_like,
            global_flow,
            paths,
            ..
        } = result;
        assert_eq!(sorted(summary), sorted(without.summary));
        assert_eq!(sorted(assign_like), sorted(without.assign_like));
        assert_eq!(sorted(global_flow), sorted(without.global_flow));
        assert_eq!(sorted(paths), sorted(without.paths));
    }

    /// A deep summary's ports are model paths: `#value` enters the path set of a program that
    /// never mentions it.
    #[test_log::test]
    fn deep_summary_ports_enter_the_path_set() {
        let src = r"
            int g(int a);
            int f(int o) { return g(o); }";
        let has_value = |r: &IndexResult| r.paths.iter().any(|(p,)| p.is_value());
        let (plain, _) = lower(src, &[]);
        assert!(!has_value(&taint_index(plain)));
        let (facts, si) = lower(src, &[("g", ret(), ".#value", arg(0), "")]);
        let result = index_all(&facts, &si);
        assert!(has_value(&result), "{:?}", result.paths);
    }

    /// `sb = append(sb, o)`, `n` times, with `append: this.#value <-* arg1` returning `this`.
    /// Returns the `locals` rows with a site source. Every engine indexes a chain of up to 100
    /// calls; a longer one, all but the parallel in-memory engine, which takes minutes at a
    /// thousand in a debug build.
    fn chained_appends(n: usize) -> usize {
        let body: String = (0..n).map(|_| "sb = append(sb, o);\n").collect();
        let src = format!(
            "void *append(void *sb, int o);
             void *f(void *sb, int o) {{ {body} return sb; }}"
        );
        let (mut facts, si) = lower(&src, &[("append", arg(0), ".#value", arg(1), "")]);
        let append = func_id(&si.sites, "append");
        facts
            .summary
            .push((append, ret(), Path::EMPTY, arg(0), Path::EMPTY));
        let configs = engines()
            .into_iter()
            .filter(|c| n <= 100 || c.parallelism == Parallelism::Serial);
        let result = index_on(configs, &facts, &si);
        assert_eq!(result.deep_assign.len(), n);
        let p = &result.stats.profile;
        assert_eq!(p.max_sites_per_function, Some(n));
        assert_eq!(p.site_source_locals_conditional, Some(0));
        p.site_source_locals_always.unwrap()
    }

    /// Each site reaches every later version of `sb`, so the rows with a site source grow as
    /// the square of the chain (`2n² + 5n + 1` when written). The ceiling, fit to the two short
    /// chains, pins that growth.
    #[test_log::test]
    fn site_rows_grow_with_chained_deep_calls() {
        let counts: Vec<(usize, usize)> = [10, 100, 1000]
            .into_iter()
            .map(|n| (n, chained_appends(n)))
            .collect();
        log::info!("rows with a site source, by chain length: {counts:?}");
        // The larger of the two short chains' rows per n², compared as fractions.
        let [a, b] = [counts[0], counts[1]];
        let (n0, rows0) = if a.1 * b.0 * b.0 >= b.1 * a.0 * a.0 {
            a
        } else {
            b
        };
        for (n, rows) in counts {
            assert!(
                rows * n0 * n0 <= rows0 * n * n,
                "{rows} rows for {n} calls, above {rows0}/{n0}² per n²"
            );
        }
    }

    /// The deep summaries of `f`, as `(n1, p1, n2, p2)`, sorted by content.
    fn deep_of(r: &IndexResult, f: FunctionId) -> Vec<(Root, String, Root, String)> {
        let mut rows: Vec<_> = r
            .deep_summary
            .iter()
            .filter(|row| row.0 == f)
            .map(|&(_, n1, p1, n2, p2)| (n1, p1.to_dot_string(), n2, p2.to_dot_string()))
            .collect();
        rows.sort_by(|a, b| {
            (a.0.content_cmp(&b.0))
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.content_cmp(&b.2))
                .then_with(|| a.3.cmp(&b.3))
        });
        rows
    }

    /// The rows of an Ascent relation, from the profile.
    fn rows(r: &IndexResult, relation: &str) -> usize {
        r.stats.profile.relations[relation]
    }

    /// The relations that compute what a deep read reads.
    const DEEP_RELATIONS: [&str; 7] = [
        "deep_on",
        "deep_under",
        "deep_above",
        "deep_out",
        "site_out",
        "site_nest",
        "site_dst",
    ];

    /// A deep read composes up a chain of calls: `f(o) { r = g(o); return r; }` with
    /// `g: ret <-* arg0` reads all of `o`, and so does `h(o) { return f(o); }`.
    #[test_log::test]
    fn to_string_composes() {
        let (facts, si) = lower(
            r"
            int g(int a);
            int f(int o) { int r = g(o); return r; }
            int h(int o) { return f(o); }",
            &[("g", ret(), "", arg(0), "")],
        );
        let result = index_all(&facts, &si);
        let whole = vec![(ret(), String::new(), arg(0), String::new())];
        for name in ["g", "f", "h"] {
            assert_eq!(deep_of(&result, func_id(&si.sites, name)), whole, "{name}");
        }
        assert_eq!(result.deep_assign.len(), 2);
        assert!(result.stats.profile.site_out_scans > 0);
        // A deep read is no copy: `f` and `h` have no ordinary summary from `o`.
        assert!(result.summary.is_empty(), "{:?}", result.summary);
    }

    /// "Under" has any depth: a location one or two fields under the key is read.
    #[test_log::test]
    fn depth_is_any() {
        let (facts, si) = lower(
            r"
            struct in { int g; };
            struct s { int f; struct in t; };
            struct s *mk(void);
            int digest(struct s *x);
            int one(int a) { struct s *x = mk(); x->f = a; return digest(x); }
            int two(int a) { struct s *x = mk(); x->t.g = a; return digest(x); }",
            &[("digest", ret(), "", arg(0), "")],
        );
        let result = index_all(&facts, &si);
        let whole = vec![(ret(), String::new(), arg(0), String::new())];
        for name in ["one", "two"] {
            assert_eq!(deep_of(&result, func_id(&si.sites, name)), whole, "{name}");
        }
        let has = |p: &str| result.paths.contains(&(path(p),));
        assert!(has(".deref.f") && has(".deref.t.g"), "{:?}", result.paths);
    }

    /// A key below the reached prefix: `x` holds `a`, so a deep read of `x.f` reads `a.f`.
    #[test_log::test]
    fn key_below_a_reached_prefix() {
        let (facts, si) = lower(
            r"
            struct s { int f; };
            int g(struct s *x);
            int f(struct s *a) { struct s *x = a; return g(x); }",
            &[("g", ret(), "", arg(0), ".deref.f")],
        );
        let result = index_all(&facts, &si);
        assert_eq!(
            deep_of(&result, func_id(&si.sites, "f")),
            vec![(ret(), String::new(), arg(0), ".deref.f".to_string())]
        );
        assert_eq!(rows(&result, "deep_above"), 2);
    }

    /// A deep summary covers a path the path set never enumerates: `x.f` holds `arg`, so
    /// `digest(x)` reads all of `arg`, `.g` included, though `.f.g` is not admissible.
    #[test_log::test]
    fn implicit_paths() {
        let (facts, si) = lower(
            r"
            struct item { int g; };
            struct box { struct item *f; };
            struct box *mk(void);
            struct item *mki(void);
            int digest(struct box *b);
            int source(void);
            void sink(int v);
            int wrapper(struct item *arg) { struct box *x = mk(); x->f = arg; return digest(x); }
            void top(void) { struct item *a = mki(); a->g = source(); sink(wrapper(a)); }",
            &[("digest", ret(), "", arg(0), "")],
        );
        let result = index_all(&facts, &si);
        let has = |p: &str| result.paths.contains(&(path(p),));
        assert!(has(".deref.f") && has(".deref.g"), "{:?}", result.paths);
        assert!(!has(".deref.f.deref.g"), "{:?}", result.paths);
        let (wrapper, top) = (func_id(&si.sites, "wrapper"), func_id(&si.sites, "top"));
        assert_eq!(
            deep_of(&result, wrapper),
            vec![(ret(), String::new(), arg(0), String::new())]
        );
        let insn = calls(&facts, top, wrapper)[0];
        assert!(
            result
                .deep_assign
                .contains(&deep_row(top, insn, (ret(), "", arg(0), ""))),
            "{:?}",
            result.deep_assign
        );
    }

    /// `first = digest(x); return digest(first);` with three fields of `x` holding `a`, `b` and
    /// `c`: the second site reads what the first read, through `site_nest`.
    #[test_log::test]
    fn nested_deep_reads() {
        let (facts, si) = lower(
            r"
            struct s { void *a; void *b; void *c; };
            struct s *mk(void);
            void *digest(void *x);
            void *f(void *a, void *b, void *c) {
                struct s *x = mk();
                x->a = a; x->b = b; x->c = c;
                void *first = digest(x);
                return digest(first);
            }",
            &[("digest", ret(), "", arg(0), "")],
        );
        let result = index_all(&facts, &si);
        assert_eq!(
            deep_of(&result, func_id(&si.sites, "f")),
            (0..3)
                .map(|i| (ret(), String::new(), arg(i), String::new()))
                .collect::<Vec<_>>()
        );
        assert_eq!(rows(&result, "deep_assign"), 2);
        assert_eq!(rows(&result, "site_nest"), 1);
        // Three rows per site.
        assert_eq!(rows(&result, "deep_out"), 6);
    }

    /// `x = self` and a deep read of `x`: `deep_out` holds `(self, q)` for each `self.q` that a
    /// location under `x` holds, not only `(self, [])`, though `(self, [])` implies the others.
    /// The count pins that redundancy.
    #[test_log::test]
    fn deep_out_redundancy_is_measured() {
        let (facts, si) = lower(
            r"
            struct s { int a; int b; int c; };
            int digest(struct s *x);
            int f(struct s *self) {
                struct s *x = self;
                x->a = self->b;
                x->b = self->c;
                return digest(x);
            }",
            &[("digest", ret(), "", arg(0), "")],
        );
        let result = index_all(&facts, &si);
        assert_eq!(
            deep_of(&result, func_id(&si.sites, "f")),
            ["", ".deref.b", ".deref.c"]
                .map(|q| (ret(), String::new(), arg(0), q.to_string()))
                .to_vec()
        );
        assert_eq!(rows(&result, "deep_out"), 3);
    }

    /// A call resolved only through hybrid inlining gets no deep site. It counts once as a
    /// skipped call, though its callee has two deep summaries.
    #[test_log::test]
    fn skipped_conditional_call_is_counted_once() {
        let (facts, si) = lower(
            r"
            int twice(int p) { return p + p; }
            int apply(int (*f)(int), int x) { return f(x); }
            int wrap(int b) { return apply(twice, b); }",
            &[
                ("twice", ret(), "", arg(0), ""),
                ("twice", ret(), ".#value", arg(0), ""),
            ],
        );
        let result = index_all(&facts, &si);
        assert!(result.deep_assign.is_empty(), "{:?}", result.deep_assign);
        assert_eq!(result.stats.profile.deep_skip_calls, Some(1));
    }

    /// `y = f(x)` through hybrid inlining, then a deep read of `y`: `y` holds `x` only under
    /// the decision, so the read misses `x`, one skipped match. With `y = x` on another route
    /// the row is `Always`: the read has `x`, and nothing is skipped.
    fn conditional_row(also_direct: bool) -> IndexResult {
        let assign = if also_direct { "if (c) y = x;" } else { "" };
        let (facts, si) = lower(
            &format!(
                "int id(int p) {{ return p; }}
                 int digest(int x);
                 int apply(int (*f)(int), int x, int c) {{ int y = f(x); {assign} return digest(y); }}
                 int wrap(int b, int c) {{ return apply(id, b, c); }}"
            ),
            &[("digest", ret(), "", arg(0), "")],
        );
        let result = index_all(&facts, &si);
        let apply = deep_of(&result, func_id(&si.sites, "apply"));
        let read_x = apply.contains(&(ret(), String::new(), arg(1), String::new()));
        assert_eq!(read_x, also_direct, "{apply:?}");
        result
    }

    #[test_log::test]
    fn skipped_conditional_row_is_counted() {
        let result = conditional_row(false);
        assert!(result.stats.hybrid_context_locals > 0, "no conditional row");
        assert_eq!(result.stats.profile.deep_skip_matches, Some(1));
    }

    #[test_log::test]
    fn a_row_that_becomes_always_is_not_counted() {
        let result = conditional_row(true);
        assert_eq!(result.stats.profile.deep_skip_matches, Some(0));
    }

    /// The program of `deep_out_redundancy_is_measured`: `(self, [])` covers `(self, .deref.b)`
    /// and `(self, .deref.c)`, in `deep_out` and in `f`'s deep summaries.
    #[test_log::test]
    fn subsumed_rows_are_counted() {
        let (facts, si) = lower(
            r"
            struct s { int a; int b; int c; };
            int digest(struct s *x);
            int f(struct s *self) {
                struct s *x = self;
                x->a = self->b;
                x->b = self->c;
                return digest(x);
            }",
            &[("digest", ret(), "", arg(0), "")],
        );
        let result = index_all(&facts, &si);
        assert_eq!(rows(&result, "deep_out"), 3);
        let p = &result.stats.profile;
        assert_eq!(p.deep_out_subsumed, Some(2));
        assert_eq!(p.deep_summary_subsumed, Some(2));
        assert_eq!(p.deep_skip_calls, Some(0));
        assert_eq!(p.deep_skip_matches, Some(0));
    }

    /// A deep read of `x.deref.f` where `x` holds `a.q` under a decision would read
    /// `a.q.deref.f`. With `q = .#value` that concatenation fails, since no path goes on after
    /// `#value`, and nothing is skipped; with `q` empty one match is.
    #[test_log::test]
    fn a_failed_concatenation_is_not_counted() {
        let skipped = |q: &str| {
            let (mut facts, si) = lower(
                r"
                struct t { int f; };
                struct t *id(struct t *p);
                int g(struct t *x);
                int apply(struct t *(*h)(struct t *), struct t *a) {
                    struct t *x = h(a);
                    return g(x);
                }
                int wrap(struct t *a) { return apply(id, a); }",
                &[("g", ret(), "", arg(0), ".deref.f")],
            );
            facts.summary.push((
                func_id(&si.sites, "id"),
                ret(),
                Path::EMPTY,
                arg(0),
                path(q),
            ));
            let result = index_all(&facts, &si);
            assert!(result.stats.hybrid_context_locals > 0, "no conditional row");
            assert_eq!(rows(&result, "deep_above"), 2);
            result.stats.profile.deep_skip_matches
        };
        assert_eq!(skipped(".#value"), Some(0));
        assert_eq!(skipped(""), Some(1));
    }

    /// `r = digest(o); y = h(r); return digest(y)` with `h` resolved by hybrid inlining: `y`
    /// holds the first site's whole result under a decision, so the second read misses what
    /// the first read. With `h(r->f)`, `y` holds a field of that result, which a deep read
    /// gives nothing, and nothing is skipped.
    #[test_log::test]
    fn a_field_of_an_inner_site_is_not_counted() {
        let skipped = |passed: &str| {
            let (facts, si) = lower(
                &format!(
                    "struct t {{ void *f; }};
                     struct t *digest(void *x);
                     void *id(void *p) {{ return p; }}
                     struct t *apply(void *(*h)(void *), void *o) {{
                         struct t *r = digest(o);
                         void *y = h({passed});
                         return digest(y);
                     }}
                     struct t *wrap(void *o) {{ return apply(id, o); }}"
                ),
                &[("digest", ret(), "", arg(0), "")],
            );
            let result = index_all(&facts, &si);
            assert_eq!(rows(&result, "site_nest"), 0);
            result.stats.profile.deep_skip_matches
        };
        assert_eq!(skipped("r->f"), Some(0));
        assert_eq!(skipped("r"), Some(1));
    }

    /// `r = digest(src); G = h(r)` with `h` resolved by hybrid inlining: the global `G` holds
    /// the site's result under a decision. From the global `K` that would be a deep read
    /// between globals, which is no summary, so nothing is skipped; from the formal `o` it is
    /// one skipped match.
    #[test_log::test]
    fn an_excluded_global_destination_is_not_counted() {
        let skipped = |src: &str| {
            let (facts, si) = lower(
                &format!(
                    "void *G;
                     void *K;
                     void *digest(void *x);
                     void *id(void *p) {{ return p; }}
                     void apply(void *(*h)(void *), void *o) {{ void *r = digest({src}); G = h(r); }}
                     void wrap(void *o) {{ apply(id, o); }}"
                ),
                &[("digest", ret(), "", arg(0), "")],
            );
            let result = index_all(&facts, &si);
            assert_eq!(deep_of(&result, func_id(&si.sites, "apply")), vec![]);
            result.stats.profile.deep_skip_matches
        };
        assert_eq!(skipped("K"), Some(0));
        assert_eq!(skipped("o"), Some(1));
    }

    /// Each function's deep-read rows against their bounds, on the program of
    /// `nested_deep_reads`. They are in `profile.json` under `deep_bounds`.
    #[test_log::test]
    fn deep_bounds_are_checked() {
        let (facts, si) = lower(
            r"
            struct s { void *a; void *b; void *c; };
            struct s *mk(void);
            void *digest(void *x);
            void *f(void *a, void *b, void *c) {
                struct s *x = mk();
                x->a = a; x->b = b; x->c = c;
                void *first = digest(x);
                return digest(first);
            }",
            &[("digest", ret(), "", arg(0), "")],
        );
        let result = index_all(&facts, &si);
        let p = &result.stats.profile;
        let bounds = p.deep_bounds.as_ref().expect("no bound checks");
        log::info!("{bounds:#?}");
        for (name, check) in [
            ("deep_assign", &bounds.deep_assign),
            ("site_out", &bounds.site_out),
            ("deep_out", &bounds.deep_out),
        ] {
            assert_eq!(check.functions, 1, "{name}");
            assert_eq!(check.violations, 0, "{name}");
            let worst = check.worst.as_ref().unwrap();
            assert_eq!(worst.function, "f", "{name}");
            assert!(worst.rows <= worst.bound, "{name}: {worst:?}");
        }
        // Two calls of `digest`, one deep summary each.
        let site = bounds.deep_assign.worst.as_ref().unwrap();
        assert_eq!((site.rows, site.bound), (2, 2));
        // Each site reads `a`, `b` and `c`.
        let out = bounds.deep_out.worst.as_ref().unwrap();
        assert_eq!(out.rows, 6);
        assert_eq!(out.sites, Some(2));
        assert_eq!(out.bound, 2 * out.pairs.unwrap());
        assert!(out.pairs.unwrap() >= 3, "{out:?}");

        let json = serde_json::to_value(p).unwrap();
        for key in [
            "deep_skip_calls",
            "deep_skip_matches",
            "deep_out_subsumed",
            "deep_summary_subsumed",
        ] {
            assert!(json[key].is_u64(), "{key}: {}", json[key]);
        }
        let worst = &json["deep_bounds"]["deep_out"]["worst"];
        for key in ["function", "function_id", "rows", "bound", "sites", "pairs"] {
            assert!(!worst[key].is_null(), "{key}: {worst}");
        }
        let worst = &json["deep_bounds"]["deep_assign"]["worst"];
        assert!(
            worst["sites"].is_null() && worst["pairs"].is_null(),
            "{worst}"
        );
    }

    /// Without a deep model, the profile has none of the counts read after the fixpoint.
    #[test_log::test]
    fn no_deep_models_no_counts() {
        let (facts, si) = lower(SRC, &[]);
        let result = index_all(&facts, &si);
        assert_eq!(deep_counts(&result), (None, None, None, None, None));
        let json = serde_json::to_value(&result.stats.profile).unwrap();
        for key in [
            "deep_skip_calls",
            "deep_skip_matches",
            "deep_out_subsumed",
            "deep_summary_subsumed",
            "deep_bounds",
        ] {
            assert!(json.get(key).is_none(), "{key}");
        }
    }

    /// Without a deep summary, every relation that computes "under" is empty, and the one rule
    /// that scans `locals` deltas never started a scan: the gate's count is 0.
    #[test_log::test]
    fn no_deep_facts_no_new_rows() {
        let (facts, si) = lower(SRC, &[]);
        let result = index_all(&facts, &si);
        for relation in DEEP_RELATIONS
            .iter()
            .chain(&["deep_summary", "deep_assign"])
        {
            assert_eq!(rows(&result, relation), 0, "{relation}");
        }
        assert_eq!(result.stats.profile.site_out_scans, 0);
        assert!(result.deep_summary.is_empty() && result.deep_assign.is_empty());

        // The control: one deep summary opens the gate.
        let (mut facts, si) = lower(SRC, &[]);
        with_deep_fact(&mut facts, &si.sites);
        let result = index_all(&facts, &si);
        assert_eq!(rows(&result, "deep_on"), 1);
        assert!(result.stats.profile.site_out_scans > 0);
    }

    /// A deep read gives a field of its result nothing, so `return r->f` of a deep result is no
    /// deep summary. The result itself is one, at whatever destination path holds it.
    #[test_log::test]
    fn a_field_of_the_result_is_not_deep() {
        let (facts, si) = lower(
            r"
            struct s { int f; };
            struct s *g(int o);
            int v(int o);
            int field(int o) { struct s *r = g(o); return r->f; }
            int whole(int o) { int r = v(o); return r; }",
            &[
                ("g", ret(), "", arg(0), ""),
                ("v", ret(), ".#value", arg(0), ""),
            ],
        );
        let result = index_all(&facts, &si);
        assert_eq!(deep_of(&result, func_id(&si.sites, "field")), vec![]);
        assert_eq!(
            deep_of(&result, func_id(&si.sites, "whole")),
            vec![(ret(), ".#value".to_string(), arg(0), String::new())]
        );
    }

    /// A deep read into a global path is a deep summary rooted at the global. One from a global
    /// into a global is none.
    #[test_log::test]
    fn deep_read_into_a_global() {
        let (facts, si) = lower(
            r"
            struct s { int f; };
            struct s G;
            int K;
            int g(int a);
            void from_formal(int o) { G.f = g(o); }
            void from_global(void) { G.f = g(K); }",
            &[("g", ret(), "", arg(0), "")],
        );
        let result = index_all(&facts, &si);
        let from_formal = deep_of(&result, func_id(&si.sites, "from_formal"));
        assert_eq!(from_formal.len(), 1, "{from_formal:?}");
        let (n1, p1, n2, p2) = &from_formal[0];
        assert_eq!(
            n1.as_global().map(|g| g.name().to_string()),
            Some("G".into())
        );
        assert_eq!((p1.as_str(), *n2, p2.as_str()), (".deref.f", arg(0), ""));
        assert_eq!(deep_of(&result, func_id(&si.sites, "from_global")), vec![]);
        // The global site did reach `G.f`: the summary is withheld, not missed.
        assert_eq!(rows(&result, "site_dst"), 2);
    }

    /// Exact prefixes only: a key ending in the offset `[4]` reads nothing stored under `[8]`,
    /// though `[4]·[4]` is `[8]`. The same key at `[8]` does.
    #[test_log::test]
    fn exact_prefix_only() {
        let src = r"
            int g(int *p);
            int f(int *p, int a) { p[8] = a; return g(p); }";
        let read = |key: &str| {
            let (facts, si) = lower(src, &[("g", ret(), "", arg(0), key)]);
            let result = index_all(&facts, &si);
            deep_of(&result, func_id(&si.sites, "f"))
        };
        let stored = (ret(), String::new(), arg(1), String::new());
        assert!(read(".[8]").contains(&stored), "{:?}", read(".[8]"));
        assert!(!read(".[4]").contains(&stored), "{:?}", read(".[4]"));
    }

    /// A digest port `ret.#value` or `ret.f.#value` writes a string at `[]` or `.f`: both are
    /// in the path set, which closes every `p.#value` with `p`.
    #[test_log::test]
    fn digest_ports_without_value_are_members() {
        let (facts, si) = lower(
            r"
            int g(int a);
            int f(int o) { return g(o); }",
            &[
                ("g", ret(), ".#value", arg(0), ""),
                ("g", ret(), ".f.#value", arg(0), ""),
            ],
        );
        let result = index_all(&facts, &si);
        for p in ["", ".f"] {
            assert!(
                result.paths.contains(&(path(p),)),
                "{p}: {:?}",
                result.paths
            );
        }
    }

    /// The facts of an implicit intent sent from `send_from`: `set_action: arg0.<action> <-
    /// arg1`, the send `send(i)`, `to_string: ret.#value <-* arg0`, and a filter for the action
    /// `7` with the receiver `recv`.
    fn intent_facts(src: &str, send_from: &str) -> (IndexFacts, IndexSourceInfo) {
        use crate::facts::{FormalIndex, IntentKind, Str};
        let (mut facts, si) = lower(src, &[("to_string", ret(), ".#value", arg(0), "")]);
        let id = |name: &str| func_id(&si.sites, name);
        let f = id(send_from);
        facts
            .summary
            .push((id("set_action"), arg(0), *ACTION_PATH, arg(1), Path::EMPTY));
        facts.intent_frame.push((f,));
        let send = calls(&facts, f, id("send"))[0];
        facts
            .intent_send
            .push((f, send, send, FormalIndex::new(0), IntentKind::Activity));
        facts.intent_filter.push((
            Str::from("7"),
            Str::from(""),
            IntentKind::Activity,
            id("recv"),
        ));
        (facts, si)
    }

    const INTENT_DECLS: &str = r"
        struct o { int action; };
        int to_string(void *o);
        void set_action(void *i, int a);
        void send(void *i);
        void recv(void) {}";

    /// `sb` holds the constant itself, so `to_string(sb)` is that string: it crosses the deep
    /// read, onto `ret` rather than `ret.#value`, and resolves the intent.
    #[test_log::test]
    fn a_constant_object_crosses_a_deep_read() {
        let src = format!(
            "{INTENT_DECLS}
            void f(void *i) {{ int sb = 7; int s = to_string(sb); set_action(i, s); send(i); }}"
        );
        let (facts, si) = intent_facts(&src, "f");
        let result = index_all(&facts, &si);
        let (f, recv) = (func_id(&si.sites, "f"), func_id(&si.sites, "recv"));
        let insn = calls(&facts, f, func_id(&si.sites, "to_string"))[0];
        assert!(
            result.const_reaches.iter().any(|(g, v, p, s)| *g == f
                && *v == FlowVariable::call_root(insn, ret())
                && p.is_empty()
                && s.as_ref() == "7"),
            "{:?}",
            result.const_reaches
        );
        assert!(
            result.intent_pair.iter().any(|r| (r.0, r.2) == (f, recv)),
            "{:?}",
            result.intent_pair
        );
    }

    /// A constant in a field of the object read does not cross: `to_string(o)` is not
    /// `o->action`.
    #[test_log::test]
    fn a_constant_field_does_not_cross() {
        let src = format!(
            "{INTENT_DECLS}
            void f(void *i, struct o *o) {{ o->action = 7; int s = to_string(o); set_action(i, s); send(i); }}"
        );
        let (facts, si) = intent_facts(&src, "f");
        let result = index_all(&facts, &si);
        assert_eq!(result.deep_assign.len(), 1);
        assert!(
            result
                .const_reaches
                .iter()
                .any(|(_, _, _, s)| s.as_ref() == "7"),
            "the constant reached nothing"
        );
        assert_eq!(result.intent_pair, vec![]);
    }
}

/// A library indexed alone saves its deep summaries, and a consumer that imports them by
/// function name gets a deep site at its call of the library function. The library's deep
/// summary is its input one, passed through the index into the saved table.
#[test]
fn a_summary_projects_deep_summaries_cross_into_its_consumer() {
    use crate::facts::{Root, schema};
    let ret = Root::formal((-1i16).into());
    let arg0 = Root::formal(0i16.into());
    let value = Path::parse(".#value").unwrap();

    let (mut lib_facts, lib_si) = index_program(
        program_from_string("int other(int a) { return 0; } int g(int a) { return a; }").0,
    );
    let lib_g = func_id(&lib_si.sites, "g");
    lib_facts
        .deep_summary
        .push((lib_g, ret, value, arg0, Path::EMPTY));
    let dir = tempfile::tempdir().unwrap();
    crate::index_engine::taint_index(lib_facts)
        .try_save(dir.path())
        .unwrap();
    let saved = schema::deep_summary::try_load_or_empty(dir.path()).unwrap();
    assert_eq!(saved, vec![(lib_g, ret, value, arg0, Path::EMPTY)]);

    let (mut facts, si) = index_program(
        program_from_string("int g(int a); int main1(int o) { int r = g(o); return r; }").0,
    );
    for (f, d, dp, s, sp) in saved {
        let name = lib_si.sites.get_function(f).unwrap().clone();
        if let Some(f) = si.sites.get_function_id(name) {
            facts.deep_summary.push((f, d, dp, s, sp));
        }
    }
    let (main1, g) = (func_id(&si.sites, "main1"), func_id(&si.sites, "g"));
    assert_eq!(facts.deep_summary.len(), 1);
    assert_eq!(facts.deep_summary[0].0, g);
    let insn = facts
        .call
        .iter()
        .find(|(_, t)| *t == g)
        .map(|(site, _)| crate::index_engine::unpack_site(site).insn_id)
        .unwrap();
    let result = crate::index_engine::taint_index(facts);
    assert_eq!(
        result.deep_assign,
        vec![(
            main1,
            FlowVariable::call_root(insn, ret),
            value,
            FlowVariable::call_root(insn, arg0),
            Path::EMPTY,
        )]
    );
}
