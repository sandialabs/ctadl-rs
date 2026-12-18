//! Property-test support: case counts, running a test in its own process, the condition mode
//! for one test, strategies for guards and conditions, and helpers for pinned examples.
//!
//! [`config`] and [`in_own_process`] are copies of the ones in ctadl-ir's property-test support,
//! with the same signatures and variables; they are to be replaced by re-exports once that
//! module exists.
//!
//! Environment variables:
//!
//! - `CTADL_PBT_SCALE`: multiplies every property's quick case count (default 1).
//! - `PROPTEST_CASES`: when set, the case count of every property, whatever its quick count.
//! - `CTADL_PBT_FAILURES`: a directory to persist failing cases under, one file per source file,
//!   instead of proptest's `proptest-regressions/` beside the sources.

use std::fmt;
use std::panic::Location;
use std::path::{Component, Path as FsPath};
use std::process::Command;

use ctadl_index::facts::{CallTargetObject, FlowVariable, GlobalId, Path, Root, Str};
use ctadl_ir::cir::PathSegment;
use proptest::array::uniform4;
use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;
use proptest::sample::subsequence;
use proptest::test_runner::{Config as ProptestConfig, FileFailurePersistence};

use crate::access_path::{AccessPath, ArgIdx};
use crate::cond::{self, Cond, CondMode, Conds, Guard};
use crate::names;

const SCALE: &str = "CTADL_PBT_SCALE";
const CASES: &str = "PROPTEST_CASES";
const FAILURES: &str = "CTADL_PBT_FAILURES";
const CHILD: &str = "CTADL_PBT_CHILD";

/// The factor from `CTADL_PBT_SCALE`, 1 when unset.
pub fn scale() -> u32 {
    match std::env::var(SCALE) {
        Ok(s) => s
            .parse()
            .unwrap_or_else(|_| panic!("{SCALE}={s:?} is not a non-negative integer")),
        Err(_) => 1,
    }
}

/// The configuration for a property that runs `quick` cases on a PR: `quick` times
/// `CTADL_PBT_SCALE`, unless `PROPTEST_CASES` is set. Under `CTADL_PBT_FAILURES`, failing cases
/// persist in a file named for the caller's source file.
#[track_caller]
pub fn config(quick: u32) -> ProptestConfig {
    let source = Location::caller().file();
    let mut config = ProptestConfig::default();
    if std::env::var_os(CASES).is_none() {
        config.cases = quick.saturating_mul(scale());
    }
    if let Some(dir) = std::env::var_os(FAILURES) {
        // `file!()` is usually relative to the workspace; keep only its normal components so an
        // absolute one stays under `dir` too.
        let relative: std::path::PathBuf = FsPath::new(source)
            .components()
            .filter(|c| matches!(c, Component::Normal(_)))
            .collect();
        let file = FsPath::new(&dir).join(relative).with_extension("txt");
        let file: &'static str = Box::leak(file.to_string_lossy().into_owned().into_boxed_str());
        config.failure_persistence = Some(Box::new(FileFailurePersistence::Direct(file)));
    }
    config
}

/// Runs `body` in a child process, for a test that changes a process-global setting.
///
/// `name` is the test's full name as the test binary lists it (e.g. `module::tests::name`). The
/// test binary re-runs itself with only that test, ignored or not, and `CTADL_PBT_CHILD` set; the
/// child, which inherits the environment, runs `body`, and the test fails if the child does.
pub fn in_own_process(name: &str, body: impl FnOnce()) {
    if std::env::var_os(CHILD).is_some() {
        body();
        return;
    }
    let exe = std::env::current_exe().expect("the test binary's path");
    // Without `--include-ignored`, the child of an ignored test would skip it and pass.
    let status = Command::new(exe)
        .args(["--exact", name, "--include-ignored", "--test-threads", "1"])
        .env(CHILD, "1")
        .status()
        .expect("spawn the test binary");
    assert!(
        status.success(),
        "{name}: the child process failed ({status})"
    );
}

/// Runs `body` with the process-wide condition mode set to `m`, and puts DNF back when it returns
/// or unwinds. Only in [`in_own_process`]'s child: the other tests of the binary assume DNF.
pub fn with_mode<R>(m: CondMode, body: impl FnOnce() -> R) -> R {
    assert!(
        std::env::var_os(CHILD).is_some(),
        "with_mode outside in_own_process's child"
    );
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            cond::set_mode(CondMode::Dnf);
        }
    }
    let _restore = Restore;
    cond::set_mode(m);
    body()
}

// -- Pools -------------------------------------------------------------------------------------
//
// Small, so that keys and outcomes collide. Strategies draw indices into them, so a failing case
// shrinks toward fewer items and the first entries.

/// The roots of guard paths: `par_0`, `par_1`, `ret` and one global.
fn roots() -> [FlowVariable; 4] {
    [
        AccessPath::param(0).base,
        AccessPath::param(1).base,
        AccessPath::ret().base,
        AccessPath::global(GlobalId::new("G.g")).base,
    ]
}

