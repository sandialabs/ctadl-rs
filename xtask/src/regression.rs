//! Orchestration of the regression suite: drive the analyzer per case and check
//! its output against the case's known answer.
//!
//! Each case runs in its own scratch directory so that ctadl project state
//! (kept under `XDG_STATE_HOME`) and build artifacts never collide between
//! cases. A single failing case does not abort the run: we execute every
//! selected case and report them all.
//!
//! Cases are independent, so they run on a pool of `--jobs` workers rather than
//! one after another. The two things that are *not* per-case -- the scratch
//! directory and Ghidra's user directories -- are made per-worker or per-case
//! explicitly; see [`Worker`] and [`scratch_dir`].

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use ctadl_import::notifications::{
    self, NOTIFICATIONS_FILE, Notifications, STACK_SLOTS_PROMOTED_FULLY,
};

use crate::android_icc;
use crate::apk;
use crate::assertions;
use crate::cil;
use crate::dex;
use crate::diff_sql;
use crate::discovery::{self, Frontend, Kind, Packaging, TestCase};
use crate::exec;
use crate::jvm;
use crate::oracle;
use crate::sarif;

/// Fallback base address for SARIF that predates the analyzer emitting
/// `relativeAddress`; see [`tainted_offsets`].
const PCODE_BASE_ADDRESS: i64 = 0x10_0000;

/// Lua cases that are known to fail because they exercise analysis capabilities not yet
/// implemented. They run for visibility but report as XFAIL rather than counting toward the
/// suite exit code.
///
/// Currently empty: every `tests/lua/` case is expected to pass. Add an entry only for a
/// genuinely unimplemented capability, never to paper over a regression.
const LUA_XFAIL: &[&str] = &[];

/// PHP cases known to fail today, each for a construct the frontend does not model yet (see
/// `frontends/ctadl-php`, "What it leaves out"). Quarantined as XFAIL; every other `Php:*` case
/// is enforced. Delete an entry once the case passes.
const PHP_KNOWN_FAILURES: &[&str] = &[];

/// JVM E2E cases known to fail today, quarantined as XFAIL. Every other
/// `Jvm:*` case is enforced, as in [`C_KNOWN_FAILURES`].
///
/// Add an entry only for a known, documented gap, and delete it once the case passes.
const JVM_KNOWN_FAILURES: &[&str] = &[
    // A negative case for the dex frontend's split of R8-merged classes. The jvm frontend
    // does not split them, so the merged method's every arm reaches the sink there.
    "Jvm:ClassIdMergedTryFlow",
];

/// CIL cases known to fail today, quarantined as XFAIL. Every other `Cil:*` case is enforced, as
/// in [`C_KNOWN_FAILURES`]. Delete an entry once the case passes.
const CIL_KNOWN_FAILURES: &[&str] = &[];

/// Tree-sitter C cases known to fail today, quarantined as XFAIL so the suite
/// stays green while that frontend matures.
///
/// Enforcement is the default and only these named gaps are exempt. Each entry
/// is a current limitation, not a permanent waiver -- delete it once the case
/// passes so a later regression is caught rather than silently re-quarantined.
/// These names are the `C:`-prefixed reporting names.
const C_KNOWN_FAILURES: &[&str] = &[
    // `transfer(&x.b, y)` with the callee writing `out->d`: the address of a struct member has
    // no spelling without struct layout, so `&x.b` is a copy of `x.b` and the callee's write to
    // `x.b.deref.d` never reaches the caller's `x.b.d`. The `&s.f` entry of
    // `docs/limitations.md`.
    "C:example",
];

/// Pcode cases known to fail today, quarantined as XFAIL. Every other pcode case is enforced, as
/// in [`C_KNOWN_FAILURES`]. Delete an entry once the case passes.
const PCODE_KNOWN_FAILURES: &[&str] = &[];

/// Cases that fail since the simple engine became the default, each with the triage phase of the
/// port that owns it and what differs. They report as XFAIL. Delete an entry once its phase
/// makes the case pass.
const TRIAGE_PENDING: &[(&str, u8, &str)] = &[(
    "apk:manifest-and-intents",
    26,
    "not run: `ctadl index` of the app under the simple engine does not finish (still running \
     after 20 minutes in release, 60 in debug, at 10 GiB, mostly in condition minimization); \
     the legacy engine indexes it in 12 s (release)",
)];

/// The triage phase that owns `name` and what differs, if [`TRIAGE_PENDING`] lists it.
pub(crate) fn triage_pending(name: &str) -> Option<(u8, &'static str)> {
    TRIAGE_PENDING
        .iter()
        .find(|(case, ..)| *case == name)
        .map(|&(_, phase, why)| (phase, why))
}

pub struct Options {
    pub filter: Option<String>,
    /// Frontends to exercise. Defaults to all of them.
    pub frontends: BTreeSet<Frontend>,
    pub tests_dir: Option<PathBuf>,
    pub jvm_samples: Option<PathBuf>,
    pub dex_apk: Option<PathBuf>,
    /// The committed Cecil goldens. `None` auto-detects; see
    /// [`cil::resolve_goldens`].
    pub cil_goldens: Option<PathBuf>,
    /// The Cecil checkout whose test assemblies the `cil:*` checks read.
    /// `None` auto-detects; see [`cil::resolve_cecil_src`].
    pub cecil_src: Option<PathBuf>,
    /// The compiled cil-reader fixtures. `None` auto-detects; see
    /// [`cil::resolve_fixtures`].
    pub cil_fixtures: Option<PathBuf>,
    /// How many cases to run concurrently. `None` picks [`default_jobs`].
    pub jobs: Option<usize>,
    /// Build (and run) the release `ctadl` binary instead of the debug one.
    /// Either way the binary is rebuilt from current source before any case
    /// runs; see [`build_ctadl`].
    pub release: bool,
    /// The `--mem2reg` policy every `ctadl index` runs with; see [`ctadl_command`]. `None`
    /// runs the default. A policy that can lose flows (`full:0` promotes every function fully)
    /// turns a lost flow into a report; see [`explain_lost_flow`].
    pub mem2reg: Option<String>,
    /// The scratch root of an earlier run (`$TMPDIR/ctadl_xtask_<pid>`). When set, every
    /// index this run writes has its `paths.parquet` compared with the same case's in that run,
    /// and a difference fails the run; see [`compare_paths`].
    pub compare_paths: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            filter: None,
            frontends: Frontend::ALL.iter().copied().collect(),
            tests_dir: None,
            jvm_samples: None,
            dex_apk: None,
            cil_goldens: None,
            cecil_src: None,
            cil_fixtures: None,
            jobs: None,
            release: false,
            mem2reg: None,
            compare_paths: None,
        }
    }
}

/// Upper bound on the default worker count.
///
/// A case is mostly spent inside external processes that are already parallel on
/// their own (Ghidra's JVM, ctadl's rayon pool), so workers stop buying wall clock
/// well before they stop buying cores: wall clock falls steeply up to a handful of
/// jobs and flattens out past about eight. Past this the extra Ghidra JVMs -- each
/// asking for a large heap -- cost more memory than the seconds are worth. Raise it
/// with `--jobs` on a machine with headroom to spare.
const MAX_DEFAULT_JOBS: usize = 8;

/// Worker count when `--jobs` is not given: one per available core, capped.
///
/// `available_parallelism` honours cgroup CPU limits, so this stays polite inside
/// the Nix sandbox and CI containers rather than reading the whole host.
fn default_jobs() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, MAX_DEFAULT_JOBS)
}

pub(crate) enum Outcome {
    Pass,
    Fail(String),
    /// A failure no known-failure list may demote to XFAIL. Reported exactly
    /// like [`Outcome::Fail`]; see [`with_valid_sarif`] for the one thing that
    /// raises it.
    HardFail(String),
    Skip(String),
    /// Expected failure on a case in a known-failure list; does not fail the
    /// suite.
    Xfail(String),
}

/// Run the suite. Returns `Ok(true)` if every selected case passed or was
/// skipped, `Ok(false)` if any failed.
pub fn run(opts: &Options) -> Result<bool> {
    MEM2REG
        .set(opts.mem2reg.clone())
        .map_err(|_| anyhow::anyhow!("internal error: regression suite run more than once"))?;
    let tests_dir = discovery::resolve_tests_dir(opts.tests_dir.as_deref())?;

    let mut cases = discovery::discover(&tests_dir)?;
    cases.retain(|c| opts.frontends.contains(&c.kind.frontend()));
    if let Some(filter) = &opts.filter {
        cases.retain(|c| c.name.contains(filter));
    }

    // The Ghidra checks that are not taint cases are selected before they run: a headless
    // Ghidra analysis is far too expensive to run only to drop from the report.
    // Decided up front because preflight needs to know whether Ghidra is in play.
    let ghidra_checks: Vec<Task<'_>> = [
        (GHIDRA_PROJECT_CASE, Task::GhidraProject),
        (NO_DECOMPILER_CASE, Task::NoDecompiler),
    ]
    .into_iter()
    .filter(|(name, _)| {
        opts.frontends.contains(&Frontend::Pcode)
            && opts.filter.as_ref().is_none_or(|f| name.contains(f))
    })
    .map(|(_, task)| task)
    .collect();
    let ghidra_selected = !ghidra_checks.is_empty();

    // The `apk:*` checks drive `ctadl`, so preflight has to build it for them as
    // well -- `--filter apk` selects no taint cases at all, and without this the
    // binary would never be built and every check would report the internal
    // error from [`ctadl_bin`].
    let apk_selected = opts.frontends.contains(&Frontend::Dex)
        && opts
            .filter
            .as_ref()
            .is_none_or(|f| apk::CHECKS.iter().any(|name| name.contains(f.as_str())));

    // ctadl/dex-reader/jvm-reader are only needed for the matching case kinds.
    if !cases.is_empty() || ghidra_selected || apk_selected {
        preflight(&cases, ghidra_selected, opts.release)?;
    }

    // The jvm-reader and dex-reader checks share the same Java sample sources:
    // jvm-reader exercises the `.class`/`.jar`, dex-reader the `.dex` they
    // compile down to. Resolving them is only worth it when a Java frontend is
    // selected.
    let wants_jvm = opts.frontends.contains(&Frontend::Jvm);
    let wants_dex = opts.frontends.contains(&Frontend::Dex);
    let samples_dir = if wants_jvm || wants_dex {
        resolve_jvm_samples(opts.jvm_samples.as_deref())?
    } else {
        None
    };
    // The APK is read by two independent families: `dex:apk`, which parses it
    // with `dex-reader` alongside the compiled samples, and the `apk:*`
    // end-to-end checks, which only need `ctadl`. So it is resolved for `dex`
    // alone, whether or not the Java samples resolved: the `apk:*` checks must
    // not vanish on a machine with no sample sources.
    let dex_apk = if wants_dex {
        resolve_dex_apk(opts.dex_apk.as_deref())?
    } else {
        None
    };
    let wants_cil = opts.frontends.contains(&Frontend::Cil);
    let (cil_goldens, cecil_src, cil_fixtures) = if wants_cil {
        let goldens = cil::resolve_goldens(opts.cil_goldens.as_deref())?;
        // Only for a Cecil checkout cloned by hand into its `extern/cecil`.
        let cil_dir = cil::resolve_cil_dir(None)?;
        let cecil = cil::resolve_cecil_src(opts.cecil_src.as_deref(), cil_dir.as_deref())?;
        let fixtures = cil::resolve_fixtures(opts.cil_fixtures.as_deref())?;
        (goldens, cecil, fixtures)
    } else {
        (None, None, None)
    };

    // Assemble every independent unit of work, in report order. The pool below
    // preserves that order regardless of which worker finishes first.
    let mut tasks: Vec<Task<'_>> = cases.iter().map(Task::Case).collect();
    let java_cases = tests_dir.join("java");
    if let Some(samples) = samples_dir.as_deref().filter(|_| wants_jvm) {
        tasks.push(Task::JvmChecks {
            samples,
            cases: Some(java_cases.as_path()).filter(|dir| dir.is_dir()),
        });
    }
    if let Some(samples) = samples_dir.as_deref().filter(|_| wants_dex) {
        tasks.push(Task::DexChecks {
            samples,
            apk: dex_apk.as_deref(),
        });
    }
    if let Some(apk) = dex_apk.as_deref().filter(|_| wants_dex) {
        tasks.push(Task::ApkChecks { apk });
        tasks.push(Task::ApkIndexCheck { apk });
    }
    // Each self-skips when Ghidra or a C compiler is unavailable (both are guaranteed
    // under the Nix regression env), so they are cheap to always attempt.
    tasks.extend(ghidra_checks);
    // Always queued when `cil` is selected, so a missing corpus or CecilDump
    // reports as a Skip rather than vanishing from the report.
    if wants_cil {
        tasks.push(Task::CilChecks {
            goldens: cil_goldens.as_deref(),
            cecil: cecil_src.as_deref(),
            fixtures: cil_fixtures.as_deref(),
        });
        tasks.push(Task::CilFrontend {
            goldens: cil_goldens.as_deref(),
            cecil: cecil_src.as_deref(),
            fixtures: cil_fixtures.as_deref(),
        });
    }

    // More workers than tasks would just create idle scratch homes; no tasks at
    // all means no workers, and the empty report below reports the selection.
    let jobs = opts.jobs.unwrap_or_else(default_jobs).min(tasks.len());
    let (results, mut timings) = run_tasks(&tasks, opts, jobs)?;

    if results.is_empty() {
        bail!("no test cases selected ({})", describe_selection(opts));
    }

    println!(
        "Ran {} regression case(s) (tests from {}, {}, {jobs} job(s))",
        results.len(),
        tests_dir.display(),
        describe_selection(opts)
    );

    let (mut passed, mut skipped, mut failures, mut xfails) = (0, 0, 0, 0);
    for (name, outcome) in &results {
        match outcome {
            Outcome::Pass => {
                passed += 1;
                println!("  PASS  {name}");
            }
            Outcome::Skip(why) => {
                skipped += 1;
                println!("  SKIP  {name}  ({why})");
            }
            Outcome::Fail(why) | Outcome::HardFail(why) => {
                failures += 1;
                println!(
                    "  FAIL  {name}\n        {}",
                    why.replace('\n', "\n        ")
                );
            }
            Outcome::Xfail(why) => {
                xfails += 1;
                println!(
                    "  XFAIL {name}\n        {}",
                    why.replace('\n', "\n        ")
                );
            }
        }
    }

    println!(
        "\n{passed} passed, {skipped} skipped, {failures} failed, {xfails} xfail of {} case(s)",
        results.len()
    );
    timings.sort_by_key(|(_, elapsed)| std::cmp::Reverse(*elapsed));
    let slowest: Vec<String> = timings
        .iter()
        .take(SLOWEST_SHOWN)
        .map(|(label, elapsed)| format!("{label} {:.1}s", elapsed.as_secs_f64()))
        .collect();
    println!("Slowest: {}", slowest.join(", "));
    println!("Scratch root: {}", run_root().display());
    let paths_equal = match &opts.compare_paths {
        Some(baseline) => compare_paths(baseline, &run_root())?,
        None => true,
    };
    let sql_agrees = diff_sql::check(&run_root(), &ctadl_bin()?)?;
    Ok(failures == 0 && paths_equal && sql_agrees)
}

