//! Proptest support for this crate's properties and for ctadl-index's `PathGroup` property: case
//! counts natively and under Miri, and the longest operation sequence.
//!
//! Compiled for this crate's tests, and for other crates' tests through the `testing` feature.
//!
//! Environment variables (under Miri, only those its `-Zmiri-env-forward` names):
//!
//! - `CTADL_PBT_SCALE`: multiplies every property's case count (default 1).
//! - `PROPTEST_CASES`: when set, the case count of every property, whatever its own count.
//! - `CTADL_PBT_FAILURES`: a directory to persist failing cases under, one file per source file,
//!   instead of proptest's `proptest-regressions/` beside the sources. Ignored under Miri.

use std::panic::Location;
use std::path::{Component, Path};

use proptest::test_runner::{Config as ProptestConfig, FileFailurePersistence, RngAlgorithm};

const SCALE: &str = "CTADL_PBT_SCALE";
const CASES: &str = "PROPTEST_CASES";
const FAILURES: &str = "CTADL_PBT_FAILURES";

/// The longest operation sequence a property draws: shorter under Miri, which interprets each
/// operation, but past `SMALL` = 64 either way, so sequences still promote.
pub const OPS_MAX: usize = if cfg!(miri) { 150 } else { 300 };

/// How long a failing case may shrink under Miri, in milliseconds: 10 minutes.
const MIRI_MAX_SHRINK_TIME_MS: u32 = 600_000;

/// The factor from `CTADL_PBT_SCALE`, 1 when unset.
pub fn scale() -> u32 {
    match std::env::var(SCALE) {
        Ok(s) => s
            .parse()
            .unwrap_or_else(|_| panic!("{SCALE}={s:?} is not a non-negative integer")),
        Err(_) => 1,
    }
}

/// The configuration for a property that runs `quick` cases natively and `miri` cases under Miri,
/// each times `CTADL_PBT_SCALE`, unless `PROPTEST_CASES` is set.
///
/// Natively, under `CTADL_PBT_FAILURES`, failing cases persist in a file named for the caller's
/// source file. Under Miri, failing cases do not persist (isolation forbids file access), the RNG
/// is XorShift (far cheaper to interpret than ChaCha), and shrinking stops after 10 minutes.
#[track_caller]
pub fn config(quick: u32, miri: u32) -> ProptestConfig {
    let source = Location::caller().file();
    let mut config = ProptestConfig::default();
    if std::env::var_os(CASES).is_none() {
        let cases = if cfg!(miri) { miri } else { quick };
        config.cases = cases.saturating_mul(scale());
    }
    if cfg!(miri) {
        config.rng_algorithm = RngAlgorithm::XorShift;
        config.failure_persistence = None;
        config.max_shrink_time = MIRI_MAX_SHRINK_TIME_MS;
    } else if let Some(dir) = std::env::var_os(FAILURES) {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the variables, never sets them: they are process-global.
    #[test]
    fn config_scales_cases() {
        let config = config(10, 3);
        let expected = match std::env::var(CASES) {
            Ok(cases) => cases.parse().unwrap(),
            Err(_) => (if cfg!(miri) { 3 } else { 10 }) * scale(),
        };
        assert_eq!(config.cases, expected);
        if cfg!(miri) {
            assert!(config.failure_persistence.is_none());
            assert_eq!(config.rng_algorithm, RngAlgorithm::XorShift);
        }
    }
}