/// The accessors of guard paths: none, `.f` and `.deref`.
fn accessors() -> [Path; 3] {
    [
        Path::EMPTY,
        Path::from_accesses([PathSegment::field("f")]),
        Path::from_accesses([PathSegment::Deref]),
    ]
}

const CLASSES: [&str; 4] = ["W", "X", "Y", "Z"];
const CONSTS: [&str; 4] = ["a", "b", "c", "d"];

/// One of the 12 guard paths: 4 roots by 3 accessor paths.
pub fn key_path() -> impl Strategy<Value = AccessPath> {
    (0..4usize, 0..3usize).prop_map(|(r, a)| AccessPath::with_accessors(roots()[r], accessors()[a]))
}

/// One of 4 classes.
#[expect(dead_code, reason = "the properties use it")]
pub fn class() -> impl Strategy<Value = CallTargetObject> {
    (0..CLASSES.len()).prop_map(|i| names::ty(CLASSES[i]))
}

/// One of 4 constants.
#[expect(dead_code, reason = "the properties use it")]
pub fn constant() -> impl Strategy<Value = Str> {
    (0..CONSTS.len()).prop_map(|i| Str::from(CONSTS[i]))
}

/// 1 to 3 distinct pool entries, 2 or more in 30% of draws.
fn outcomes<T: Clone + fmt::Debug + 'static>(pool: [T; 4]) -> impl Strategy<Value = Vec<T>> {
    let pool = pool.to_vec();
    prop_oneof![
        7 => subsequence(pool.clone(), 1),
        3 => subsequence(pool, 2..=3),
    ]
}

/// A guard's kind and outcomes, without its path.
#[derive(Clone, Debug)]
enum Shape {
    Class(Vec<CallTargetObject>),
    Const(Vec<Str>),
    Alloc,
}

impl Shape {
    fn on(self, path: AccessPath) -> Guard {
        match self {
            Shape::Class(cs) => Guard::class_any(path, cs),
            Shape::Const(vs) => Guard::index_any(path, vs),
            Shape::Alloc => Guard::index_alloc(path),
        }
    }
}

fn class_shape() -> impl Strategy<Value = Shape> {
    outcomes(CLASSES.map(names::ty)).prop_map(Shape::Class)
}

fn const_shape() -> impl Strategy<Value = Shape> {
    outcomes(CONSTS.map(Str::from)).prop_map(Shape::Const)
}

fn shape() -> impl Strategy<Value = Shape> {
    prop_oneof![
        5 => class_shape(),
        3 => const_shape(),
        2 => Just(Shape::Alloc),
    ]
}

/// A guard on one of the pool's paths: a class guard, an index-constant guard (each with 1 to 3
/// outcomes) or an allocation guard.
pub fn guard() -> impl Strategy<Value = Guard> {
    (shape(), key_path()).prop_map(|(s, p)| s.on(p))
}

/// Two guards of one kind on one key, each with its own outcomes.
fn guards_on_one_key() -> impl Strategy<Value = [Guard; 2]> {
    let pair = prop_oneof![
        (class_shape(), class_shape()),
        (const_shape(), const_shape()),
    ];
    (pair, key_path()).prop_map(|((s, t), p)| [s.on(p), t.on(p)])
}

/// The guards of a condition: 0 to 4, and in 20% of draws two of them on one key.
fn guards() -> impl Strategy<Value = Vec<Guard>> {
    prop_oneof![
        8 => vec(guard(), 0..=4),
        2 => (guards_on_one_key(), vec(guard(), 0..=2))
            .prop_map(|(two, rest)| two.into_iter().chain(rest).collect()),
    ]
}

/// A condition: [`Cond::from_guards`] of 0 to 4 guards (0 guards is `true`).
pub fn cond() -> impl Strategy<Value = Cond> {
    guards().prop_map(Cond::from_guards)
}

/// The alternatives [`conds`] normalizes: 0 to 4 conditions.
fn alternatives() -> impl Strategy<Value = Vec<Cond>> {
    vec(cond(), 0..=4)
}

/// [`Conds::from_conds_in`] `m` of 0 to 4 conditions; always in 10% of draws, never in 10%.
pub fn conds(m: CondMode) -> impl Strategy<Value = Conds> {
    prop_oneof![
        1 => Just(Conds::always()),
        1 => Just(Conds::default()),
        8 => alternatives().prop_map(move |cs| Conds::from_conds_in(m, cs)),
    ]
}

/// A renaming of the pool's roots for [`Cond::map_roots`]: root `i` goes to root `image[i]`, or
/// has no image. Total in half the draws; otherwise some root has no image.
#[derive(Clone, Debug)]
pub struct Renaming {
    image: [Option<usize>; 4],
}

impl Renaming {
    /// The image of `r`; `None` for a root outside the pool.
    pub fn apply(&self, r: Root) -> Option<FlowVariable> {
        let roots = roots();
        let i = roots.iter().position(|v| v.as_root() == Some(r))?;
        self.image[i].map(|j| roots[j])
    }
}

pub fn renaming() -> impl Strategy<Value = Renaming> {
    let total = uniform4(0..4usize).prop_map(|image| Renaming {
        image: image.map(Some),
    });
    let partial = (0..4usize, uniform4(option::of(0..4usize))).prop_map(|(missing, mut image)| {
        image[missing] = None;
        Renaming { image }
    });
    prop_oneof![total, partial]
}