/// Compares the admissible path set of every index under `run` with the same case's under
/// `baseline`, both scratch roots of a regression run, and prints each difference. Returns
/// whether they all agree.
///
/// Both files are read through the current `facts::Path` parser, so an older run's paths are
/// compared in today's normal form. This is the check that makes "no changed answers" mean
/// something across a change to the IR's statements: the labeling does not depend on how a
/// path is spelled, but the admissible set is built from program paths, so it can.
pub fn compare_paths(baseline: &Path, run: &Path) -> Result<bool> {
    use ctadl_ascent::facts::{Path as FactPath, schema};
    fn indexes(root: &Path) -> Result<BTreeMap<PathBuf, PathBuf>> {
        let mut out = BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries {
                let path = entry?.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.file_name() == Some(schema::paths::FILENAME.as_ref()) {
                    let index = path.parent().expect("a file has a parent").to_path_buf();
                    let rel = index.strip_prefix(root).unwrap_or(&index).to_path_buf();
                    out.insert(rel, index);
                }
            }
        }
        Ok(out)
    }
    // Sorted and deduplicated: parsing normalizes, so two spellings in an older run can load
    // as one path, and the comparison is of sets.
    let load = |dir: &Path| -> Result<Vec<String>> {
        let mut paths: Vec<String> = schema::paths::try_load(dir)?
            .into_iter()
            .map(|(p,): (FactPath,)| p.to_dot_string())
            .collect();
        paths.sort_unstable();
        paths.dedup();
        Ok(paths)
    };
    let base = indexes(baseline)?;
    let ours = indexes(run)?;
    let mut equal = true;
    let mut compared = 0;
    for (rel, dir) in &ours {
        let Some(base_dir) = base.get(rel) else {
            println!("  PATHS new index, no baseline: {}", rel.display());
            continue;
        };
        compared += 1;
        let (a, b) = (load(base_dir)?, load(dir)?);
        let (mut lost, mut gained) = (Vec::new(), Vec::new());
        for d in multiset_diff::multiset_diff(&a, &b, String::cmp) {
            let side = if d.count_a > d.count_b {
                &mut lost
            } else {
                &mut gained
            };
            if side.len() < PATH_DELTAS_SHOWN {
                side.push(d.row);
            }
        }
        if !lost.is_empty() || !gained.is_empty() {
            equal = false;
            println!(
                "  PATHS differ: {} ({} vs {} paths)\n        lost: {lost:?}\n        gained: {gained:?}",
                rel.display(),
                a.len(),
                b.len()
            );
        }
    }
    println!(
        "Compared the path sets of {compared} index(es) against {}: {}",
        baseline.display(),
        if equal { "all equal" } else { "DIFFERENT" }
    );
    Ok(equal)
}

/// How many lost and how many gained paths [`compare_paths`] prints for one index.
const PATH_DELTAS_SHOWN: usize = 8;

/// How many of the slowest tasks the report names, so a slow case is noticed before it is the
/// one that sets the suite's wall clock.
const SLOWEST_SHOWN: usize = 8;

/// One independent unit of work. Each yields zero or more report entries.
///
/// The reader checks are single tasks rather than one per check: they share the
/// compiled samples, so splitting them would recompile the same sources N times.
enum Task<'a> {
    Case(&'a TestCase),
    JvmChecks {
        samples: &'a Path,
        cases: Option<&'a Path>,
    },
    DexChecks {
        samples: &'a Path,
        apk: Option<&'a Path>,
    },
    /// End-to-end checks driving `ctadl` over a real-world Android app; see
    /// [`crate::apk`]. Separate from [`Task::DexChecks`] even though both read
    /// the same APK: those parse it with `dex-reader`, these import it with the
    /// analyzer, and only the former needs the Java toolchain.
    ApkChecks {
        apk: &'a Path,
    },
    /// `apk:manifest-and-intents`, which indexes the app; see [`apk::run_index_check`].
    ApkIndexCheck {
        apk: &'a Path,
    },
    /// cil-reader's Cecil parity checks; see [`crate::cil`].
    CilChecks {
        goldens: Option<&'a Path>,
        cecil: Option<&'a Path>,
        fixtures: Option<&'a Path>,
    },
    /// `cil:frontend`; see [`cil::frontend_check`].
    CilFrontend {
        goldens: Option<&'a Path>,
        cecil: Option<&'a Path>,
        fixtures: Option<&'a Path>,
    },
    /// Ghidra existing-project smoke check: drive the pcode importer against an
    /// *existing* Ghidra project (not a fresh binary).
    GhidraProject,
    /// `Pcode:NoDecompiler`; see [`run_no_decompiler_check`].
    NoDecompiler,
}

impl Task<'_> {
    /// Whether workers take this task before the single cases. These each run many checks or one
    /// long one, so started last they would run on after everything else had finished.
    fn is_long(&self) -> bool {
        !matches!(self, Task::Case(_))
    }

    /// The task's name in the timing summary.
    fn label(&self) -> String {
        match self {
            Task::Case(case) => case.name.clone(),
            Task::JvmChecks { .. } => "jvm checks".to_string(),
            Task::DexChecks { .. } => "dex checks".to_string(),
            Task::ApkChecks { .. } => "apk checks".to_string(),
            Task::ApkIndexCheck { .. } => "apk index check".to_string(),
            Task::CilChecks { .. } => "cil checks".to_string(),
            Task::CilFrontend { .. } => "cil:frontend".to_string(),
            Task::GhidraProject => GHIDRA_PROJECT_CASE.to_string(),
            Task::NoDecompiler => NO_DECOMPILER_CASE.to_string(),
        }
    }

    /// Run this task to completion. Infrastructure failures (analyzer crashed,
    /// tool missing, etc.) are reported as failed entries rather than propagated,
    /// so one broken case never aborts the run.
    fn run(&self, worker: &Worker, opts: &Options) -> Vec<(String, Outcome)> {
        match self {
            Task::Case(case) => {
                let outcome =
                    run_case(case, worker).unwrap_or_else(|err| Outcome::Fail(format!("{err:#}")));
                let mut outcome = apply_xfail_allowlists(&case.name, outcome);
                if let Some(policy) = &opts.mem2reg {
                    outcome = explain_lost_flow(&scratch_path(&case.name), policy, outcome);
                }
                vec![(case.name.clone(), outcome)]
            }
            Task::JvmChecks { samples, cases } => {
                let results = scratch_dir("jvm")
                    .and_then(|work| jvm::run_checks(samples, *cases, &work))
                    .unwrap_or_else(|err| {
                        vec![("jvm".to_string(), Outcome::Fail(format!("{err:#}")))]
                    });
                retain_filtered(results, opts)
            }
            Task::DexChecks { samples, apk } => {
                let results = scratch_dir("dex")
                    .and_then(|work| dex::run_checks(samples, *apk, &work))
                    .unwrap_or_else(|err| {
                        vec![("dex".to_string(), Outcome::Fail(format!("{err:#}")))]
                    });
                retain_filtered(results, opts)
            }
            Task::ApkChecks { apk } => {
                let results = scratch_dir("apk")
                    .and_then(|work| apk::run_checks(apk, &work))
                    .unwrap_or_else(|err| {
                        vec![("apk:import".to_string(), Outcome::Fail(format!("{err:#}")))]
                    });
                retain_filtered(results, opts)
            }
            Task::ApkIndexCheck { apk } => {
                let results = scratch_dir("apk-index")
                    .and_then(|work| apk::run_index_check(apk, &work))
                    .unwrap_or_else(|err| {
                        vec![(
                            "apk:manifest-and-intents".to_string(),
                            Outcome::Fail(format!("{err:#}")),
                        )]
                    });
                retain_filtered(results, opts)
            }
            Task::CilChecks {
                goldens,
                cecil,
                fixtures,
            } => {
                let results = scratch_dir("cil")
                    .and_then(|work| cil::run_checks(*goldens, *cecil, *fixtures, &work))
                    .unwrap_or_else(|err| {
                        vec![("cil".to_string(), Outcome::Fail(format!("{err:#}")))]
                    });
                retain_filtered(results, opts)
            }
            Task::CilFrontend {
                goldens,
                cecil,
                fixtures,
            } => {
                let results = scratch_dir("cil-frontend")
                    .and_then(|work| cil::frontend_check(*goldens, *cecil, *fixtures, &work))
                    .unwrap_or_else(|err| {
                        vec![(
                            "cil:frontend".to_string(),
                            Outcome::Fail(format!("{err:#}")),
                        )]
                    });
                retain_filtered(results, opts)
            }
            Task::GhidraProject => {
                let (name, outcome) = run_ghidra_project_check(worker).unwrap_or_else(|err| {
                    (
                        GHIDRA_PROJECT_CASE.to_string(),
                        Outcome::Fail(format!("{err:#}")),
                    )
                });
                vec![(name, outcome)]
            }
            Task::NoDecompiler => {
                let outcome = run_no_decompiler_check(worker)
                    .unwrap_or_else(|err| Outcome::Fail(format!("{err:#}")));
                vec![(NO_DECOMPILER_CASE.to_string(), outcome)]
            }
        }
    }
}

/// Apply `--filter` to reader-check results. Unlike the taint cases, these names
/// are only known once the checks have run, so they are filtered on the way out.
fn retain_filtered(mut results: Vec<(String, Outcome)>, opts: &Options) -> Vec<(String, Outcome)> {
    if let Some(filter) = &opts.filter {
        results.retain(|(name, _)| name.contains(filter));
    }
    results
}

