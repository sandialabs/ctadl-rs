//! Microbenchmark of the public API of conditions: the live `cond.rs` against the frozen copy
//! the oracle checks it with (`cond_oracle::frozen`), on the same inputs, in one process.
//!
//! The workload is the oracle's generator: programs ([`sample_programs`]) drawn from a seed
//! that is random on every run, so no optimization is tuned to one fixed input. Frozen and live
//! get the same programs within a run, so their ratio is comparable across runs. Each side runs
//! them to fill its registers, and every call of the public API they make is kept with its
//! inputs bound ([`Call`]). Then each kind of call is timed as a batch, frozen and live, in each
//! mode: the group `dnf/and` times every `and` of the workload in DNF. Building the workload runs
//! every call once, so `and` is timed with its memo warm.
//!
//! Run (from the worktree root):
//!
//! ```sh
//! direnv exec . cargo bench --profile pbt -p ctadl-index-simple --features cond-bench --bench conds
//! direnv exec . cargo bench --profile pbt -p ctadl-index-simple --features cond-bench --bench conds -- dnf/and
//! ```
//!
//! Environment:
//! - `CONDS_BENCH_SEED`: the seed, to repeat a run; random when unset. The seed used is printed
//!   and recorded in the report.
//! - `CONDS_BENCH_PROGRAMS` (64), `CONDS_BENCH_LEN` (150): the number of programs and their
//!   length.
//! - `CONDS_BENCH_MAX_MEMBERS` (48): the largest antichain a program keeps in its registers;
//!   raise it for larger inputs.
//!
//! Besides criterion's own output (`target/criterion/<mode>/<op>/{frozen,live}`), it writes
//! `target/criterion/conds-workload.json`: the seed and the workload's parameters, the number of
//! calls of each kind, and each side's interners (entries and heap bytes of `Cond`s and `Conds`)
//! once the workload of each mode is built, which is the memory its values take.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use ctadl_index_simple::cond::CondMode;
use ctadl_index_simple::cond_oracle::{Call, New, Old, Side, State, sample_programs, set_modes};

struct Workload {
    seed: u64,
    programs: usize,
    len: usize,
    max_members: usize,
}

fn env(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .map(|v| {
            v.parse()
                .unwrap_or_else(|_| panic!("{name}={v}: not a number"))
        })
        .unwrap_or(default)
}

impl Workload {
    fn from_env() -> Self {
        let seed = match std::env::var("CONDS_BENCH_SEED") {
            Ok(v) => v
                .parse()
                .unwrap_or_else(|_| panic!("CONDS_BENCH_SEED={v}: not a number")),
            Err(_) => {
                use std::hash::{BuildHasher, RandomState};
                RandomState::new().hash_one(std::time::SystemTime::now())
            }
        };
        Self {
            seed,
            programs: env("CONDS_BENCH_PROGRAMS", 64),
            len: env("CONDS_BENCH_LEN", 150),
            max_members: env("CONDS_BENCH_MAX_MEMBERS", 48),
        }
    }
}

/// Every call `programs` make on side `S`, by operation, in the current mode.
fn calls<S: Side>(
    w: &Workload,
    programs: &[Vec<ctadl_index_simple::cond_oracle::Op>],
) -> BTreeMap<&'static str, Vec<Call<S>>> {
    let mut by_op: BTreeMap<&'static str, Vec<Call<S>>> = BTreeMap::new();
    for ops in programs {
        let mut state = State::<S>::with_max_members(w.max_members);
        for op in ops {
            if let Some(call) = state.call(op) {
                by_op.entry(call.name()).or_default().push(call);
            }
            state.step(op);
        }
    }
    by_op
}

fn stats_json<S: Side>() -> String {
    let mut s = String::from("{");
    for (i, (name, st)) in S::interner_stats().iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        write!(
            s,
            "\"{name}\": {{\"entries\": {}, \"bytes\": {}}}",
            st.entries, st.bytes
        )
        .unwrap();
    }
    s.push('}');
    s
}

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| PathBuf::from("target"), PathBuf::from)
}

fn bench_side<S: Side>(c: &mut Criterion, mode: &str, op: &str, calls: &[Call<S>]) {
    let mut g = c.benchmark_group(format!("{mode}/{op}"));
    g.throughput(Throughput::Elements(calls.len() as u64));
    g.bench_function(
        if S::NAME == "frozen" {
            "frozen"
        } else {
            "live"
        },
        |b| {
            b.iter_batched(
                || calls.to_vec(),
                |calls| calls.into_iter().for_each(Call::run),
                BatchSize::LargeInput,
            )
        },
    );
    g.finish();
}

fn conds(c: &mut Criterion) {
    let w = Workload::from_env();
    eprintln!("conds bench: CONDS_BENCH_SEED={}", w.seed);
    let programs = sample_programs(w.seed, w.programs, w.len);
    let mut report = format!(
        "{{\"seed\": {}, \"programs\": {}, \"len\": {}, \"max_members\": {}, \"modes\": {{",
        w.seed, w.programs, w.len, w.max_members
    );
    for (i, (mode, m)) in [("dnf", CondMode::Dnf), ("cartesian", CondMode::Cartesian)]
        .into_iter()
        .enumerate()
    {
        set_modes(m);
        let live = calls::<New>(&w, &programs);
        let frozen = calls::<Old>(&w, &programs);
        let counts: Vec<String> = live
            .iter()
            .map(|(op, cs)| format!("\"{op}\": {}", cs.len()))
            .collect();
        if i > 0 {
            report.push_str(", ");
        }
        write!(
            report,
            "\"{mode}\": {{\"calls\": {{{}}}, \"interners_after_build\": {{\"frozen\": {}, \"live\": {}}}}}",
            counts.join(", "),
            stats_json::<Old>(),
            stats_json::<New>(),
        )
        .unwrap();
        for (op, live_calls) in &live {
            bench_side::<Old>(c, mode, op, &frozen[op]);
            bench_side::<New>(c, mode, op, live_calls);
        }
    }
    set_modes(CondMode::Dnf);
    report.push_str("}}\n");
    let dir = target_dir().join("criterion");
    std::fs::create_dir_all(&dir).expect("the criterion directory");
    std::fs::write(dir.join("conds-workload.json"), report).expect("write conds-workload.json");
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .sample_size(30)
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(2));
    targets = conds
}
criterion_main!(benches);