// -- Pinned examples ---------------------------------------------------------------------------

/// `par_i : {classes}`, classes by name.
#[expect(dead_code, reason = "the properties use it")]
pub fn class_guard(i: ArgIdx, classes: &[&str]) -> Guard {
    Guard::class_any(AccessPath::param(i), classes.iter().map(|c| names::ty(c)))
}

/// `par_i ∋ {consts}`.
#[expect(dead_code, reason = "the properties use it")]
pub fn index_guard(i: ArgIdx, consts: &[&str]) -> Guard {
    Guard::index_any(AccessPath::param(i), consts.iter().map(|c| Str::from(*c)))
}

/// `par_i ∋ new`.
#[expect(dead_code, reason = "the properties use it")]
pub fn alloc_guard(i: ArgIdx) -> Guard {
    Guard::index_alloc(AccessPath::param(i))
}

/// The condition of `gs`.
#[expect(dead_code, reason = "the properties use it")]
pub fn cond_of<const N: usize>(gs: [Guard; N]) -> Cond {
    Cond::from_guards(gs)
}

#[cfg(test)]
mod tests {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    use super::*;

    /// Two guards of `c` share a key.
    fn has_shared_key(c: &Cond) -> bool {
        let gs = c.guards();
        gs.iter().enumerate().any(|(i, g)| {
            gs[i + 1..].iter().any(|h| {
                g.path() == h.path() && std::mem::discriminant(g) == std::mem::discriminant(h)
            })
        })
    }

    #[test]
    fn generators_reach_every_shape() {
        let mut runner = TestRunner::deterministic();
        let (mut class, mut konst, mut alloc, mut set) = (false, false, false, false);
        let (mut shared, mut truth, mut never, mut always) = (false, false, false, false);
        let (mut dnf_many, mut merged, mut unmapped) = (false, false, false);
        let guard = guard();
        let cond = cond();
        let conds = conds(CondMode::Dnf);
        let alternatives = alternatives();
        let renamed = (super::cond(), renaming());
        for _ in 0..1000 {
            let g = guard.new_tree(&mut runner).unwrap().current();
            class |= !g.classes().is_empty();
            konst |= !g.consts().is_empty();
            alloc |= g.is_index_alloc();
            set |= g.classes().len() > 1 || g.consts().len() > 1;

            let c = cond.new_tree(&mut runner).unwrap().current();
            shared |= has_shared_key(&c);
            truth |= c.is_always();

            let cs = conds.new_tree(&mut runner).unwrap().current();
            never |= cs.is_empty();
            always |= cs.holds_always();
            dnf_many |= cs.len() >= 2;

            let alts = alternatives.new_tree(&mut runner).unwrap().current();
            if Conds::from_conds_in(CondMode::Dnf, alts.iter().cloned()).len() >= 2 {
                let cart = Conds::from_conds_in(CondMode::Cartesian, alts);
                merged |= cart.len() == 1 && !cart.holds_always();
            }

            let (c, r) = renamed.new_tree(&mut runner).unwrap().current();
            unmapped |= c.map_roots(|root| r.apply(root)).is_none();
        }
        assert!(class && konst && alloc, "a guard kind never appeared");
        assert!(set, "no guard with 2 or more outcomes appeared");
        assert!(shared, "no condition with two guards on one key appeared");
        assert!(truth, "`true` never appeared");
        assert!(never && always, "never or always did not appear");
        assert!(dnf_many, "no DNF antichain of 2 or more members appeared");
        assert!(
            merged,
            "no Cartesian merge of 2 or more alternatives into one guard set appeared"
        );
        assert!(unmapped, "no renaming left a guard's root without an image");
    }

    /// Reads the variables, never sets them: they are process-global.
    #[test]
    fn config_scales_cases() {
        let expected = match std::env::var(CASES) {
            Ok(cases) => cases.parse().unwrap(),
            Err(_) => 7 * scale(),
        };
        assert_eq!(config(7).cases, expected);
    }

    /// Fails, in the child only. Run with `--ignored` it must fail: proof that the child ran
    /// the ignored test instead of skipping it.
    #[test]
    #[ignore = "fails by design: checks that in_own_process runs an ignored test's body"]
    fn in_own_process_runs_an_ignored_test() {
        in_own_process(
            "testing::tests::in_own_process_runs_an_ignored_test",
            || panic!("the child ran the ignored test's body"),
        );
    }

    #[test]
    fn with_mode_restores_dnf() {
        in_own_process("testing::tests::with_mode_restores_dnf", || {
            with_mode(CondMode::Cartesian, || {
                assert_eq!(cond::mode(), CondMode::Cartesian)
            });
            assert_eq!(cond::mode(), CondMode::Dnf);
            let unwound = std::panic::catch_unwind(|| {
                with_mode(CondMode::Cartesian, || panic!("a panic inside with_mode"))
            });
            assert!(unwound.is_err());
            assert_eq!(cond::mode(), CondMode::Dnf);
        });
    }
}