/// Run `tasks` across `jobs` workers, returning every result in task order, and how long each
/// task took.
///
/// Each worker pulls the next unclaimed task until the list is exhausted, so a
/// slow case (a Ghidra import) never blocks the queue behind it. The long tasks
/// ([`Task::is_long`]) are pulled first, so the suite does not end waiting on one
/// that started late. Results are
/// tagged with their task index and sorted at the end rather than appended as
/// they land, so the report reads identically no matter who finished first.
fn run_tasks(
    tasks: &[Task<'_>],
    opts: &Options,
    jobs: usize,
) -> Result<(Vec<(String, Outcome)>, Vec<(String, Duration)>)> {
    let workers = (0..jobs).map(Worker::new).collect::<Result<Vec<_>>>()?;

    let mut order: Vec<usize> = (0..tasks.len()).collect();
    order.sort_by_key(|&index| !tasks[index].is_long());
    let order = &order;
    let next = &AtomicUsize::new(0);
    let results = &Mutex::new(Vec::new());

    std::thread::scope(|scope| {
        for worker in &workers {
            scope.spawn(move || {
                loop {
                    let Some(&index) = order.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    let task = &tasks[index];
                    let start = Instant::now();
                    let outcomes = task.run(worker, opts);
                    let elapsed = start.elapsed();
                    // Held only to push a finished result; no test work happens
                    // under the lock.
                    results.lock().unwrap().push((index, outcomes, elapsed));
                }
            });
        }
    });

    let mut collected = std::mem::take(&mut *results.lock().unwrap());
    collected.sort_by_key(|(index, _, _)| *index);
    let timings = collected
        .iter()
        .map(|(index, _, elapsed)| (tasks[*index].label(), *elapsed))
        .collect();
    let outcomes = collected
        .into_iter()
        .flat_map(|(_, outcomes, _)| outcomes)
        .collect();
    Ok((outcomes, timings))
}

/// Human-readable summary of what `--frontend`/`--filter` selected, so a short
/// run is never mistaken for a full one.
fn describe_selection(opts: &Options) -> String {
    let frontends: Vec<&str> = opts.frontends.iter().map(|f| f.as_str()).collect();
    let mut desc = if frontends.len() == Frontend::ALL.len() {
        "all frontends".to_string()
    } else {
        format!("frontends: {}", frontends.join(", "))
    };
    if let Some(filter) = &opts.filter {
        desc.push_str(&format!("; filter: {filter}"));
    }
    desc
}

/// Locate the jvm-reader sample sources. With no override, look where the crate
/// lives relative to the repo root (`cargo xtask`) or the nightly cwd.
fn resolve_jvm_samples(override_dir: Option<&Path>) -> Result<Option<PathBuf>> {
    if let Some(dir) = override_dir {
        return Ok(Some(std::fs::canonicalize(dir).with_context(|| {
            format!("failed to canonicalize {}", dir.display())
        })?));
    }
    [
        "readers/jvm-reader/tests/sample",
        "../readers/jvm-reader/tests/sample",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|p| p.is_dir())
    .map(|p| std::fs::canonicalize(&p))
    .transpose()
    .with_context(|| "failed to canonicalize jvm sample directory")
}

/// Locate the real-world APK xtask owns for the dex-reader smoke test. With no
/// override, look where it lives relative to the repo root or the nightly cwd.
fn resolve_dex_apk(override_path: Option<&Path>) -> Result<Option<PathBuf>> {
    if let Some(path) = override_path {
        return Ok(Some(std::fs::canonicalize(path).with_context(|| {
            format!("failed to canonicalize {}", path.display())
        })?));
    }
    [
        "xtask/tests/dex/com.noto_54.apk",
        "../xtask/tests/dex/com.noto_54.apk",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|p| p.is_file())
    .map(|p| std::fs::canonicalize(&p))
    .transpose()
    .with_context(|| "failed to canonicalize dex apk path")
}

/// Ensure the executables needed for the selected cases are available.
///
/// Runs once, single-threaded, before any worker starts. It (re)builds the `ctadl` binary from
/// current source and records its path, so it's not stale. The reader programs
/// (`dex-reader`/`jvm-reader`) are cargo *examples* rather than bins, so that they stay out of the
/// distro; they come from `PATH` (the Nix `testEnv` builds them) and are still just
/// presence-checked here. To supply them by hand: `cargo build --example dex-reader` and put
/// `target/debug/examples` on `PATH`.
fn preflight(cases: &[TestCase], ghidra_selected: bool, release: bool) -> Result<()> {
    let bin = prebuilt_ctadl()?.map_or_else(|| build_ctadl(release), Ok)?;
    // First (and only) writer; a later worker reading it back via `ctadl_bin`
    // sees this value.
    CTADL_BIN
        .set(bin)
        .map_err(|_| anyhow::anyhow!("internal error: ctadl binary built more than once"))?;
    // A JNI case builds both halves of the boundary, so it needs the dex toolchain
    // (javac/dx/dex-reader) *and* Ghidra, exactly as the dex and pcode cases do.
    let needs_jni = cases.iter().any(|c| matches!(c.kind, Kind::Jni { .. }));
    let needs_dex = needs_jni || cases.iter().any(|c| matches!(c.kind, Kind::Dex { .. }));
    let needs_jvm = cases.iter().any(|c| matches!(c.kind, Kind::Jvm { .. }));
    let needs_pcode = ghidra_selected
        || needs_jni
        || cases
            .iter()
            .any(|c| matches!(c.kind, Kind::Pcode { .. } | Kind::PcodeFacts { .. }));
    if needs_dex && exec::which("dex-reader").is_none() {
        bail!("`dex-reader` not found on PATH");
    }
    if needs_jvm && exec::which("jvm-reader").is_none() {
        bail!("`jvm-reader` not found on PATH");
    }
    if needs_pcode {
        preflight_java()?;
    }
    // Every taint case validates the SARIF it emits; resolve the validator here
    // so the "not available" notice is printed once rather than per case.
    sarif::preflight();
    Ok(())
}

/// Fold `checksarif`'s verdict on the SARIF a case emitted into that case's
/// outcome.
///
/// SARIF that does not validate is a defect of its own, so it fails the case
/// even when the taint assertions were satisfied -- a consumer cannot read a log
/// it cannot parse, however good the answer inside it is. It fails as
/// [`Outcome::HardFail`] so [`apply_xfail_allowlists`] cannot turn it into an
/// XFAIL: the allowlists exist for a frontend's taint precision, which this
/// says nothing about.
fn with_valid_sarif(work: &Path, files: &[&Path], outcome: Outcome) -> Result<Outcome> {
    let Some(why) = sarif::validate(work, files)? else {
        return Ok(outcome);
    };
    // Both verdicts are worth reading: the taint failure says what the analyzer
    // concluded, the validation failure says the log it wrote is malformed.
    Ok(match outcome {
        Outcome::Fail(prior) | Outcome::HardFail(prior) => {
            Outcome::HardFail(format!("{prior}\n{why}"))
        }
        Outcome::Skip(prior) => Outcome::HardFail(format!("(case would SKIP: {prior})\n{why}")),
        _ => Outcome::HardFail(why),
    })
}

/// Fail fast when the JDK that Ghidra needs is missing or unusable.
///
/// The pcode cases drive Ghidra, whose launcher probes for a JDK before doing
/// any work. On a Mac with no JDK installed, `/usr/bin/java` is Apple's stub:
/// `java -version` exits non-zero with "Unable to locate a Java Runtime", but
/// the probe Ghidra actually runs (`java -XshowSettings:properties -version`)
/// *spins forever* instead of failing. `analyzeHeadless` then hangs with no
/// output and no timeout, which reads as a wedged suite rather than a missing
/// dependency. One cheap, bounded probe here turns that into a real error.
fn preflight_java() -> Result<()> {
    let java = exec::which("java").context(
        "`java` not found on PATH, but the pcode frontend needs a JDK to run Ghidra.\n\
         Enter the dev shell (`nix develop`), which supplies one.",
    )?;

    let mut cmd = Command::new(&java);
    cmd.arg("-version");
    let out = exec::run_with_timeout(cmd, "java -version", Duration::from_secs(30))?;
    if out.status.success() {
        return Ok(());
    }

    // The stub is the overwhelmingly likely reason to get here on macOS, and its
    // message is the one that explains the situation, so surface it verbatim.
    let stderr = String::from_utf8_lossy(&out.stderr);
    bail!(
        "`{}` is not a usable JDK, but the pcode frontend needs one to run Ghidra.\n\
         It exited {} with:\n  {}\n\
         On macOS this is usually Apple's `/usr/bin/java` stub with no JDK behind it;\n\
         Ghidra's own JDK probe hangs forever on it rather than failing.\n\
         Enter the dev shell (`nix develop`), which supplies a JDK.",
        java.display(),
        out.status
            .code()
            .map_or_else(|| "on a signal".to_string(), |c| c.to_string()),
        stderr.trim().replace('\n', "\n  "),
    );
}

/// Convert a failure to XFAIL when the case is in a frontend's known-failure list
/// ([`LUA_XFAIL`], [`PHP_KNOWN_FAILURES`], [`JVM_KNOWN_FAILURES`], [`C_KNOWN_FAILURES`],
/// [`PCODE_KNOWN_FAILURES`], [`CIL_KNOWN_FAILURES`]) or in [`TRIAGE_PENDING`], leaving passes,
/// skips, and enforced failures untouched. Applied to every case so a maturing
/// frontend's known gaps keep the suite green without hiding regressions in the
/// cases that are enforced.
fn apply_xfail_allowlists(name: &str, outcome: Outcome) -> Outcome {
    match outcome {
        Outcome::Fail(why)
            if [
                LUA_XFAIL,
                PHP_KNOWN_FAILURES,
                JVM_KNOWN_FAILURES,
                C_KNOWN_FAILURES,
                PCODE_KNOWN_FAILURES,
                CIL_KNOWN_FAILURES,
            ]
            .iter()
            .any(|list| list.contains(&name)) =>
        {
            Outcome::Xfail(why)
        }
        Outcome::Fail(why) => match triage_pending(name) {
            Some((phase, _)) => Outcome::Xfail(format!("triage: phase {phase}: {why}")),
            None => Outcome::Fail(why),
        },
        other => other,
    }
}

/// Judges a failed case run under `--mem2reg <policy>` by the notifications its indexes wrote.
///
/// A policy like `full:0` is expected to lose flows, and `ctadl index` names each function it
/// promoted in a way that may lose them with a `STACK_SLOTS_PROMOTED_FULLY` notification in its
/// `notifications.sarif`. A lost flow is then an XFAIL that lists their texts. A lost flow with
/// no such notification under `work` is a FAIL: the index missed a function it should have
/// named. Other notifications explain no lost flow. The check is per case, not per flow: it does
/// not match a notification to the function the flow went through.
fn explain_lost_flow(work: &Path, policy: &str, outcome: Outcome) -> Outcome {
    let Outcome::Fail(why) = outcome else {
        return outcome;
    };
    let mut lines = BTreeSet::new();
    if let Err(err) = index_notifications(work, &mut lines) {
        return Outcome::Fail(format!("{why}\nreading notifications: {err:#}"));
    }
    if lines.is_empty() {
        return Outcome::Fail(format!(
            "{why}\nlost under --mem2reg {policy}, and no index notification names a function \
             promoted fully"
        ));
    }
    let lines: Vec<String> = lines.into_iter().collect();
    Outcome::Xfail(format!(
        "{why}\nlost under --mem2reg {policy}; the index notifications:\n  {}",
        lines.join("\n  ")
    ))
}

/// Adds the text of each `STACK_SLOTS_PROMOTED_FULLY` notification in every
/// `notifications.sarif` under `dir`, the case's scratch directory, which holds each project the
/// case indexed.
fn index_notifications(dir: &Path, lines: &mut BTreeSet<String>) -> Result<()> {
    let found = Notifications::load(dir)
        .with_context(|| format!("reading {}", dir.join(NOTIFICATIONS_FILE).display()))?;
    lines.extend(
        found
            .of(&STACK_SLOTS_PROMOTED_FULLY)
            .map(|n| notifications::text(n).to_string()),
    );
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            index_notifications(&path, lines)?;
        }
    }
    Ok(())
}

fn run_case(case: &TestCase, worker: &Worker) -> Result<Outcome> {
    match &case.kind {
        Kind::Python {
            source,
            models,
            sidecar,
            interpreter,
            version,
        } => run_python(
            &case.name,
            source,
            models,
            sidecar.as_deref(),
            interpreter.as_deref(),
            version.as_deref(),
        ),
        Kind::Dex {
            java,
            config,
            models,
        } => run_dex(&case.name, java, config, models),
        Kind::Jvm {
            java,
            config,
            models,
        } => run_jvm(&case.name, java, config, models),
        Kind::Pcode {
            source,
            query,
            models,
        } => run_pcode(&case.name, source, query, models, worker),
        Kind::PcodeFacts { source } => run_pcode_facts(&case.name, source, worker),
        Kind::C {
            source,
            query,
            models,
        } => run_c(&case.name, source, query, models),
        Kind::Lua {
            source,
            query,
            models,
        } => run_lua(&case.name, source, query, models),
        Kind::Php {
            source,
            query,
            models,
            sidecar,
        } => run_php(&case.name, source, query, models, sidecar.as_deref()),
        Kind::Jni {
            java,
            native,
            config,
            models,
            bridge,
            packaging,
            abi,
            untyped,
        } => run_jni(
            &case.name,
            java,
            native,
            config,
            models,
            bridge.as_deref(),
            JniBuild {
                packaging: *packaging,
                abi,
                untyped: *untyped,
            },
            worker,
        ),
        Kind::AndroidIcc { spec } => run_android_icc(&case.name, spec),
        Kind::Cil {
            source,
            config,
            models,
        } => run_cil(&case.name, source, config, models.as_deref()),
    }
}

// --- CIL --------------------------------------------------------------------

/// Run one C# case (see [`crate::cil::cases`]): compile it, import it through the CIL
/// frontend, index, query with the model its config implies (plus `models`, the case's own
/// rules, if it has any), and judge the code flows by the sink functions they end in and the
/// source lines they reach.
fn run_cil(name: &str, source: &Path, config: &Path, models: Option<&Path>) -> Result<Outcome> {
    use crate::cil::cases;
    let Some(dotnet) = cases::dotnet() else {
        return Ok(Outcome::Skip(
            "`dotnet` not on PATH (the dev shell provides it)".to_string(),
        ));
    };
    let work = scratch_dir(name)?;
    let state = work.join("state");
    std::fs::create_dir_all(&state)?;
    let cfg = cases::read_config(config)?;
    let artifact = cases::compile(&dotnet, source, &work, &work.join("out"))?;
    let model = work.join("query.ctadl");
    std::fs::write(&model, cases::query_model(&cfg))?;
    let model = model.to_string_lossy().into_owned();
    let mut model_args = vec!["-m", &model];
    let extra = models.map(|m| m.to_string_lossy().into_owned());
    if let Some(extra) = &extra {
        model_args.extend(["-m", extra.as_str()]);
    }
    let project = name.replace(':', "_");
    let sarif = work.join("output.sarif");
    run_ctadl(
        &work,
        &state,
        &[
            "import",
            "-l",
            "cil",
            "--name",
            &project,
            &artifact.to_string_lossy(),
        ],
    )?;
    run_ctadl(&work, &state, &["index", &project])?;
    run_ctadl(
        &work,
        &state,
        &[
            &["query", &project][..],
            &model_args,
            &["-o", &sarif.to_string_lossy()],
        ]
        .concat(),
    )?;
    let outcome = cases::check(&cfg, &sarif)?;
    with_valid_sarif(&work, &[&sarif], outcome)
}

fn run_android_icc(name: &str, spec_path: &Path) -> Result<Outcome> {
    let spec = android_icc::load_spec(spec_path)?;
    let (apk, model) = android_icc::resolve_paths(spec_path, &spec);
    let Some(apk) = apk else {
        return Ok(Outcome::Skip(format!(
            "{} is not set; the Nix dev shell provides the benchmark APKs",
            android_icc::APKS_ENV
        )));
    };
    if !apk.is_file() {
        return Ok(Outcome::Skip(format!(
            "APK fixture not found at {}",
            apk.display()
        )));
    }
    if !model.is_file() {
        return Ok(Outcome::Skip(format!(
            "model file not found at {}; provide the expected-answer model",
            model.display()
        )));
    }

    let work = scratch_dir(name)?;
    let state = work.join("state");
    std::fs::create_dir_all(&state)?;
    let project = format!("{name}_project").replace(':', "_");
    let sarif = work.join("out.sarif");

    run_ctadl(
        &work,
        &state,
        &[
            "import",
            "--language",
            "apk",
            "--no-native-libs",
            "--name",
            &project,
            &apk.to_string_lossy(),
        ],
    )?;
    run_ctadl(&work, &state, &["index", &project])?;
    run_ctadl(
        &work,
        &state,
        &[
            "query",
            &project,
            "-m",
            &model.to_string_lossy(),
            "-o",
            &sarif.to_string_lossy(),
        ],
    )?;

    let index_dir = state
        .join("ctadl")
        .join("projects")
        .join(&project)
        .join("index");
    let outcome = match android_icc::check_intent_pairs(&index_dir, spec.expected_intent_pairs) {
        Ok(()) => android_icc::check_sarif(&spec, &sarif)?,
        Err(err) => Outcome::Fail(format!("{err:#}")),
    };
    let outcome = match (spec.status, outcome) {
        (android_icc::CaseStatus::Pass, outcome) => outcome,
        (_, Outcome::Pass) => Outcome::Fail(format!(
            "case is marked {:?}, but it now passes; update the Android ICC expected status",
            spec.status
        )),
        (_, Outcome::Fail(why)) => Outcome::Xfail(why),
        (_, other) => other,
    };
    with_valid_sarif(&work, &[&sarif], outcome)
}

// --- DEX / Java -----------------------------------------------------------

fn run_dex(name: &str, java: &Path, config: &Path, models: &Path) -> Result<Outcome> {
    let work = scratch_dir(name)?;
    let state = work.join("state");
    std::fs::create_dir_all(&state)?;

    let dex = compile_dex(&work, java, name)?;

    // Analyze: import / index / query. The check reads the query's code flows -- see
    // `check_flow_case`.
    let project = format!("{name}_test");
    let sarif = work.join(format!("{name}_output.sarif"));
    run_ctadl(
        &work,
        &state,
        &["import", "--name", &project, &dex_arg(&dex)],
    )?;
    run_ctadl(&work, &state, &["index", &project])?;
    run_ctadl(
        &work,
        &state,
        &[
            "query",
            &project,
            "-m",
            &models.to_string_lossy(),
            "-o",
            &sarif.to_string_lossy(),
        ],
    )?;

    // Build the offset -> line map.
    let linemap = work.join(format!("{name}_linemap.json"));
    let mut reader = Command::new("dex-reader");
    reader
        .current_dir(&work)
        .arg(&dex)
        .arg("--linemap-json")
        .arg(&linemap);
    exec::run_checked(reader, "dex-reader")?;

    let outcome = check_flow_case(config, &sarif, &linemap)?;
    with_valid_sarif(&work, &[&sarif], outcome)
}

/// Compile `java` to `work/<stem>.dex`, with `work` as the scratch cwd.
///
/// Only this source is copied into `work`, so the `*.class` set handed to `dx`
/// cannot pick up an unrelated class.
fn compile_dex(work: &Path, java: &Path, stem: &str) -> Result<PathBuf> {
    let src = work.join(format!("{stem}.java"));
    std::fs::copy(java, &src)
        .with_context(|| format!("failed to copy {} into scratch dir", java.display()))?;

    let mut javac = Command::new("javac");
    javac
        .current_dir(work)
        .args(["--release", "8", "-encoding", "UTF-8"])
        .arg(&src);
    exec::run_checked(javac, "javac")?;

    let classes = class_files(work)?;
    if classes.is_empty() {
        bail!("javac produced no .class files");
    }
    let dex = work.join(format!("{stem}.dex"));
    let mut dx = Command::new("dx");
    dx.current_dir(work)
        .arg("--dex")
        .arg(format!("--output={}", dex.display()));
    // `dx` derives the package path from the class file path, so pass bare file
    // names (relative to the scratch cwd) rather than absolute paths.
    for class in &classes {
        dx.arg(class.file_name().context("class file has no name")?);
    }
    exec::run_checked(dx, "dx")?;
    Ok(dex)
}

// --- JVM / Java -----------------------------------------------------------

