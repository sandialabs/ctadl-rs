//! Sizing hashbrown's own tables, for the index engine's heap reports.
//!
//! A [`HybridSet`](crate::HybridSet) reports its own bytes, but the hashbrown maps holding such
//! sets report only `capacity()`. These three items model hashbrown's layout to turn a capacity
//! into bytes. They live in this crate so that the tests pinning them against `HybridSet` and a
//! real hashbrown table can sit beside the code they test.

/// Width in bytes of hashbrown's SIMD control group.
///
/// On top of one control byte per bucket, every table's allocation carries `Group::WIDTH`
/// trailing control bytes. The heap estimators below need that width, and hashbrown does not
/// export it. hashbrown picks the implementation by target feature
/// (`hashbrown-0.16.1/src/control/group/mod.rs`); we mirror that choice here.
pub const HB_GROUP_WIDTH: usize = if cfg!(all(
    target_feature = "sse2",
    any(target_arch = "x86", target_arch = "x86_64"),
    not(miri)
)) {
    16 // sse2
} else if cfg!(all(
    target_arch = "aarch64",
    target_feature = "neon",
    target_endian = "little",
    not(miri)
)) {
    8 // neon
} else {
    std::mem::size_of::<usize>() // generic fallback: Group is a usize
};

/// Number of buckets hashbrown allocated for a table that reports `capacity`. Returns 0 if the
/// table has never allocated.
///
/// This inverts hashbrown's `bucket_mask_to_capacity`. A table of `b >= 8` buckets reports
/// `b / 8 * 7`, keeping 12.5% of its slots empty. The smallest table has `b == 4` and reports
/// 3, so the floor is **4** buckets, not 8. `capacity_to_buckets` does lift the minimum to 8 or
/// 16 buckets for elements narrower than 4 bytes. We do not model that lift, because the
/// `capacity` the table reports already reflects it.
pub fn hb_buckets(capacity: usize) -> usize {
    if capacity == 0 {
        return 0;
    }
    (capacity * 8).div_ceil(7).next_power_of_two().max(4)
}

/// Estimated heap bytes held by a hashbrown table whose element type is `elem` bytes wide and
/// whose `capacity()` is `capacity`. The estimate includes load-factor slack, because it prices
/// the buckets actually allocated rather than the elements stored.
///
/// For any element whose alignment is at most [`HB_GROUP_WIDTH`], this reproduces hashbrown's
/// `calculate_layout_for` exactly: element slots padded up to the control alignment, then one
/// control byte per bucket, plus a [`HB_GROUP_WIDTH`] mirror. Every type we measure through
/// this is 8-byte-aligned, so the estimate is exact. An element with a stricter alignment would
/// allocate slightly more padding than we report.
pub fn hb_bytes(capacity: usize, elem: usize) -> usize {
    let buckets = hb_buckets(capacity);
    if buckets == 0 {
        return 0;
    }
    buckets
        .saturating_mul(elem)
        .next_multiple_of(HB_GROUP_WIDTH)
        + buckets
        + HB_GROUP_WIDTH
}
