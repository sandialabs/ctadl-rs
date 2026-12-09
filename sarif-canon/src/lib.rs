//! The canonical form of the results of a SARIF run, so that two SARIF files can be compared
//! result by result with [`multiset-diff`].
//!
//! A raw run ([`types::RawRun`]) is what a parser keeps of one SARIF run, over an atom type `A`
//! that stands for interned strings. Its canonical results ([`types::CanonResult`]) replace
//! references by what they name, drop per-run numbers, and sort every collection whose order
//! SARIF gives no meaning, keeping the order of a thread flow's steps.
//!
//! The code is verified with Verus, for inputs of any size, against the specs and theorems of
//! `order-laws` and `multiset-diff`, so verifying it imports those crates' exported specs, as
//! `nix build .#checks.<system>.verus` does. A plain `cargo build` erases the specs and proofs,
//! leaving the code.
//!
//! What is proved:
//!
//! - The order on each canonical type is total and `Equal` exactly on equal values
//!   ([`order`]).
//! - The merge sort's output is a sorted permutation of its input, and the sorted permutation
//!   is unique ([`sort`]).
//! - The primitives meet their contracts and are unchanged by renumbering a table or
//!   permuting a bag ([`prims`]).
//! - [`canon_run`] and [`canon_runs`] return exactly the canonical form `spec_canon_runs`
//!   defines, error included, sorted by the order on results ([`canon`]).
//! - A path result's ends, its `source` and `sink`, and an absorbing result's `absorbed` end,
//!   with its callee, argument, `callSitesReached` and `flowPathLength`, are part of its
//!   canonical form: the order on results compares each end's vertex, owner, caller, physical
//!   locations and saturating flag, then the callee, argument, `callSitesReached` and
//!   `flowPathLength` ([`order`]), and the canonical form sorts each end's physical locations
//!   ([`canon`]), as `canon_end_u32` does with `u32` atoms. Permuting those locations is one of
//!   the steps `theorem_canon_invariant` allows.
//! - End to end (`theorems`), `theorem_canon_invariant`: any number of steps each permuting
//!   unordered collections or renumbering a run's `logicalLocations` with every reference
//!   into it leaves the canonical form, or its absence, unchanged.
//! - End to end (`theorems`), `theorem_diff_empty_iff_equal`: on sorted canonical results,
//!   `multiset_diff` reports exactly the results whose numbers of occurrences differ, so
//!   it reports nothing exactly when the two multisets are equal.
//! - [`label_pairs`] returns exactly the label pairs `spec_wit` says a file's path results
//!   witness, sorted by the order on pairs and without repeats, for every file: a side with no
//!   label, as `side` reads an absent or empty list, pairs as `None`.
//! - End to end (`theorems`), `theorem_label_pairs_diff`: on two such sequences,
//!   `multiset_diff` reports exactly the pairs in one and not the other, each once, so it
//!   reports nothing exactly when the two sets are equal.
//!
//! `smoke` checks the statements against concrete runs and label rows. Every proof is
//! complete.
//!
//! [`multiset-diff`]: ::multiset_diff
//! [`canon_run`]: canon::canon_run
//! [`canon_runs`]: canon::canon_runs
//! [`label_pairs`]: label_pairs::label_pairs

use vstd::prelude::*;

// The specs exist only when Verus compiles the crate.
#[cfg(verus_keep_ghost)]
#[allow(unused_imports)]
use multiset_diff::sorted;
#[cfg(verus_keep_ghost)]
#[allow(unused_imports)]
use order_laws::{computes, eqv, le, lt, total_order};

pub mod canon;
pub mod label_pairs;
pub mod order;
pub mod prims;
pub mod sort;
pub mod types;
pub mod u32_atoms;

// Statements and proofs only, which a plain build erases.
#[cfg(verus_keep_ghost)]
mod smoke;
#[cfg(verus_keep_ghost)]
mod theorems;

verus! {

spec fn u32_ord(x: u32, y: u32) -> std::cmp::Ordering {
    if x < y {
        std::cmp::Ordering::Less
    } else if x > y {
        std::cmp::Ordering::Greater
    } else {
        std::cmp::Ordering::Equal
    }
}

/// Uses `multiset-diff`'s specs and one of its theorems, so the check fails if they cannot be
/// imported.
proof fn smoke_imports_multiset_diff(a: &[u32], b: &[u32])
    requires
        sorted(|x: u32, y: u32| u32_ord(x, y), a@),
        sorted(|x: u32, y: u32| u32_ord(x, y), b@),
        a@.len() <= usize::MAX,
        b@.len() <= usize::MAX,
{
    let ord = |x: u32, y: u32| u32_ord(x, y);
    assert(total_order(ord));
    multiset_diff::proofs::theorem_no_value_twice(ord, a, b);
}

} // verus!

#[cfg(test)]
mod test_util {
    use vstd::prelude::*;

    verus! {

    /// A ghost argument for tests, which a plain build erases.
    pub fn ghost<T>() -> Ghost<T> {
        Ghost(arbitrary())
    }

    } // verus!
}