fn run_jvm(case_name: &str, java: &Path, config: &Path, models: &Path) -> Result<Outcome> {
    for tool in ["javac", "jar"] {
        if exec::which(tool).is_none() {
            return Ok(Outcome::Skip(format!("`{tool}` not on PATH")));
        }
    }

    let stem = java
        .file_stem()
        .and_then(|s| s.to_str())
        .with_context(|| format!("bad java file name {}", java.display()))?;

    let work = scratch_dir(case_name)?;
    let state = work.join("state");
    std::fs::create_dir_all(&state)?;

    // Compile to a JAR inside the scratch dir. We copy only this source so the
    // class output cannot pick up unrelated classes.
    let src = work.join(format!("{stem}.java"));
    std::fs::copy(java, &src)
        .with_context(|| format!("failed to copy {} into scratch dir", java.display()))?;

    let class_dir = work.join("classes");
    std::fs::create_dir_all(&class_dir)?;

    let mut javac = Command::new("javac");
    javac
        .current_dir(&work)
        .args(["--release", "8", "-encoding", "UTF-8", "-d"])
        .arg(&class_dir)
        .arg(&src);
    exec::run_checked(javac, "javac")?;

    let jar = work.join(format!("{stem}.jar"));
    let mut jar_cmd = Command::new("jar");
    jar_cmd
        .arg("cf")
        .arg(&jar)
        .arg("-C")
        .arg(&class_dir)
        .arg(".");
    exec::run_checked(jar_cmd, "jar")?;

    // Analyze: import / index / query. See `check_flow_case`.
    let project = format!("{stem}_jvm_test");
    let sarif = work.join(format!("{stem}_output.sarif"));
    run_ctadl(
        &work,
        &state,
        &["import", "--name", &project, &jar_arg(&jar)],
    )?;
    run_ctadl(&work, &state, &["index", &project])?;
    run_ctadl(
        &work,
        &state,
        &[
            "query",
            &project,
            "-m",
            &models.to_string_lossy(),
            "-o",
            &sarif.to_string_lossy(),
        ],
    )?;

    // Build the offset -> line map.
    let linemap = work.join(format!("{stem}_linemap.json"));
    let mut reader = Command::new("jvm-reader");
    reader
        .current_dir(&work)
        .arg("--jar")
        .arg(&jar)
        .arg("--linemap-json")
        .arg(&linemap);
    exec::run_checked(reader, "jvm-reader")?;

    let outcome = check_flow_case(config, &sarif, &linemap)?;
    with_valid_sarif(&work, &[&sarif], outcome)
}

/// DEX/JVM pass criterion, over the code flows of one case's SARIF:
///
///  1. *Code-flow integrity*: a code flow connects a source to a sink.
///     A lines-only check can't see a flow collapsed to its lone source step, because
///     the source line alone satisfies line coverage. Negative cases (`expected_lines`
///     empty) invert this: no such flow may exist.
///  2. *Reached lines*: every `expected_lines` entry is among the lines the code flows
///     visit ([`reached_lines`]).
///  3. *Unexpected lines*: no `unexpected_lines` entry is among the reached lines.
///
/// Every step of every code flow must also say what it should, and every path result carry its
/// labels and ends ([`assertions::check_result_properties`]), in a negative case too.
fn check_flow_case(config: &Path, sarif: &Path, linemap: &Path) -> Result<Outcome> {
    let expected = assertions::read_expected_lines(config)?;
    let unexpected = assertions::read_unexpected_lines(config)?;
    let connects = assertions::codeflow_connects_source_and_sink(sarif)?;
    if let Some(why) = assertions::check_result_properties(sarif)? {
        return Ok(Outcome::Fail(why));
    }

    if expected.is_empty() {
        // Negative case: there must be no traced source -> sink flow. (No reached-line
        // claim to make, so this subsumes any `unexpected_lines`.)
        return Ok(if connects {
            Outcome::Fail(
                "expected no flow, but a code flow connects a source to a sink".to_string(),
            )
        } else {
            Outcome::Pass
        });
    }

    if !connects {
        return Ok(Outcome::Fail(
            "no code flow connects a source to a sink".to_string(),
        ));
    }

    let reached = reached_lines(sarif, linemap)?;

    let missing: Vec<i64> = expected
        .iter()
        .copied()
        .filter(|line| !reached.contains(line))
        .collect();
    if !missing.is_empty() {
        return Ok(Outcome::Fail(format!(
            "expected lines {missing:?} not reached (reached {reached:?}; all of {expected:?} required)"
        )));
    }

    if let Some(why) = assertions::check_unexpected_lines(&unexpected, &reached) {
        return Ok(Outcome::Fail(why));
    }

    Ok(Outcome::Pass)
}

/// The source lines, through the dex or jvm `linemap`, that the code flows of `sarif` visit.
fn reached_lines(sarif: &Path, linemap: &Path) -> Result<BTreeSet<i64>> {
    let entries = assertions::load_linemap(linemap)?;
    Ok(assertions::collect_codeflow_byte_offsets(sarif)?
        .iter()
        .filter_map(|&off| assertions::map_offset_to_line(&entries, off))
        .collect())
}

fn class_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut classes: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("failed to read {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("class"))
        .collect();
    classes.sort();
    Ok(classes)
}

fn dex_arg(dex: &Path) -> String {
    dex.to_string_lossy().into_owned()
}

fn jar_arg(jar: &Path) -> String {
    jar.to_string_lossy().into_owned()
}

/// The file name of `path` without its extension: `libjniflow` for `libjniflow.so`, which is
/// how the APK importer names a library's sub-import.
fn file_stem_of(path: &Path) -> Result<&str> {
    path.file_stem()
        .and_then(|n| n.to_str())
        .with_context(|| format!("path has no usable file name: {}", path.display()))
}

fn file_name_of(path: &Path) -> Result<&str> {
    path.file_name()
        .and_then(|n| n.to_str())
        .with_context(|| format!("path has no usable file name: {}", path.display()))
}

/// Writes a minimal APK: a ZIP whose entries are `(entry name, file on disk)` pairs.
///
/// Enough for the importer, which only reads the central directory and decompresses the
/// entries it recognizes -- it does not care about a manifest, signatures, or alignment.
fn write_apk(dest: &Path, entries: &[(&str, &Path)]) -> Result<()> {
    use std::io::Write;

    let file = std::fs::File::create(dest)
        .with_context(|| format!("failed to create {}", dest.display()))?;
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (entry_name, source) in entries {
        let bytes = std::fs::read(source)
            .with_context(|| format!("failed to read {}", source.display()))?;
        writer
            .start_file(*entry_name, options)
            .with_context(|| format!("failed to start APK entry {entry_name}"))?;
        writer
            .write_all(&bytes)
            .with_context(|| format!("failed to write APK entry {entry_name}"))?;
    }
    writer
        .finish()
        .with_context(|| format!("failed to finish {}", dest.display()))?;
    Ok(())
}

/// Path to the `ctadl` binary that [`build_ctadl`] produced. Set exactly once by
/// [`preflight`] before any worker starts, then read (never written) by the
/// per-case helpers below.
static CTADL_BIN: OnceLock<PathBuf> = OnceLock::new();

/// The freshly built `ctadl` binary the cases run against.
///
/// This deliberately does *not* discover a binary on disk. Scanning
/// `target/{release,debug}` and running whatever exists is a correctness hazard:
/// a stale `target/release/ctadl` from an older commit is silently exercised
/// against current source, so the suite can report all-green while the code under
/// test is actually broken. The only path that can be returned is the one
/// [`build_ctadl`] just built from the current tree, or the one `$CTADL_BIN`
/// names (see [`prebuilt_ctadl`]).
pub(crate) fn ctadl_bin() -> Result<PathBuf> {
    CTADL_BIN.get().cloned().context(
        "internal error: ctadl binary requested before it was built; preflight must run first",
    )
}

/// The `--mem2reg` policy from [`Options::mem2reg`]. Set once by [`run`] before any worker starts.
static MEM2REG: OnceLock<Option<String>> = OnceLock::new();

/// `ctadl <args>` with [`ctadl_bin`]; see [`ctadl_command_with`].
pub(crate) fn ctadl_command<S: AsRef<OsStr>>(args: &[S]) -> Result<Command> {
    Ok(ctadl_command_with(&ctadl_bin()?, args))
}

/// `<ctadl> <args>`. A `ctadl index` is also passed the suite's `--mem2reg` policy, if one was
/// given. Every case spawns `ctadl` through here, so none misses the policy. An inherited
/// `CTADL_STORE` is dropped: cases pick their store with `XDG_STATE_HOME` or `--store`, and the
/// variable would override the former.
pub(crate) fn ctadl_command_with<S: AsRef<OsStr>>(ctadl: &Path, args: &[S]) -> Command {
    let mut cmd = Command::new(ctadl);
    cmd.args(args).env_remove("CTADL_STORE");
    if let Some(Some(policy)) = MEM2REG.get()
        && args.first().is_some_and(|a| a.as_ref() == "index")
    {
        cmd.arg("--mem2reg").arg(policy);
    }
    cmd
}

/// A prebuilt `ctadl` binary to run against, taken from `$CTADL_BIN`.
///
/// The default flow rebuilds `ctadl` from the tree under test so a stale binary
/// can never mask a regression (see [`build_ctadl`]). But some environments have
/// no source tree and no `cargo` to build with -- notably the Nix `regression`
/// check, which runs the prebuilt `xtask` against the `ctadl` that ships in
/// `packages.default`. There, `$CTADL_BIN` points at that binary and we trust it
/// rather than trying (and failing) to compile.
///
/// Returns `Ok(None)` when the variable is unset (the normal build-from-source
/// path) and an error only when it is set but does not name a real file.
pub(crate) fn prebuilt_ctadl() -> Result<Option<PathBuf>> {
    let Some(raw) = std::env::var_os("CTADL_BIN") else {
        return Ok(None);
    };
    let path = PathBuf::from(raw);
    if !path.is_file() {
        bail!(
            "$CTADL_BIN is set to `{}`, but that is not a file",
            path.display()
        );
    }
    println!("Using prebuilt ctadl from $CTADL_BIN: {}", path.display());
    Ok(Some(path))
}

/// Build the `ctadl` binary from the current source tree and return the path to
/// the executable cargo produced.
///
/// The binary is rebuilt in this same invocation, so it is guaranteed to
/// correspond to the tree under test (see [`ctadl_bin`]). We parse cargo's
/// `--message-format=json` stream and take the `executable` path from the `ctadl`
/// compiler-artifact message, so there is no guessing about the profile directory
/// or a `.exe` suffix: cargo tells us exactly where it wrote the binary.
pub(crate) fn build_ctadl(release: bool) -> Result<PathBuf> {
    // `cargo` sets `$CARGO` for the subcommands it spawns (`cargo xtask` is one),
    // so prefer it; fall back to the bare name for a direct `xtask` invocation.
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());

    let profile = if release { "release" } else { "debug" };
    println!("Building ctadl ({profile}) before running the suite...");

    let mut cmd = Command::new(cargo);
    // Run from the workspace root regardless of the caller's cwd. The xtask crate
    // lives at `<root>/xtask`, so its manifest dir's parent is the root.
    //
    // `--workspace` rather than `-p ctadl-ascent`: cargo resolves features across the packages it
    // selects, so a `-p` build can enable different features on a shared dependency, which
    // changes its hash and that of every crate above it, and compile its own copies instead of
    // reusing the workspace build's.
    cmd.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).parent().context(
        "internal error: CARGO_MANIFEST_DIR has no parent; expected `<workspace>/xtask`",
    )?)
    .args([
        "build",
        "--message-format=json",
        "--workspace",
        "--bin",
        "ctadl",
    ]);
    if release {
        cmd.arg("--release");
    }

    // Stream the machine-readable artifact records on stdout for us to parse,
    // while cargo's human-readable progress and any errors flow straight through
    // stderr to the user.
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .context("failed to spawn `cargo build` for the ctadl binary")?;

    let stdout = child
        .stdout
        .take()
        .context("cargo build produced no stdout to read artifacts from")?;

    let mut exe: Option<PathBuf> = None;
    for line in BufReader::new(stdout).lines() {
        let line = line.context("failed to read `cargo build` output")?;
        // cargo emits one JSON object per line; ignore anything unparseable
        // rather than assume the whole stream is JSON.
        let Ok(msg) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        // The `ctadl` binary's compiler-artifact carries the path we want in its
        // (non-null) `executable` field.
        if msg["reason"] == "compiler-artifact"
            && msg["target"]["name"] == "ctadl"
            && let Some(path) = msg["executable"].as_str()
        {
            exe = Some(PathBuf::from(path));
        }
    }

    let status = child
        .wait()
        .context("failed to wait on `cargo build` for the ctadl binary")?;
    if !status.success() {
        bail!(
            "`cargo build --bin ctadl` failed ({})",
            status
                .code()
                .map_or_else(|| "signal".to_string(), |c| c.to_string()),
        );
    }

    exe.context(
        "`cargo build --bin ctadl` reported no executable for the `ctadl` binary\n\
         (expected a compiler-artifact message with a non-null `executable` path)",
    )
}

fn run_ctadl(work: &Path, state: &Path, args: &[&str]) -> Result<()> {
    let mut cmd = ctadl_command(args)?;
    cmd.current_dir(work).env("XDG_STATE_HOME", state);
    exec::run_checked(
        cmd,
        &format!("ctadl {}", args.first().copied().unwrap_or("")),
    )?;
    Ok(())
}

// --- Lua -------------------------------------------------------------------

/// Run one Lua case: import the source through the `lua` frontend, index, query,
/// and check the resulting SARIF.
///
/// Lua is a source-level frontend, so unlike DEX/JVM (bytecode offsets via a
/// linemap) or pcode (instruction addresses via `addr2line`) the SARIF regions
/// carry `startLine` directly. The check therefore reads lines straight from the
/// code-flow steps -- no compilation, linemap, or disassembler in the loop.
///
/// The pass criteria mirror the other frontends (see `check_flow_case`):
///   1. *Code-flow integrity*: a code flow connects a source to a
///      sink. A negative case (`expected_lines` empty) inverts this: no such flow
///      may exist.
///   2. *Reached lines*: every `expected_lines` entry appears among the
///      code-flow `startLine`s.
///   3. *Unexpected lines*: no `unexpected_lines` entry is among them.
///   4. *Steps*: every `expected_steps` message is some code-flow step's.
fn run_lua(name: &str, source: &Path, query: &Path, models: &Path) -> Result<Outcome> {
    let work = scratch_dir(name)?;
    let state = work.join("state");
    std::fs::create_dir_all(&state)?;

    let project = format!("{}_lua", name.replace(':', "_"));
    let sarif = work.join("output.sarif");
    let source_str = source.to_string_lossy();

    run_ctadl(
        &work,
        &state,
        &["import", "-l", "lua", "--name", &project, &source_str],
    )?;
    run_ctadl(&work, &state, &["index", &project])?;
    run_ctadl(
        &work,
        &state,
        &[
            "query",
            &project,
            "-m",
            &models.to_string_lossy(),
            "-o",
            &sarif.to_string_lossy(),
        ],
    )?;

    let expected = assertions::read_expected_lines(query)?;
    let connects = assertions::codeflow_connects_source_and_sink(&sarif)?;
    if let Some(why) = assertions::check_result_properties(&sarif)? {
        return Ok(Outcome::Fail(why));
    }
    if let Some(why) = assertions::check_expected_steps(query, &sarif)? {
        return Ok(Outcome::Fail(why));
    }

    if expected.is_empty() {
        // Negative case: there must be no traced source -> sink flow.
        return Ok(if connects {
            Outcome::Fail(
                "expected no flow, but a code flow connects a source to a sink".to_string(),
            )
        } else {
            Outcome::Pass
        });
    }

    if !connects {
        return Ok(Outcome::Fail(
            "no code flow connects a source to a sink".to_string(),
        ));
    }

    let reached = assertions::collect_codeflow_start_lines(&sarif)?;
    let missing: Vec<i64> = expected
        .iter()
        .copied()
        .filter(|line| !reached.contains(line))
        .collect();
    if !missing.is_empty() {
        return Ok(Outcome::Fail(format!(
            "expected lines {missing:?} not reached (reached {reached:?}; all of {expected:?} required)"
        )));
    }

    let unexpected = assertions::read_unexpected_lines(query)?;
    if let Some(why) = assertions::check_unexpected_lines(&unexpected, &reached) {
        return Ok(Outcome::Fail(why));
    }

    Ok(Outcome::Pass)
}

