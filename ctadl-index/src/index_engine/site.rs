//! The gate of the deep-read rules.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The gate of the rules that compute what a deep read reads. The program holds one only when
/// the run has a deep summary. It counts the scans of `locals` that the gated rule starts, so a
/// run can show that without deep summaries the rule never ran. It compares and hashes by
/// identity, as [`PathSetRef`](super::path_set::PathSetRef) does.
#[derive(Clone, Default)]
pub struct DeepOn(Arc<AtomicUsize>);

impl DeepOn {
    /// Counts one scan and lets it go ahead.
    #[inline]
    pub fn scan(&self) -> bool {
        self.0.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// The scans counted so far.
    pub fn scans(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

impl PartialEq for DeepOn {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for DeepOn {}
impl std::hash::Hash for DeepOn {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_usize(Arc::as_ptr(&self.0) as usize);
    }
}
impl std::fmt::Debug for DeepOn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DeepOn({} scans)", self.scans())
    }
}
