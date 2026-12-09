//! When an index's fixpoint stops before it is reached, and why: at its time limit, or once the
//! process's memory footprint reaches its memory limit. Asked at each point the fixpoint can
//! stop.

use std::time::Duration;

use serde::Serialize;

/// Which limit stopped a fixpoint. Its strings are the message ids and the `stopReason`
/// property of `CTADL0114.index-stopped`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StopReason {
    Timeout,
    MemoryLimit,
}

impl StopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            StopReason::Timeout => "timeout",
            StopReason::MemoryLimit => "memory-limit",
        }
    }
}

/// Decides, at each check, whether a fixpoint stops, and keeps why it did.
#[derive(Debug)]
pub struct StopPolicy {
    time_limit: Duration,
    memory_limit: Option<u64>,
    reason: Option<StopReason>,
    stop_footprint_bytes: Option<u64>,
    warned_no_reading: bool,
}

impl StopPolicy {
    /// `time_limit` is `Duration::MAX` for no time limit; `memory_limit` is in bytes of
    /// footprint.
    pub fn new(time_limit: Duration, memory_limit: Option<u64>) -> Self {
        StopPolicy {
            time_limit,
            memory_limit,
            reason: None,
            stop_footprint_bytes: None,
            warned_no_reading: false,
        }
    }

    /// Whether the fixpoint stops after running for `elapsed`. The time limit is tested first,
    /// so it wins when both are reached. `footprint` is called only when a memory limit is set,
    /// and the run stops when its reading is at or over the limit; a failed reading (`None`)
    /// does not stop it.
    pub fn check(
        &mut self,
        elapsed: Duration,
        footprint: impl FnOnce() -> Option<u64>,
    ) -> Option<StopReason> {
        if self.time_limit != Duration::MAX && elapsed >= self.time_limit {
            self.reason = Some(StopReason::Timeout);
        } else if let Some(limit) = self.memory_limit {
            match footprint() {
                Some(bytes) if bytes >= limit => {
                    self.reason = Some(StopReason::MemoryLimit);
                    self.stop_footprint_bytes = Some(bytes);
                }
                Some(_) => {}
                None if !self.warned_no_reading => {
                    self.warned_no_reading = true;
                    log::warn!(
                        "could not read the process's memory footprint, so the index's memory \
                         limit was not checked; later failed readings are not logged"
                    );
                }
                None => {}
            }
        }
        self.reason
    }

    /// Why the fixpoint stopped, or `None` while no check has stopped it.
    pub fn reason(&self) -> Option<StopReason> {
        self.reason
    }

    /// The footprint reading a memory stop stopped at, in bytes.
    pub fn stop_footprint_bytes(&self) -> Option<u64> {
        self.stop_footprint_bytes
    }
}

/// Refuses a memory limit where there is no footprint to check it against. `reading` is one
/// footprint reading taken before indexing.
pub fn check_memory_limit_supported(reading: Option<u64>) -> Result<(), String> {
    reading.map(drop).ok_or_else(|| {
        "--index-memory-limit needs a reading of the process's memory footprint, which ctadl \
         has only on macOS and Linux"
            .to_string()
    })
}

#[cfg(test)]
mod tests {
    use ctadl_import::notifications::INDEX_STOPPED;

    use super::*;

    const SEC: Duration = Duration::from_secs(1);

    fn no_reading() -> Option<u64> {
        panic!("read the footprint with no memory limit set")
    }

    #[test]
    fn a_memory_limit_stops_at_or_over_it() {
        for (reading, stop) in [(9, None), (10, Some(10)), (11, Some(11))] {
            let mut policy = StopPolicy::new(Duration::MAX, Some(10));
            let reason = policy.check(SEC, || Some(reading));
            assert_eq!(
                reason,
                stop.map(|_| StopReason::MemoryLimit),
                "reading {reading}"
            );
            assert_eq!(policy.reason(), reason, "reading {reading}");
            assert_eq!(policy.stop_footprint_bytes(), stop, "reading {reading}");
        }
    }

    #[test]
    fn a_failed_reading_does_not_stop() {
        let mut policy = StopPolicy::new(Duration::MAX, Some(10));
        assert_eq!(policy.check(SEC, || None), None);
        assert_eq!(policy.reason(), None);
        assert_eq!(
            policy.check(2 * SEC, || Some(11)),
            Some(StopReason::MemoryLimit)
        );
        assert_eq!(policy.stop_footprint_bytes(), Some(11));
    }

    #[test]
    fn time_wins_a_tie() {
        let mut policy = StopPolicy::new(SEC, Some(10));
        assert_eq!(policy.check(SEC, || Some(11)), Some(StopReason::Timeout));
        assert_eq!(policy.reason(), Some(StopReason::Timeout));
        assert_eq!(policy.stop_footprint_bytes(), None);
    }

    #[test]
    fn without_a_memory_limit_the_footprint_is_never_read() {
        let mut unlimited = StopPolicy::new(Duration::MAX, None);
        let mut timed = StopPolicy::new(10 * SEC, None);
        for secs in [0, 1, 9, 1 << 40] {
            assert_eq!(unlimited.check(Duration::from_secs(secs), no_reading), None);
        }
        assert_eq!(timed.check(9 * SEC, no_reading), None);
        assert_eq!(timed.check(10 * SEC, no_reading), Some(StopReason::Timeout));
    }

    #[test]
    fn stop_reasons_serialize_as_the_notification_ids() {
        for (reason, id) in [
            (StopReason::Timeout, "timeout"),
            (StopReason::MemoryLimit, "memory-limit"),
        ] {
            assert_eq!(reason.as_str(), id);
            assert!(
                INDEX_STOPPED
                    .messages
                    .iter()
                    .any(|(message, _)| *message == id),
                "{id}"
            );
            assert_eq!(serde_json::to_value(reason).unwrap(), id);
        }
    }

    #[test]
    fn a_memory_limit_needs_a_footprint_reading() {
        let err = check_memory_limit_supported(None).unwrap_err();
        assert!(err.contains("--index-memory-limit"), "{err}");
        assert_eq!(check_memory_limit_supported(Some(0)), Ok(()));
    }
}