// --- PHP -------------------------------------------------------------------

/// The sinks the PHP cases' shared models name (`tests/php/*-query.ctadl`): the oracle records
/// flows into no other stubbed function.
const PHP_MODEL_SINKS: &[&str] = &["echo", "exec", "passthru"];

/// Run one PHP case: import the source through the `php` frontend, index, query, and check the
/// reported sink lines against `expected_lines` (every one required) and `unexpected_lines`. A
/// case that expects a flow must have a code flow that connects a source to a sink, and every
/// `expected_steps` message must be some code-flow step's.
///
/// Then, when a `php` is on `PATH` (or in `CTADL_PHP`), run the case for real under the dynamic
/// oracle ([`oracle::php`]): `expected_lines` must be exactly the sink lines the run reached with
/// tainted data, so the case's claims are true and complete for the path that ran, and the flows
/// ctadl reports must match the run's, by [`oracle::compare`].
fn run_php(
    name: &str,
    source: &Path,
    query: &Path,
    models: &Path,
    sidecar: Option<&Path>,
) -> Result<Outcome> {
    let sidecar = oracle::Sidecar::read(sidecar)?;
    let work = scratch_dir(name)?;
    let state = work.join("state");
    std::fs::create_dir_all(&state)?;
    let project = format!("{}_php", name.replace(':', "_"));
    let sarif = work.join("output.sarif");
    let source_str = source.to_string_lossy();

    run_ctadl(
        &work,
        &state,
        &["import", "-l", "php", "--name", &project, &source_str],
    )?;
    run_ctadl(&work, &state, &["index", &project])?;
    run_ctadl(
        &work,
        &state,
        &[
            "query",
            &project,
            "-m",
            &models.to_string_lossy(),
            "-o",
            &sarif.to_string_lossy(),
        ],
    )?;
    if let Some(why) = assertions::check_result_properties(&sarif)? {
        return Ok(Outcome::Fail(why));
    }

    if let Some(why) = assertions::check_expected_steps(query, &sarif)? {
        return Ok(Outcome::Fail(why));
    }

    let expected: BTreeSet<i64> = assertions::read_expected_lines(query)?
        .into_iter()
        .collect();
    if !expected.is_empty() && !assertions::codeflow_connects_source_and_sink(&sarif)? {
        return Ok(Outcome::Fail(
            "no code flow connects a source to a sink".to_string(),
        ));
    }
    let unexpected = assertions::read_unexpected_lines(query)?;
    let reached = assertions::collect_flow_result_lines(&sarif)?;

    if let Some(php) = oracle::php::find_php() {
        let report = oracle::php::run(&php, source, PHP_MODEL_SINKS, &work)?;
        let dynamic: BTreeSet<i64> = report.flows.iter().map(|f| f.sink_line).collect();
        if dynamic != expected {
            return Ok(Outcome::Fail(format!(
                "expected_lines {expected:?} disagree with the PHP oracle, which saw tainted \
                 data reach sinks at {dynamic:?} (status {})",
                report.status
            )));
        }
        let verdict = oracle::compare(&report, &oracle::reported_flows(&sarif)?, &sidecar, None);
        if !matches!(verdict, Outcome::Pass) {
            return Ok(verdict);
        }
    }

    let missing: Vec<i64> = expected.difference(&reached).copied().collect();
    if !missing.is_empty() {
        return Ok(Outcome::Fail(format!(
            "expected sink lines {missing:?} not reported (reported {reached:?}; all of \
             {expected:?} required)"
        )));
    }
    if let Some(why) = assertions::check_unexpected_lines(&unexpected, &reached) {
        return Ok(Outcome::Fail(why));
    }
    Ok(Outcome::Pass)
}

// --- Pcode / C ------------------------------------------------------------

