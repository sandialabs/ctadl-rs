//! Property-test support: case counts, running a test in its own process, and strategies for
//! access paths.
//!
//! Compiled for this crate's tests, and for other crates' tests through the `proptest` feature.
//!
//! Environment variables:
//!
//! - `CTADL_PBT_SCALE`: multiplies every property's quick case count (default 1). Above 1, segment
//!   lists also grow longer.
//! - `PROPTEST_CASES`: when set, the case count of every property, whatever its quick count.
//! - `CTADL_PBT_FAILURES`: a directory to persist failing cases under, one file per source file,
//!   instead of proptest's `proptest-regressions/` beside the sources.

use std::panic::Location;
use std::path::{Component, Path};
use std::process::Command;

use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::{Config as ProptestConfig, FileFailurePersistence};

use crate::cir::{Offset, PathSegment, path};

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
        let relative: std::path::PathBuf = Path::new(source)
            .components()
            .filter(|c| matches!(c, Component::Normal(_)))
            .collect();
        let file = Path::new(&dir).join(relative).with_extension("txt");
        let file: &'static str = Box::leak(file.to_string_lossy().into_owned().into_boxed_str());
        config.failure_persistence = Some(Box::new(FileFailurePersistence::Direct(file)));
    }
    config
}

/// Runs `body` in a child process, for a test that changes a process-global setting.
///
/// `name` is the test's full name as the test binary lists it (e.g. `module::tests::name`). The
/// test binary re-runs itself with only that test and `CTADL_PBT_CHILD` set; the child, which
/// inherits the environment, runs `body`, and the test fails if the child does.
pub fn in_own_process(name: &str, body: impl FnOnce()) {
    if std::env::var_os(CHILD).is_some() {
        body();
        return;
    }
    let exe = std::env::current_exe().expect("the test binary's path");
    let status = Command::new(exe)
        .args(["--exact", name, "--test-threads", "1"])
        .env(CHILD, "1")
        .status()
        .expect("spawn the test binary");
    assert!(
        status.success(),
        "{name}: the child process failed ({status})"
    );
}

/// The longest segment list [`segments`] draws: 8, or 24 when `CTADL_PBT_SCALE` is above 1.
fn max_len() -> usize {
    if scale() > 1 { 24 } else { 8 }
}

/// Field names: mostly `a`, `b` or `c`, so prefixes collide, else [`field_name`]. Shrinks
/// toward `a`.
fn segment_name() -> impl Strategy<Value = String> {
    prop_oneof![
        80 => select(vec!["a", "b", "c"]).prop_map(str::to_owned),
        20 => field_name(),
    ]
}

/// Any non-empty field name, biased toward the characters and words the path syntax treats
/// specially (`.`, `\`, `[`, `]`, `#`, `$`, `deref`, `#value`) and toward non-ASCII.
pub fn field_name() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        3 => "[a-z]{1,3}",
        3 => select(vec![".", "\\", "[", "]", "#", "$", "deref", "#value", "[0]", "é", "名", "🦀"])
            .prop_map(str::to_owned),
        1 => any::<char>().prop_map(String::from),
    ];
    prop::collection::vec(piece, 1..=4).prop_map(|pieces| pieces.concat())
}

/// Offsets: mostly from {0, ±4, ±8}, else any `i64`, else an extreme ({`i64::MIN`,
/// `i64::MIN + 1`, -1, 1, `i64::MAX`}). Shrinks toward 0.
pub fn offset() -> impl Strategy<Value = i64> {
    prop_oneof![
        70 => select(vec![0, 4, -4, 8, -8]),
        20 => any::<i64>(),
        10 => select(vec![-1, 1, i64::MIN, i64::MIN + 1, i64::MAX]),
    ]
}

fn segment() -> impl Strategy<Value = PathSegment> {
    prop_oneof![
        40 => segment_name().prop_map(PathSegment::field),
        35 => offset().prop_map(|k| PathSegment::Offset(Offset(k))),
        15 => Just(PathSegment::Deref),
        10 => Just(PathSegment::Value),
    ]
}

/// Segment lists, not normalized, of length 0..=8 (0..=24 when `CTADL_PBT_SCALE` is above 1).
/// Shrinks toward shorter lists, fields named `a` and offset 0.
pub fn segments() -> impl Strategy<Value = Vec<PathSegment>> {
    prop::collection::vec(segment(), 0..=max_len())
}

/// [`segments`] in normal form.
pub fn normal_segments() -> impl Strategy<Value = Vec<PathSegment>> {
    segments().prop_map(path::normalize)
}

#[cfg(test)]
mod tests {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    use super::*;

    #[test]
    fn segments_reach_every_kind() {
        let extremes = [i64::MIN, i64::MIN + 1, -1, 1, i64::MAX];
        let (mut field, mut offset, mut deref, mut value) = (false, false, false, false);
        let (mut pool_name, mut other_name, mut extreme, mut zero) = (false, false, false, false);
        let mut runner = TestRunner::deterministic();
        let strategy = segments();
        for _ in 0..1000 {
            for seg in strategy.new_tree(&mut runner).unwrap().current() {
                match seg {
                    PathSegment::Field(name) => {
                        assert!(!name.is_empty(), "drew an empty field name");
                        field = true;
                        if ["a", "b", "c"].contains(&&*name) {
                            pool_name = true;
                        } else {
                            other_name = true;
                        }
                    }
                    PathSegment::Offset(Offset(k)) => {
                        offset = true;
                        extreme |= extremes.contains(&k);
                        zero |= k == 0;
                    }
                    PathSegment::Deref => deref = true,
                    PathSegment::Value => value = true,
                }
            }
        }
        assert!(
            field && offset && deref && value,
            "a segment kind never appeared"
        );
        assert!(pool_name, "no pool name appeared");
        assert!(other_name, "no name outside the pool appeared");
        assert!(extreme, "no extreme offset appeared");
        assert!(zero, "no [0] appeared");
    }

    /// Reads the variables, never sets them: they are process-global.
    #[test]
    fn config_scales_cases() {
        let expected = match std::env::var(CASES) {
            Ok(cases) => cases.parse().unwrap(),
            Err(_) => 10 * scale(),
        };
        assert_eq!(config(10).cases, expected);
    }
}