fn run_pcode(
    name: &str,
    source: &Path,
    query: &Path,
    models: &Path,
    worker: &Worker,
) -> Result<Outcome> {
    let work = scratch_dir(name)?;
    let state = work.join("state");
    let outdir = work.join("test-output");
    std::fs::create_dir_all(&state)?;
    std::fs::create_dir_all(&outdir)?;

    let (cc, addr2line) = pick_toolchain("x86_64");

    // Compile to a relocatable object with debug info.
    let obj = outdir.join(format!("{name}.o"));
    let mut compile = Command::new(&cc);
    compile
        .current_dir(&work)
        .args(["-g", "-O0", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&obj);
    exec::run_checked(compile, &cc)?;

    let project = format!("{name}_pcode");
    let sarif = outdir.join(format!("{name}_results.sarif"));
    let obj_str = obj.to_string_lossy().into_owned();
    let pcode_env = &worker.ghidra_env;

    run_ctadl_env(
        &work,
        &state,
        pcode_env,
        &["import", "-l", "pcode", &obj_str, "-n", &project],
    )?;
    run_ctadl_env(&work, &state, pcode_env, &["index", &project])?;
    run_ctadl_env(
        &work,
        &state,
        pcode_env,
        &[
            "query",
            &project,
            "-m",
            &models.to_string_lossy(),
            "-o",
            &sarif.to_string_lossy(),
        ],
    )?;

    let outcome = check_pcode_case(query, &sarif, &obj, &work, &addr2line)?;
    with_valid_sarif(&work, &[&sarif], outcome)
}

/// Compiles `source` and exports it with Ghidra, then checks the facts with
/// [`check_pcode_facts`].
fn run_pcode_facts(name: &str, source: &Path, worker: &Worker) -> Result<Outcome> {
    let work = scratch_dir(name)?;
    let state = work.join("state");
    std::fs::create_dir_all(&state)?;

    let (cc, _) = pick_toolchain("x86_64");
    let obj = work.join("case.o");
    let mut compile = Command::new(&cc);
    compile
        .current_dir(&work)
        .args(["-g", "-O0", "-c"])
        .arg(source)
        .arg("-o")
        .arg(&obj);
    exec::run_checked(compile, &cc)?;

    run_ctadl_env(
        &work,
        &state,
        &worker.ghidra_env,
        &[
            "import",
            "-l",
            "pcode",
            &obj.to_string_lossy(),
            "-n",
            "case",
        ],
    )?;
    check_pcode_facts(&state.join("ctadl/imports/case/facts"))
}

/// Pass criterion for a [`Kind::PcodeFacts`] case: the export gives each of a function's
/// high variables its own id, and the case has some that would share one if ids were names.
///
/// The reader keeps one type per high variable, so variables that share an id share a type,
/// and which one they get depends on the order the export wrote the rows in.
fn check_pcode_facts(facts: &Path) -> Result<Outcome> {
    let mut types: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in fact_rows(facts, "HVAR_TYPE")? {
        if let [hvar, ty] = &row[..] {
            types.entry(hvar.clone()).or_default().insert(ty.clone());
        }
    }
    let several: Vec<_> = types.iter().filter(|(_, tys)| tys.len() > 1).collect();
    if !several.is_empty() {
        return Ok(Outcome::Fail(format!(
            "high variables with several types: {several:?}"
        )));
    }

    // A varnode's name is its high variable's name, a colon and its number.
    let names: BTreeMap<String, String> = fact_rows(facts, "VNODE_NAME")?
        .into_iter()
        .filter_map(|row| match &row[..] {
            [vnode, name] => Some((vnode.clone(), name.rsplit_once(':')?.0.to_string())),
            _ => None,
        })
        .collect();
    // (function, name) -> the types of the high variables of that name.
    let mut by_name: BTreeMap<(String, String), BTreeMap<String, Option<String>>> = BTreeMap::new();
    for row in fact_rows(facts, "VNODE_HVAR")? {
        let [vnode, hvar] = &row[..] else { continue };
        let (Some(name), Some((func, _))) = (names.get(vnode), hvar.split_once(':')) else {
            continue;
        };
        let ty = types.get(hvar).and_then(|tys| tys.first().cloned());
        by_name
            .entry((func.to_string(), name.clone()))
            .or_default()
            .insert(hvar.clone(), ty);
    }
    let shared = by_name
        .values()
        .any(|hvars| hvars.len() > 1 && hvars.values().collect::<BTreeSet<_>>().len() > 1);
    if !shared {
        return Ok(Outcome::Fail(
            "no two high variables of a function share a name and differ in type, so the case \
             does not test what it is for"
                .to_string(),
        ));
    }
    Ok(Outcome::Pass)
}

/// The rows of the table `table` in the facts directory `facts`, gzipped or not.
fn fact_rows(facts: &Path, table: &str) -> Result<Vec<Vec<String>>> {
    use std::io::Read;
    let plain = facts.join(format!("{table}.facts"));
    let text = if plain.is_file() {
        std::fs::read_to_string(&plain).with_context(|| format!("reading {}", plain.display()))?
    } else {
        let gz = facts.join(format!("{table}.facts.gz"));
        let file = std::fs::File::open(&gz).with_context(|| format!("opening {}", gz.display()))?;
        let mut text = String::new();
        flate2::read::MultiGzDecoder::new(file)
            .read_to_string(&mut text)
            .with_context(|| format!("reading {}", gz.display()))?;
        text
    };
    Ok(text
        .lines()
        .map(|line| line.split('\t').map(str::to_string).collect())
        .collect())
}

/// Pcode pass criterion over one case's SARIF: every `expected_lines` entry is
/// among the source lines the path results' addresses map back to, no
/// `unexpected_lines` entry is, and a code flow connects a source to a sink.
fn check_pcode_case(
    query: &Path,
    sarif: &Path,
    obj: &Path,
    work: &Path,
    addr2line: &str,
) -> Result<Outcome> {
    // Read the known answer up front so a negative case (`expected_lines: []`)
    // can be judged purely on code-flow connectivity, without reading any address.
    let expected = assertions::read_expected_lines(query)?;

    // Code-flow integrity, at parity with the DEX/JVM check (see `check_flow_case`):
    // a code flow must connect a source to a sink. The whole-document
    // address check below cannot see a flow collapsed to its lone source step,
    // whose address it counts all the same. A negative case inverts it: no such
    // flow may exist.
    let connects = assertions::codeflow_connects_source_and_sink(sarif)?;
    if let Some(why) = assertions::check_result_properties(sarif)? {
        return Ok(Outcome::Fail(why));
    }
    if expected.is_empty() {
        return Ok(if connects {
            Outcome::Fail(
                "expected no flow, but a code flow connects a source to a sink".to_string(),
            )
        } else {
            Outcome::Pass
        });
    }

    let offsets: Vec<i64> = tainted_offsets(sarif)?.into_iter().collect();
    // A positive case must carry a connected source -> sink flow. This is checked
    // before the address guard below so a lost flow reports as one, on
    // every platform.
    if !connects {
        return Ok(Outcome::Fail(
            "no code flow connects a source to a sink".to_string(),
        ));
    }
    if offsets.is_empty() {
        return Ok(Outcome::Fail(
            "no tainted instructions in SARIF output".to_string(),
        ));
    }

    // Map each tainted offset back to a source line via addr2line.
    let found = addr2line_lines(&offsets, obj, work, addr2line)?;

    let missing: Vec<i64> = expected
        .iter()
        .copied()
        .filter(|l| !found.contains(l))
        .collect();

    if !missing.is_empty() {
        return Ok(Outcome::Fail(format!(
            "expected lines {missing:?} not found among {found:?}"
        )));
    }

    let unexpected = assertions::read_unexpected_lines(query)?;
    if let Some(why) = assertions::check_unexpected_lines(&unexpected, &found) {
        return Ok(Outcome::Fail(why));
    }

    Ok(Outcome::Pass)
}

/// The section-relative offsets of the addresses in a pcode SARIF's path results.
///
/// Prefers the `relativeAddress`es the analyzer emits (image base already subtracted via
/// the `PROGRAM_IMAGE_BASE` fact), and falls back to absolute addresses minus
/// [`PCODE_BASE_ADDRESS`] for older SARIF that predates `relativeAddress`.
fn tainted_offsets(sarif: &Path) -> Result<BTreeSet<i64>> {
    let relative = assertions::collect_relative_addresses(sarif)?;
    if !relative.is_empty() {
        return Ok(relative);
    }
    Ok(assertions::collect_absolute_addresses(sarif)?
        .into_iter()
        .map(|addr| addr - PCODE_BASE_ADDRESS)
        .collect())
}

/// Map section-relative offsets in `binary` back to source lines with `addr2line`.
///
/// Offsets that resolve to nothing (`??:?`) are dropped rather than reported as a line, so the
/// result is exactly the set of source lines the analyzer's output points at.
fn addr2line_lines(
    offsets: &[i64],
    binary: &Path,
    work: &Path,
    addr2line: &str,
) -> Result<BTreeSet<i64>> {
    let mut found = BTreeSet::new();
    for off in offsets {
        let rel = format!("0x{:x}", off);
        let mut cmd = Command::new(addr2line);
        cmd.current_dir(work).arg("-e").arg(binary).arg(&rel);
        let out = exec::capture_stdout(cmd, addr2line)?;
        if let Some(line) = parse_addr2line_line(&out) {
            found.insert(line);
        }
    }
    Ok(found)
}

/// Parse the line number from an `addr2line` `file:line` result, ignoring any
/// trailing ` (discriminator N)` and unknown `??:?` output.
fn parse_addr2line_line(output: &str) -> Option<i64> {
    let first = output.lines().next()?;
    let after_colon = first.rsplit_once(':')?.1;
    let digits: String = after_colon
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// Pick the compiler and `addr2line`: prefer an x86_64 Linux (cross-)compiler,
/// fall back to the native tools.
///
/// `abi` is the Android ABI a JNI case builds for. `x86` selects the 32-bit x86 toolchain, with
/// no fallback: a native compiler would build the wrong ABI. Every other ABI gets the x86_64 one
/// -- the ABI directory a library is packaged under is a label, and Ghidra disassembles whatever
/// it actually is.
fn pick_toolchain(abi: &str) -> (String, String) {
    if abi == "x86" {
        for prefix in ["i686-unknown-linux-gnu-", "i686-linux-gnu-"] {
            if exec::which(&format!("{prefix}gcc")).is_some() {
                return (format!("{prefix}gcc"), format!("{prefix}addr2line"));
            }
        }
        return (
            "i686-unknown-linux-gnu-gcc".to_string(),
            "i686-unknown-linux-gnu-addr2line".to_string(),
        );
    }
    for prefix in ["x86_64-unknown-linux-gnu-", "x86_64-linux-gnu-"] {
        if exec::which(&format!("{prefix}gcc")).is_some() {
            return (format!("{prefix}gcc"), format!("{prefix}addr2line"));
        }
    }
    if !cfg!(target_os = "linux") {
        eprintln!(
            "warning: no x86_64 Linux cross-compiler found and not on Linux; falling back to native gcc"
        );
    }
    ("gcc".to_string(), "addr2line".to_string())
}

fn guess_java_home() -> Option<PathBuf> {
    let java = exec::which("java")?;
    let real = std::fs::canonicalize(java).ok()?;
    // <java_home>/bin/java -> <java_home>
    Some(real.parent()?.parent()?.to_path_buf())
}

/// The Python interpreter to run a case with, if it is usable.
///
/// Uses the pinned `interpreter` when set (one per installed version), else
/// resolves `$PYTHON` / `python3` on PATH, and probes it with `--version` -- so
/// both an absent interpreter and a non-functional stub (macOS's
/// `/usr/bin/python3` with no Xcode) are treated as "unavailable" and skipped.
fn usable_python(interpreter: Option<&Path>) -> Option<PathBuf> {
    let python = match interpreter {
        Some(p) => p.to_path_buf(),
        None => match std::env::var_os("PYTHON") {
            Some(p) => PathBuf::from(p),
            None => exec::which("python3")?,
        },
    };
    let mut cmd = Command::new(&python);
    cmd.arg("--version");
    exec::run_with_timeout(cmd, "python --version", Duration::from_secs(30))
        .is_ok_and(|out| out.status.success())
        .then_some(python)
}

fn run_ctadl_env(work: &Path, state: &Path, env: &[(String, String)], args: &[&str]) -> Result<()> {
    let mut cmd = ctadl_command(args)?;
    cmd.current_dir(work).env("XDG_STATE_HOME", state);
    for (k, v) in env {
        cmd.env(k, v);
    }
    exec::run_checked(
        cmd,
        &format!("ctadl {}", args.first().copied().unwrap_or("")),
    )?;
    Ok(())
}

// --- Python ---------------------------------------------------------------

/// Drive the Python frontend end-to-end: import (`-l python`), index, query, and compare the
/// flows in the SARIF with the ones the case shows when run under the same interpreter
/// ([`oracle::python`]), by [`oracle::compare`].
///
/// Self-skips (rather than failing) when no Python interpreter is available,
/// mirroring the Ghidra `find_analyze_headless` skip in the pcode checks.
fn run_python(
    name: &str,
    source: &Path,
    models: &Path,
    sidecar: Option<&Path>,
    interpreter: Option<&Path>,
    version: Option<&str>,
) -> Result<Outcome> {
    let Some(python) = usable_python(interpreter) else {
        return Ok(Outcome::Skip(
            "no usable python interpreter (set PYTHON or add a working python3 to PATH)"
                .to_string(),
        ));
    };
    let sidecar = oracle::Sidecar::read(sidecar)?;

    let work = scratch_dir(name)?;
    let state = work.join("state");
    std::fs::create_dir_all(&state)?;

    // Copy the source into the scratch dir so the store path is stable.
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .with_context(|| format!("bad python file name {}", source.display()))?;
    // A package is imported from the directory above it, so its modules are named
    // `<stem>.<module>`.
    let (src, entry) = if source.is_dir() {
        let package = work.join("src").join(stem);
        std::fs::create_dir_all(&package)?;
        for file in std::fs::read_dir(source)? {
            let file = file?.path();
            if file.is_file() {
                std::fs::copy(&file, package.join(file.file_name().unwrap())).with_context(
                    || format!("failed to copy {} into scratch dir", file.display()),
                )?;
            }
        }
        (work.join("src"), package.join("main.py"))
    } else {
        let src = work.join(format!("{stem}.py"));
        std::fs::copy(source, &src)
            .with_context(|| format!("failed to copy {} into scratch dir", source.display()))?;
        (src.clone(), src)
    };

    let report = oracle::python::run(&python, &entry, &sidecar.drivers, &work)?;
    if report.status.starts_with("syntax-error") {
        return Ok(oracle::compare(
            &report,
            &BTreeSet::new(),
            &sidecar,
            version,
        ));
    }

    // Of ctadl's steps only the import runs Python, and the front end reads `$PYTHON`, so this is
    // how a user targets one version too.
    let env = [("PYTHON".to_string(), python.to_string_lossy().into_owned())];
    let project = format!("{stem}_py");
    let sarif = work.join(format!("{stem}_output.sarif"));
    run_ctadl_env(
        &work,
        &state,
        &env,
        &[
            "import",
            "-l",
            "python",
            &src.to_string_lossy(),
            "-n",
            &project,
        ],
    )?;
    run_ctadl(&work, &state, &["index", &project])?;
    run_ctadl(
        &work,
        &state,
        &[
            "query",
            &project,
            "-m",
            &models.to_string_lossy(),
            "-o",
            &sarif.to_string_lossy(),
        ],
    )?;
    if let Some(why) = assertions::check_result_properties(&sarif)? {
        return Ok(Outcome::Fail(why));
    }
    let reported = oracle::reported_flows(&sarif)?;
    Ok(oracle::compare(&report, &reported, &sidecar, version))
}

/// Like [`run_ctadl_env`], and also writes the command line, stdout and stderr to
/// `work/<log>`, and returns that text. A command that fails still fails the case, with the log
/// named in the error.
fn run_ctadl_logged(
    work: &Path,
    state: &Path,
    env: &[(String, String)],
    args: &[&str],
    log: &str,
) -> Result<String> {
    let mut cmd = ctadl_command(args)?;
    cmd.current_dir(work).env("XDG_STATE_HOME", state);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let what = format!("ctadl {}", args.join(" "));
    let output = cmd
        .output()
        .with_context(|| format!("failed to spawn `{what}`"))?;
    let text = format!(
        "$ {what}\n--- stdout ---\n{}\n--- stderr ---\n{}\n",
        String::from_utf8_lossy(&output.stdout).trim_end(),
        String::from_utf8_lossy(&output.stderr).trim_end(),
    );
    let path = work.join(log);
    std::fs::write(&path, &text).with_context(|| format!("writing {}", path.display()))?;
    if !output.status.success() {
        bail!(
            "`{what}` failed (exit {}); see {}\n{text}",
            output.status.code().unwrap_or(-1),
            path.display()
        );
    }
    Ok(text)
}

// --- JNI (Java + native, two imports) --------------------------------------

/// Run one JNI case: compile `Foo.java` to a DEX and `Foo.c` to a shared library,
/// import each as its own program, index the two *together* as one project, and
/// check that taint crossed the boundary.
///
/// This is the only two-import runner. Everything else in the suite builds a
/// single-import project; here the whole point is that the Java `native` stub and
/// the `Java_…` implementation live in different artifacts and are joined at index
/// time by the JNI bridge (`ctadl-ascent/src/languages/jni.rs`).
///
/// The claims are made against both halves of the boundary; see [`check_jni_case`].
fn run_jni(
    name: &str,
    java: &Path,
    native: &Path,
    config: &Path,
    models: &Path,
    bridge: Option<&Path>,
    build: JniBuild<'_>,
    worker: &Worker,
) -> Result<Outcome> {
    let JniBuild {
        packaging,
        abi,
        untyped,
    } = build;
    for tool in ["javac", "dx"] {
        if exec::which(tool).is_none() {
            return Ok(Outcome::Skip(format!("`{tool}` not on PATH")));
        }
    }
    // Both halves of the pcode toolchain are in the loop: the compiler builds the native
    // half, and `addr2line` maps the addresses reported in it back to C source lines for
    // `expected_native_lines`.
    let (cc, addr2line) = pick_toolchain(abi);
    let objcopy = addr2line.replace("addr2line", "objcopy");
    let mut tools = vec![&cc, &addr2line];
    if untyped {
        tools.push(&objcopy);
    }
    for tool in tools {
        if exec::which(tool).is_none() {
            return Ok(Outcome::Skip(format!("`{tool}` not on PATH")));
        }
    }

    let work = scratch_dir(name)?;
    let state = work.join("state");
    std::fs::create_dir_all(&state)?;

    // The class name drives every derived name, so read it off the source rather
    // than off the case name (which carries the `Jni:` prefix).
    let class = java
        .file_stem()
        .and_then(|s| s.to_str())
        .with_context(|| format!("invalid java file name: {}", java.display()))?
        .to_string();

    let dex = compile_dex(&work, java, &class)?;

    // Compile the native half to a real shared library, not a relocatable object:
    // the point of the case is the ABI a `System.loadLibrary` target actually has.
    // `-g` gives Ghidra's DWARF analyzer the exact prototypes, which is what makes
    // the bridge's native-arity check pass instead of warning. An untyped case strips
    // that debug info from the library it imports and keeps the `-g` build beside it:
    // stripping moves no code, so `addr2line` still maps the imported library's
    // addresses back to C lines through it.
    let lib = work.join(format!("lib{}.so", class.to_lowercase()));
    let lines_lib = if untyped {
        work.join("debug").join(file_name_of(&lib)?)
    } else {
        lib.clone()
    };
    if let Some(dir) = lines_lib.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut compile = Command::new(&cc);
    compile
        .current_dir(&work)
        .args(["-g", "-O0", "-shared", "-fPIC"])
        .arg(native)
        .arg("-o")
        .arg(&lines_lib);
    exec::run_checked(compile, &cc)?;
    if untyped {
        let mut strip = Command::new(&objcopy);
        strip.arg("--strip-debug").arg(&lines_lib).arg(&lib);
        exec::run_checked(strip, &objcopy)?;
    }

    // `ctadl index <project> <prog>...` takes the programs to co-index positionally.
    // Two imports for `Separate` and `SplitApks`; `SingleApk` and `SummaryApk` import once and
    // rely on the APK importer to produce the native sub-import(s).
    let dex_project = format!("{class}_dex");
    let native_project = format!("{class}_native");
    let summary_project = format!("{class}_xproj");
    let project = format!("{class}_jni");
    let sarif = work.join(format!("{class}_output.sarif"));
    let env = &worker.ghidra_env;
    // Every ctadl step's output lands beside the artifacts, so a failure can be followed up
    // without re-running the case.
    let ctadl = |args: &[&str], log: &str| run_ctadl_logged(&work, &state, env, args, log);

    // For the default ABI the directory is a label, not a claim about the host: what matters
    // is that the importer finds `lib/<abi>/*.so`, and Ghidra disassembles whatever
    // architecture the library actually is. An `x86` case really is 32-bit x86.
    let lib_entry = format!("lib/{abi}/{}", file_name_of(&lib)?);
    match packaging {
        Packaging::SingleApk => {
            let packaged = work.join(format!("{class}.apk"));
            write_apk(&packaged, &[("classes.dex", &dex), (&lib_entry, &lib)])?;
            ctadl(
                &[
                    "import",
                    "--name",
                    &dex_project,
                    &packaged.to_string_lossy(),
                ],
                "import.log",
            )?;
        }
        Packaging::SplitApks => {
            let base = work.join(format!("{class}.apk"));
            let split = work.join(format!("{class}.config.{}.apk", abi.replace('-', "_")));
            write_apk(&base, &[("classes.dex", &dex)])?;
            write_apk(&split, &[(&lib_entry, &lib)])?;
            for (name, apk) in [(&dex_project, &base), (&native_project, &split)] {
                ctadl(
                    &["import", "--name", name, &apk.to_string_lossy()],
                    &format!("import-{name}.log"),
                )?;
            }
        }
        Packaging::Separate => {
            ctadl(
                &["import", "--name", &dex_project, &dex_arg(&dex)],
                "import-dex.log",
            )?;
            ctadl(
                &[
                    "import",
                    "-l",
                    "pcode",
                    &lib.to_string_lossy(),
                    "-n",
                    &native_project,
                ],
                "import-native.log",
            )?;
        }
        Packaging::SummaryApk => {
            // The app ships a second library that has nothing to do with JNI. The summary
            // workflow must never load it: not into the summary project, which names only X,
            // and not into the app's, which drops its native libraries.
            let dummy_src = work.join("dummy.c");
            std::fs::write(&dummy_src, DUMMY_LIBRARY)?;
            let dummy = work.join("libdummy.so");
            let mut compile = Command::new(&cc);
            compile
                .current_dir(&work)
                .args(["-g", "-O0", "-shared", "-fPIC"])
                .arg(&dummy_src)
                .arg("-o")
                .arg(&dummy);
            exec::run_checked(compile, &cc)?;
            let dummy_entry = format!("lib/{abi}/libdummy.so");

            let packaged = work.join(format!("{class}.apk"));
            write_apk(
                &packaged,
                &[
                    ("classes.dex", &dex),
                    (&lib_entry, &lib),
                    (&dummy_entry, &dummy),
                ],
            )?;
            ctadl(
                &[
                    "import",
                    "--name",
                    &dex_project,
                    &packaged.to_string_lossy(),
                ],
                "import.log",
            )?;
            let x_import = format!("{dex_project}__{abi}__{}", file_stem_of(&lib)?);
            ctadl(&["index", &summary_project, &x_import], "index-xproj.log")?;
        }
    }
    // With a declarative bridge, the built-in pass is switched off entirely: leaving both on
    // would double-bridge the pair, giving two sites and duplicated flows, and the case would
    // pass for the wrong reason.
    let mut index_args: Vec<&str> = vec!["index", &project, &dex_project];
    match packaging {
        // `SplitApks` names the native APK, whose own sub-import carries the library.
        Packaging::Separate | Packaging::SplitApks => index_args.push(&native_project),
        Packaging::SingleApk => {}
        Packaging::SummaryApk => {
            index_args.extend_from_slice(&["--no-native-libs", "--summary", &summary_project])
        }
    }
    let bridge_arg;
    if let Some(bridge) = bridge {
        bridge_arg = bridge.to_string_lossy().into_owned();
        index_args.extend_from_slice(&["--no-jni-bridge", "-m", &bridge_arg]);
    }
    // The bridge's per-method pairings and layout choices are logged at `debug`; the index log
    // keeps them, and an untyped case asserts on the layout.
    let mut index_env = env.to_vec();
    index_env.push((
        "RUST_LOG".to_string(),
        "warn,ctadl=info,ctadl_ascent::languages::jni=debug".to_string(),
    ));
    let index_log = run_ctadl_logged(&work, &state, &index_env, &index_args, "index.log")?;
    if let Some(expected) = assertions::read_untyped_native_layout(config)?
        && let Some(why) = check_native_layout(&index_log, untyped, &expected)
    {
        return Ok(Outcome::Fail(why));
    }
    ctadl(
        &[
            "query",
            &project,
            "-m",
            &models.to_string_lossy(),
            "-o",
            &sarif.to_string_lossy(),
        ],
        "query.log",
    )?;

    if packaging == Packaging::SummaryApk {
        let failed = check_summary_workflow(
            &work,
            &state,
            env,
            &project,
            &dex_project,
            &format!("{dex_project}__{abi}__{}", file_stem_of(&lib)?),
            &format!("{dex_project}__{abi}__libdummy"),
            config,
            models,
            &index_log,
        )?;
        if let Some(why) = failed {
            return with_valid_sarif(&work, &[&sarif], Outcome::Fail(why));
        }
    }

    // Build the Java-side offset -> line map, exactly as `run_dex` does.
    let linemap = work.join(format!("{class}_linemap.json"));
    let mut reader = Command::new("dex-reader");
    reader
        .current_dir(&work)
        .arg(&dex)
        .arg("--linemap-json")
        .arg(&linemap);
    exec::run_checked(reader, "dex-reader")?;

    // Under `SummaryApk` the library's code is not in the app's index -- only its summaries
    // are -- so no result is located inside it and there are no native lines to check.
    let native_claims = packaging != Packaging::SummaryApk;
    let outcome = check_jni_case(
        config,
        &sarif,
        &linemap,
        native_claims.then_some(lines_lib.as_path()),
        &work,
        &addr2line,
    )?;
    with_valid_sarif(&work, &[&sarif], outcome)
}

/// How a JNI case builds and packages its library.
struct JniBuild<'a> {
    packaging: Packaging,
    /// The Android ABI: which toolchain builds the library, and its `lib/<abi>/` directory.
    abi: &'a str,
    /// Strip the library's debug info before importing it.
    untyped: bool,
}

/// Checks the native slot layout the bridge logged for a case that runs both with and without
/// debug info. The stripped build must choose `expected`; the `-g` build must choose `Typed`,
/// since DWARF gives Ghidra the real prototype. Either way no prototype may mismatch.
fn check_native_layout(index_log: &str, untyped: bool, expected: &str) -> Option<String> {
    let layout = if untyped { expected } else { "Typed" };
    let split = index_log.contains("using SplitWide");
    if split != (layout == "SplitWide") {
        return Some(format!(
            "expected the bridge to choose the {layout} layout ({} build); see index.log",
            if untyped { "stripped" } else { "-g" }
        ));
    }
    if !index_log.contains(" 0 prototype mismatch)") {
        return Some("the bridge reported a prototype mismatch; see index.log".to_string());
    }
    None
}

/// The `+summary` case's second library. It exports no JNI symbol and binds nothing, and its
/// one function has a name nothing else in the case uses, so it is easy to look for.
const DUMMY_LIBRARY: &str = "int ctadl_dummy_add(int a, int b) { return a + b; }\n";

/// The claims specific to the summary workflow, beyond the ones every JNI case makes. `None`
/// when they all hold, or why one does not.
///
///  1. The JNI-free library `y_import` is nowhere in the app project: not in its `imports`,
///     and no function of it in its `IdMap`.
///  2. Neither library's IR was loaded to index the app: no `'<import>': loading IR` line.
///  3. The bridge linked at least one native out of the summary project, so the flow the
///     common claims check crossed a summary-sourced link. Skipped when the case expects no
///     flow at all.
///  4. `inspect` and both graph dumps work on an index whose native targets have no body.
///  5. The summary project, which indexed this app's own library just now, draws no provenance
///     warning.
#[allow(clippy::too_many_arguments)]
fn check_summary_workflow(
    work: &Path,
    state: &Path,
    env: &[(String, String)],
    project: &str,
    dex_project: &str,
    x_import: &str,
    y_import: &str,
    config: &Path,
    models: &Path,
    index_log: &str,
) -> Result<Option<String>> {
    let ctadl = |args: &[&str], log: &str| run_ctadl_logged(work, state, env, args, log);
    let project_dir = state.join("ctadl").join("projects").join(project);

    let config_text = std::fs::read_to_string(project_dir.join("project_config.json"))
        .context("reading the app's project config")?;
    let imports: Vec<String> = serde_json::from_str::<serde_json::Value>(&config_text)?["imports"]
        .as_array()
        .context("project config has no imports list")?
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    if imports != [dex_project] {
        return Ok(Some(format!(
            "--no-native-libs should leave only '{dex_project}' in the project, got {imports:?}"
        )));
    }

    let id_map = project_dir.join("index").join("function_id.parquet");
    let dump = ctadl(&["inspect", &id_map.to_string_lossy()], "inspect-idmap.log")?;
    if dump.contains("ctadl_dummy_add") {
        return Ok(Some(format!(
            "a function of '{y_import}' is in the app's IdMap; see inspect-idmap.log"
        )));
    }

    if let Some(line) = index_log
        .lines()
        .find(|line| line.contains("warning: summary provenance"))
    {
        return Ok(Some(format!(
            "the summary project is this app's library, but the index warned: {line}"
        )));
    }

    for import in [x_import, y_import] {
        if index_log.contains(&format!("'{import}': loading IR")) {
            return Ok(Some(format!(
                "indexing the app loaded the IR of '{import}'; see index.log"
            )));
        }
    }

    if !assertions::read_expected_lines(config)?.is_empty() {
        match from_summary_links(index_log) {
            Some(n) if n > 0 => {}
            other => {
                return Ok(Some(format!(
                    "the bridge linked no native from the summary project (from_summary = \
                     {other:?}); see index.log"
                )));
            }
        }
    }

    ctadl(&["inspect", project], "inspect.log")?;
    ctadl(
        &[
            "inspect",
            project,
            "--dump-index-graph",
            &work.join("index-graph.dot").to_string_lossy(),
        ],
        "inspect-index-graph.log",
    )?;
    ctadl(
        &[
            "query",
            project,
            "-m",
            &models.to_string_lossy(),
            "-o",
            &work.join("graph.sarif").to_string_lossy(),
            "--dump-taint-graph",
            &work.join("taint-graph.dot").to_string_lossy(),
        ],
        "query-taint-graph.log",
    )?;
    Ok(None)
}

/// The `from summary` count on the `jni bridge:` line of an index log, which reads
/// `… linked (R registered, S from summary, P prototype mismatch), …`.
fn from_summary_links(index_log: &str) -> Option<usize> {
    index_log
        .lines()
        .filter(|line| line.starts_with("jni bridge:") && line.contains(" native method(s): "))
        .find_map(|line| {
            let (before, _) = line.split_once(" from summary")?;
            before.rsplit(' ').next()?.parse().ok()
        })
}

/// JNI pass criterion. Claims 1-3 are about *Java* source lines; claim 4 crosses the
/// boundary and is about the case's C source:
///
///  1. *Code-flow integrity*: a code flow connects a source to a sink.
///     For these cases that is the whole assertion that the bridge fired at all --
///     the Java half alone cannot carry the taint from the source to the sink, so a
///     connected flow exists only if the native half was linked in with its
///     arguments mapped correctly.
///  2. *Reached lines*: as [`check_flow_case`].
///  3. *Unexpected lines*: as [`check_flow_case`]. A JNI case's negative claim is
///     naturally "the taint did not reach *that* sink".
///  4. *Native lines*: every `expected_native_lines` entry is among the C source lines
///     the reported native addresses map back to, via [`native_lines`]. This is the
///     claim that the taint is where it should be on the far side, in the artifact it
///     should be in -- not merely that a Java-side flow exists. Skipped when `lib` is
///     `None`.
///
/// There is deliberately no Darwin self-skip, unlike [`check_pcode_case`]: every
/// criterion here, native lines included, is satisfied on Darwin today. If Ghidra
/// ever stops recovering the native half, "no code flow connects a source to a sink"
/// is the truth and is worth failing on.
fn check_jni_case(
    config: &Path,
    sarif: &Path,
    linemap: &Path,
    lib: Option<&Path>,
    work: &Path,
    addr2line: &str,
) -> Result<Outcome> {
    let outcome = check_flow_case(config, sarif, linemap)?;
    if !matches!(outcome, Outcome::Pass) {
        return Ok(outcome);
    }
    // A negative case has no native lines to reach.
    if assertions::read_expected_lines(config)?.is_empty() {
        return Ok(Outcome::Pass);
    }
    let expected_native = assertions::read_expected_native_lines(config)?;
    if let (Some(lib), false) = (lib, expected_native.is_empty()) {
        let native = native_lines(sarif, lib, work, addr2line)?;
        let missing: Vec<i64> = expected_native
            .iter()
            .copied()
            .filter(|line| !native.contains(line))
            .collect();
        if !missing.is_empty() {
            let why = format!(
                "expected native lines {missing:?} not reached (reached {native:?}; \
                 all of {expected_native:?} required)"
            );
            return Ok(Outcome::Fail(why));
        }
    }
    Ok(Outcome::Pass)
}

/// The C source lines the flow reached inside the case's shared library.
///
/// Reads the *addresses* out of the SARIF and maps them with `addr2line`, the same
/// way [`check_pcode_case`] does for a single-import pcode case. Only a pcode import carries
/// an `address`, and the formatter resolves each span only in the import that numbered it, so
/// every address in a JNI case's output is native by construction.
fn native_lines(sarif: &Path, lib: &Path, work: &Path, addr2line: &str) -> Result<BTreeSet<i64>> {
    let offsets: Vec<i64> = tainted_offsets(sarif)?.into_iter().collect();
    addr2line_lines(&offsets, lib, work, addr2line)
}

// --- C (tree-sitter) ------------------------------------------------------

/// Run one C case through the tree-sitter frontend.
///
/// This is the Pcode case's twin over the very same `.c` source, config and model,
/// but a much shorter pipeline: the tree-sitter frontend parses the source
/// directly, so there is no compiler, no Ghidra, and no `addr2line`. The source
/// lines a flow reaches are read straight off the SARIF regions the frontend
/// emits (it carries real source spans), and matched against `expected_lines`.
/// Unlike the Pcode case, it also checks `expected_steps`: the binary names a global
/// differently.
///
/// It shares no state with `run_pcode` -- its own scratch dir, project name, and
/// SARIF -- so its outcome is entirely independent: a C failure never touches the
/// Pcode case for the same source, and vice versa.
fn run_c(name: &str, source: &Path, query: &Path, models: &Path) -> Result<Outcome> {
    let work = scratch_dir(name)?;
    let state = work.join("state");
    let outdir = work.join("test-output");
    std::fs::create_dir_all(&state)?;
    std::fs::create_dir_all(&outdir)?;

    // `name` is the reporting name (`C:foo`); derive a filesystem-safe stem for
    // the project and output names.
    let stem = name.replace(':', "_");
    let project = format!("{stem}_c");
    let sarif = outdir.join(format!("{stem}_results.sarif"));
    let source_str = source.to_string_lossy().into_owned();

    run_ctadl(
        &work,
        &state,
        &["import", "-l", "c", &source_str, "-n", &project],
    )?;
    run_ctadl(&work, &state, &["index", &project])?;
    run_ctadl(
        &work,
        &state,
        &[
            "query",
            &project,
            "-m",
            &models.to_string_lossy(),
            "-o",
            &sarif.to_string_lossy(),
        ],
    )?;

    // Read the known answer up front so a negative case (`expected_lines: []`)
    // can be judged purely on code-flow connectivity.
    let expected = assertions::read_expected_lines(query)?;

    // Code-flow integrity, at parity with the DEX/JVM/pcode checks (see
    // `check_flow_case`): a code flow must connect a source to a sink. A negative
    // case inverts it -- no such flow may exist.
    let connects = assertions::codeflow_connects_source_and_sink(&sarif)?;
    if let Some(why) = assertions::check_result_properties(&sarif)? {
        return Ok(Outcome::Fail(why));
    }
    if let Some(why) = assertions::check_expected_steps(query, &sarif)? {
        return Ok(Outcome::Fail(why));
    }
    if expected.is_empty() {
        return Ok(if connects {
            Outcome::Fail(
                "expected no flow, but a code flow connects a source to a sink".to_string(),
            )
        } else {
            Outcome::Pass
        });
    }

    if !connects {
        return Ok(Outcome::Fail(
            "no code flow connects a source to a sink".to_string(),
        ));
    }

    let found = assertions::collect_codeflow_start_lines(&sarif)?;
    if found.is_empty() {
        return Ok(Outcome::Fail(
            "code flow connects source and sink but no source lines were reported".to_string(),
        ));
    }

    let missing: Vec<i64> = expected
        .iter()
        .copied()
        .filter(|l| !found.contains(l))
        .collect();
    if !missing.is_empty() {
        return Ok(Outcome::Fail(format!(
            "expected lines {missing:?} not found among {found:?}"
        )));
    }

    let unexpected = assertions::read_unexpected_lines(query)?;
    if let Some(why) = assertions::check_unexpected_lines(&unexpected, &found) {
        return Ok(Outcome::Fail(why));
    }

    Ok(Outcome::Pass)
}

// --- Ghidra existing-project import ---------------------------------------

/// Reporting name for the Ghidra existing-project smoke check.
const GHIDRA_PROJECT_CASE: &str = "Pcode:GhidraProject";

/// A small, self-contained C program used as the import target. Compiled to a
/// relocatable object (a few KB), it keeps the Ghidra analysis fast and the test
/// deterministic -- unlike, say, a system `tee`, which under Nix is a symlink to
/// the ~1.4 MB multicall `coreutils` binary.
const SMOKE_C: &str = r#"
#include <string.h>
int process(const char *s, char *d) { strcpy(d, s); return (int)strlen(d); }
int main(int argc, char **argv) {
    char buf[64];
    if (argc > 1) return process(argv[1], buf);
    return 0;
}
"#;

/// Smoke-test the "import pcode from an existing Ghidra project" feature.
///
/// Rather than importing a fresh binary (which Ghidra loads into a throwaway
/// project), this compiles a tiny C program, builds a *persistent* Ghidra project
/// by importing the resulting object, then drives `ctadl import -l pcode
/// <project>.gpr`. That path runs the same `ExportPcode` script via
/// `analyzeHeadless -process` against the already-populated project. We assert the
/// importer produced a non-empty IR program in the store.
///
/// Self-skips (rather than failing) when Ghidra or a C compiler is unavailable, so
/// it is harmless to attempt outside the Nix regression environment.
fn run_ghidra_project_check(worker: &Worker) -> Result<(String, Outcome)> {
    let name = GHIDRA_PROJECT_CASE.to_string();

    let Some(analyze_headless) = find_analyze_headless() else {
        return Ok((
            name,
            Outcome::Skip("Ghidra analyzeHeadless not found (set GHIDRA_HOME)".to_string()),
        ));
    };
    let (cc, _addr2line) = pick_toolchain("x86_64");
    if exec::which(&cc).is_none() {
        return Ok((name, Outcome::Skip(format!("`{cc}` not on PATH"))));
    }

    let work = scratch_dir("Pcode_GhidraProject")?;
    let state = work.join("state");
    let proj_loc = work.join("ghidra-project");
    std::fs::create_dir_all(&state)?;
    std::fs::create_dir_all(&proj_loc)?;

    // This check drives Ghidra twice -- once directly, once through ctadl -- so
    // both get the worker's private Ghidra directories, same as the pcode cases.
    let env = &worker.ghidra_env;

    // 1. Compile the tiny program to a small relocatable object.
    let src = work.join("smoke.c");
    std::fs::write(&src, SMOKE_C)?;
    let obj = work.join("smoke.o");
    let mut compile = Command::new(&cc);
    compile
        .current_dir(&work)
        .args(["-g", "-O0", "-c"])
        .arg(&src)
        .arg("-o")
        .arg(&obj);
    exec::run_checked(compile, &cc)?;

    // 2. Build a persistent project by importing the object (note: no
    //    -deleteProject, so the project survives for the `ctadl import` to -process).
    let proj_name = "ctadl_ghidra_smoke";
    let mut build = Command::new(&analyze_headless);
    build
        .current_dir(&work)
        .arg(&proj_loc)
        .arg(proj_name)
        .arg("-import")
        .arg(&obj);
    for (k, v) in env {
        build.env(k, v);
    }
    exec::run_checked(build, "analyzeHeadless -import")?;

    let gpr = proj_loc.join(format!("{proj_name}.gpr"));
    if !gpr.is_file() {
        return Ok((
            name,
            Outcome::Fail(format!(
                "Ghidra did not create project file {}",
                gpr.display()
            )),
        ));
    }

    // 3. Import pcode from the EXISTING project (exercises `-process`).
    let import_name = "ghidra_project_smoke";
    run_ctadl_env(
        &work,
        &state,
        env,
        &[
            "import",
            "-l",
            "pcode",
            &gpr.to_string_lossy(),
            "-n",
            import_name,
        ],
    )?;

    // 4. A successful import writes a non-empty IR program into the store at
    //    `<XDG_STATE_HOME>/ctadl/imports/<name>/ir-program.bitcode`.
    let bitcode = state
        .join("ctadl")
        .join("imports")
        .join(import_name)
        .join("ir-program.bitcode");
    match std::fs::metadata(&bitcode) {
        Ok(m) if m.len() > 0 => Ok((name, Outcome::Pass)),
        Ok(_) => Ok((
            name,
            Outcome::Fail(format!("{} is empty", bitcode.display())),
        )),
        Err(e) => Ok((
            name,
            Outcome::Fail(format!("missing IR program {}: {e}", bitcode.display())),
        )),
    }
}

/// Locate Ghidra's `analyzeHeadless` launcher. Prefer `$GHIDRA_HOME/support`
/// (set by the Nix regression check), then fall back to the `ghidra-bin` package
/// name and the bare launcher on `PATH`.
fn find_analyze_headless() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("GHIDRA_HOME") {
        let candidate = PathBuf::from(home).join("support").join("analyzeHeadless");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    ["ghidra-analyzeHeadless", "analyzeHeadless"]
        .into_iter()
        .find_map(exec::which)
}

// --- Ghidra without a decompiler ---------------------------------------------

/// Reporting name for the check that a Ghidra with no decompiler fails the import.
const NO_DECOMPILER_CASE: &str = "Pcode:NoDecompiler";

/// Check that `ctadl import -l pcode` fails, naming the decompiler, when Ghidra's decompiler
/// cannot start.
///
/// That happens where the Ghidra build ships no decompiler executable for the host (the
/// `ghidra-bin` package on aarch64-linux). Without the check in `ExportPcode.java` every function
/// comes back without a body and the import succeeds with nothing in it. The check imports
/// [`SMOKE_C`] through [`ghidra_without_decompiler`], so it runs on any host.
///
/// Self-skips when `GHIDRA_HOME` is unset or no C compiler is available.
fn run_no_decompiler_check(worker: &Worker) -> Result<Outcome> {
    let Some(ghidra_home) = std::env::var_os("GHIDRA_HOME") else {
        return Ok(Outcome::Skip("GHIDRA_HOME not set".to_string()));
    };
    let (cc, _addr2line) = pick_toolchain("x86_64");
    if exec::which(&cc).is_none() {
        return Ok(Outcome::Skip(format!("`{cc}` not on PATH")));
    }

    let work = scratch_dir("Pcode_NoDecompiler")?;
    let state = work.join("state");
    std::fs::create_dir_all(&state)?;
    let src = work.join("smoke.c");
    std::fs::write(&src, SMOKE_C)?;
    let obj = work.join("smoke.o");
    let mut compile = Command::new(&cc);
    compile
        .current_dir(&work)
        .args(["-g", "-O0", "-c"])
        .arg(&src)
        .arg("-o")
        .arg(&obj);
    exec::run_checked(compile, &cc)?;

    let ghidra = work.join("ghidra");
    ghidra_without_decompiler(&std::fs::canonicalize(ghidra_home)?, &ghidra)?;

    let mut cmd = ctadl_command(&["import", "-l", "pcode", "-n", "no_decompiler"])?;
    cmd.arg(&obj)
        .current_dir(&work)
        .env("XDG_STATE_HOME", &state)
        .envs(worker.ghidra_env.iter().map(|(k, v)| (k, v)))
        .env("GHIDRA_HOME", &ghidra);
    let output = cmd.output().context("failed to spawn `ctadl import`")?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    Ok(if output.status.success() {
        Outcome::Fail("ctadl import succeeded with no decompiler".to_string())
    } else if stderr.contains("decompiler did not start") {
        Outcome::Pass
    } else {
        Outcome::Fail(format!(
            "ctadl import failed without naming the decompiler:\n{}",
            stderr.trim_end()
        ))
    })
}

/// Builds at `to` the Ghidra install at `from` without the decompiler's executables, mostly as
/// links into `from`.
///
/// Ghidra finds its install through real paths: `launch.sh` takes it from `support/..`, the
/// launcher from the real path of `Utility.jar`, and the decompiler from its module's `os`. So
/// those directories, and every directory above them, are real; the files in them are copies;
/// everything else is a link. A wrapper script that names `from/support` (as Nix's
/// `launch.sh` does, to exec the real one) has that rewritten to `to/support`.
fn ghidra_without_decompiler(from: &Path, to: &Path) -> Result<()> {
    const REAL: [&str; 3] = [
        "support",
        "Ghidra/Framework/Utility/lib",
        "Ghidra/Features/Decompiler",
    ];
    const LEFT_OUT: &str = "Ghidra/Features/Decompiler/os";

    fn build(from: &Path, to: &Path, rel: &Path, root: (&Path, &Path)) -> Result<()> {
        std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
        for entry in
            std::fs::read_dir(from).with_context(|| format!("reading {}", from.display()))?
        {
            let entry = entry?;
            let rel = rel.join(entry.file_name());
            let (src, dst) = (entry.path(), to.join(entry.file_name()));
            let is_dir = src.is_dir();
            if rel == Path::new(LEFT_OUT) {
                continue;
            } else if is_dir && REAL.iter().any(|real| Path::new(real).starts_with(&rel)) {
                build(&src, &dst, &rel, root)?;
            } else if !is_dir
                && REAL
                    .iter()
                    .any(|real| rel.parent() == Some(Path::new(real)))
            {
                copy_relocated(&src, &dst, root)?;
            } else {
                std::os::unix::fs::symlink(&src, &dst)
                    .with_context(|| format!("linking {}", dst.display()))?;
            }
        }
        Ok(())
    }

    /// Copies `src` to `dst`, writable, with `root.0/support` in it replaced by `root.1/support`.
    fn copy_relocated(src: &Path, dst: &Path, root: (&Path, &Path)) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let bytes = std::fs::read(src).with_context(|| format!("reading {}", src.display()))?;
        let (old, new) = (root.0.join("support"), root.1.join("support"));
        let (old, new) = (
            old.as_os_str().as_encoded_bytes(),
            new.as_os_str().as_encoded_bytes(),
        );
        let mut out = Vec::with_capacity(bytes.len());
        let mut rest = &bytes[..];
        while let Some(at) = rest.windows(old.len()).position(|w| w == old) {
            out.extend_from_slice(&rest[..at]);
            out.extend_from_slice(new);
            rest = &rest[at + old.len()..];
        }
        out.extend_from_slice(rest);
        std::fs::write(dst, out).with_context(|| format!("writing {}", dst.display()))?;
        let mode = std::fs::metadata(src)?.permissions().mode() | 0o200;
        std::fs::set_permissions(dst, std::fs::Permissions::from_mode(mode))?;
        Ok(())
    }

    build(from, to, Path::new(""), (from, to))
}

// --- shared ----------------------------------------------------------------

/// A single lane of execution, and the private state the cases it runs need.
///
/// State lives here, rather than per case, when it is safe to *reuse serially*
/// but not to *share concurrently*: a worker runs one case at a time, so each of
/// these directories has exactly one live user, while Ghidra's first-run setup is
/// still amortized across every case that worker picks up.
struct Worker {
    /// Environment for the Ghidra-driving cases (pcode, and the existing-project
    /// check). See [`Worker::new`] for why each entry is here.
    ghidra_env: Vec<(String, String)>,
}

impl Worker {
    fn new(index: usize) -> Result<Self> {
        // Ghidra keeps three user directories -- settings, cache, and temp -- and
        // writes to all of them on every headless run. Left to itself it derives
        // them from `user.home`, `XDG_CACHE_HOME`, and `java.io.tmpdir`, none of
        // which vary per process: two concurrent runs would land on the same
        // files. It checks these `application.*dir` properties first, though, so
        // pointing each worker at its own copies keeps concurrent Ghidras from
        // ever meeting. (Their *projects* are already private -- the importer
        // builds each in a fresh temp dir -- so only the user dirs need this.)
        let root = run_root().join(format!("worker-{index}"));
        let home = root.join("home");
        let settings = root.join("ghidra-settings");
        let cache = root.join("ghidra-cache");
        let temp = root.join("ghidra-temp");
        for dir in [&home, &settings, &cache, &temp] {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("failed to create {}", dir.display()))?;
        }

        // Ghidra also needs a writable HOME, and the ambient one may be unset,
        // read-only, or `/var/empty` under a Nix sandbox. This purpose-built one is
        // writable by construction.
        let mut ghidra_env = vec![
            ("HOME".to_string(), home.display().to_string()),
            (
                "JAVA_TOOL_OPTIONS".to_string(),
                format!(
                    "-Duser.home={} -Dapplication.settingsdir={} -Dapplication.cachedir={} -Dapplication.tempdir={}",
                    home.display(),
                    settings.display(),
                    cache.display(),
                    temp.display(),
                ),
            ),
        ];
        // Guess JAVA_HOME from `java` if the environment did not set it.
        if std::env::var_os("JAVA_HOME").is_none()
            && let Some(java_home) = guess_java_home()
        {
            ghidra_env.push(("JAVA_HOME".to_string(), java_home.display().to_string()));
        }
        Ok(Self { ghidra_env })
    }
}

/// Root scratch directory for *this* xtask process.
///
/// The pid matters: `scratch_dir` clears the directory it hands out, so without
/// it two concurrent runs (a local shell alongside CI, two terminals, an editor
/// task) resolve to the same per-case path and one run's `fresh_dir` deletes the
/// other's working tree out from under a live subprocess. Ghidra is the worst
/// victim -- it does not fail, it blocks forever on the project it was using.
fn run_root() -> PathBuf {
    std::env::temp_dir().join(format!("ctadl_xtask_{}", std::process::id()))
}

/// Scratch names already handed out in this process.
///
/// `scratch_dir` *clears* the directory it returns, so two claimants of one name
/// means one deletes the other's working tree, possibly while the other is still
/// working in it. The names
/// are distinct today; this keeps that a checked invariant rather than a
/// coincidence of what the test directories happen to contain, since the failure
/// it guards is silent and would look like a flaky case rather than a collision.
static SCRATCH_NAMES: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn scratch_dir(name: &str) -> Result<PathBuf> {
    let dir = scratch_path(name);
    if !SCRATCH_NAMES
        .lock()
        .unwrap()
        .insert(dir.display().to_string())
    {
        bail!(
            "two regression cases claim the same scratch directory `{}`",
            dir.display()
        );
    }
    exec::fresh_dir(&dir)?;
    Ok(dir)
}

/// Where [`scratch_dir`] puts the work of the case `name`.
fn scratch_path(name: &str) -> PathBuf {
    // Colons are invalid in Windows directory names (e.g. `Jvm:Foo`).
    run_root().join(name.replace(':', "_"))
}

#[cfg(test)]
mod tests {
    use super::{
        Outcome, apply_xfail_allowlists, compare_paths, explain_lost_flow, from_summary_links,
    };
    use ctadl_import::notifications::{
        DEFAULT_MESSAGE, Level, MERGED_CLASSES_NOT_SPLIT, Notifications, STACK_SLOTS_PROMOTED_FULLY,
    };
    use std::collections::BTreeMap;

    /// A failing JVM case fails the suite unless it is a known failure.
    #[test]
    fn a_failing_jvm_case_is_enforced() {
        let outcome = apply_xfail_allowlists("Jvm:NewCase", Outcome::Fail("no flow".into()));
        assert!(matches!(outcome, Outcome::Fail(_)));
    }

    /// Under `--mem2reg`, a lost flow is an XFAIL when an index named a function it promoted
    /// fully, wherever under the case's directory that index is, and a FAIL when none did. Other
    /// notifications explain no lost flow.
    #[test]
    fn a_lost_flow_needs_a_notification() {
        let work = std::env::temp_dir().join(format!("xtask_lost_flow_{}", std::process::id()));
        let index = work.join("state/ctadl/projects/app/index");
        std::fs::create_dir_all(&index).unwrap();
        let lost = || Outcome::Fail("no code flow connects a source to a sink".into());

        let outcome = explain_lost_flow(&work, "full:0", lost());
        assert!(
            matches!(&outcome, Outcome::Fail(why) if why.contains("no index notification")),
            "no notifications.sarif: still a failure"
        );

        let mut found = Notifications::default();
        found.push(
            &MERGED_CLASSES_NOT_SPLIT,
            "notClosed",
            Level::Warning,
            vec!["3".into(), "20".into()],
            BTreeMap::new(),
        );
        found.save(&index).unwrap();
        let outcome = explain_lost_flow(&work, "full:0", lost());
        assert!(
            matches!(&outcome, Outcome::Fail(why) if why.contains("no index notification")),
            "a merged-classes warning explains no lost flow"
        );

        found.push(
            &STACK_SLOTS_PROMOTED_FULLY,
            DEFAULT_MESSAGE,
            Level::Warning,
            vec!["main".into(), "call input".into()],
            BTreeMap::new(),
        );
        found.save(&index).unwrap();
        let outcome = explain_lost_flow(&work, "full:0", lost());
        assert!(matches!(
            &outcome,
            Outcome::Xfail(why) if why.contains("mem2reg full: main") && !why.contains("live merged methods")
        ));
        assert!(matches!(
            explain_lost_flow(&work, "full:0", Outcome::Pass),
            Outcome::Pass
        ));
        std::fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn reads_the_from_summary_count_off_the_bridge_line() {
        let log = "indexing project 'app' from 1 import(s): app\n\
                   jni bridge: 2 native method(s): 2 linked (1 registered, 2 from summary, 0 \
                   prototype mismatch), 0 unresolved, 0 ambiguous\n\
                   jni bridge: 4 mapped summaries belong to 2 native function(s) linked from \
                   summary projects\n";
        assert_eq!(from_summary_links(log), Some(2));
        assert_eq!(from_summary_links("no bridge line here\n"), None);
    }

    /// Two run roots whose one index differs by a path compare unequal; the same paths, one of
    /// them stored twice, compare equal, since the comparison is of sets.
    #[test]
    fn compare_paths_compares_path_sets() {
        use ctadl_ascent::facts::{Path as FactPath, schema};
        let root = std::env::temp_dir().join(format!(
            "ctadl_xtask_compare_paths_test_{}",
            std::process::id()
        ));
        let write = |run: &str, paths: &[&str]| {
            let index = root.join(run).join("Jvm_Case").join("index");
            std::fs::create_dir_all(&index).unwrap();
            let rows = paths.iter().map(|p| (FactPath::parse(p).unwrap(),));
            schema::paths::try_save(&index, rows).unwrap();
            root.join(run)
        };
        let base = write("base", &[".a", ".b", ".c"]);
        let fewer = write("fewer", &[".a", ".b"]);
        let repeated = write("repeated", &[".a", ".b", ".b", ".c"]);
        let result = (
            compare_paths(&base, &fewer).unwrap(),
            compare_paths(&base, &repeated).unwrap(),
        );
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(result, (false, true));
    }
}
