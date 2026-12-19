//! The memo of `Conds::and` never returns a wrong value.
//!
//! Through `and` only: the expected value of `a ∧ b` is `from_conds_in(m, pairwise Cond::and)`,
//! which no memo touches. DNF runs in the test binary's threads, Cartesian in a child process
//! per test.

use std::collections::HashSet;

use super::*;
use crate::testing::{in_own_process, with_mode};

/// `a ∧ b` without the memo.
fn product(m: CondMode, a: &Conds, b: &Conds) -> Conds {
    Conds::from_conds_in(m, a.iter().flat_map(|x| b.iter().map(move |y| x.and(y))))
}

// -- Property 5: one pair at a time ---------------------------------------------------------

/// `a.and(b)` is the product on the first call, on a repeated call, and swapped.
fn check_and_memo(m: CondMode, a: &Conds, b: &Conds) -> TestCaseResult {
    let want = product(m, a, b);
    prop_assert_eq!(&a.and(b), &want, "{:?} ∧ {:?}", a, b);
    prop_assert_eq!(&a.and(b), &want, "{:?} ∧ {:?}, repeated", a, b);
    prop_assert_eq!(&b.and(a), &want, "{:?} ∧ {:?}, swapped", b, a);
    Ok(())
}

fn and_memo_agrees_with_the_product(m: CondMode, quick: u32) {
    run(quick, (conds(m), conds(m)), |(a, b)| {
        check_and_memo(m, &a, &b)
    });
}

#[test]
fn and_memo_agrees_with_the_product_dnf() {
    and_memo_agrees_with_the_product(CondMode::Dnf, 1_000);
}

#[test]
fn and_memo_agrees_with_the_product_cartesian() {
    in_own_process(
        "cond::props::memo::and_memo_agrees_with_the_product_cartesian",
        || {
            with_mode(CondMode::Cartesian, || {
                and_memo_agrees_with_the_product(CondMode::Cartesian, 256)
            })
        },
    );
}

// -- Property 5: many pairs, and threads ----------------------------------------------------

/// The distinct handles of a batch: 92 make 4,186 unordered pairs, the fewest that reach 4,096.
const HANDLES: usize = 92;

/// The handles that are neither never nor always, distinct, the first [`HANDLES`] of them.
fn handles(drawn: Vec<Conds>) -> Vec<Conds> {
    let mut seen = HashSet::new();
    drawn
        .into_iter()
        .filter(|x| !x.is_empty() && !x.holds_always() && seen.insert(x.clone()))
        .take(HANDLES)
        .collect()
}

/// A Fisher–Yates shuffle of `v` driven by `seed`.
fn shuffle<T>(v: &mut [T], mut seed: u64) {
    for i in (1..v.len()).rev() {
        // xorshift64; `| 1` keeps a zero seed from sticking at zero.
        seed |= 1;
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        v.swap(i, (seed % (i as u64 + 1)) as usize);
    }
}

/// Every pair of distinct handles is `and`ed and checked, then all again, after the table holds
/// them all; then 8 threads each `and` every pair of one shuffled vector at once.
fn check_and_memo_under_load(m: CondMode, drawn: Vec<Conds>, seed: u64) -> TestCaseResult {
    let hs = handles(drawn);
    prop_assume!(hs.len() == HANDLES, "{} distinct handles drawn", hs.len());
    let mut pairs: Vec<(Conds, Conds, Conds)> = Vec::new();
    for (i, a) in hs.iter().enumerate() {
        for b in &hs[i + 1..] {
            pairs.push((a.clone(), b.clone(), product(m, a, b)));
        }
    }
    prop_assert!(pairs.len() >= 4_096);
    for pass in ["first", "second"] {
        for (a, b, want) in &pairs {
            prop_assert_eq!(&a.and(b), want, "{:?} ∧ {:?}, {} pass", a, b, pass);
        }
    }
    shuffle(&mut pairs, seed);
    let wrong: Vec<String> = std::thread::scope(|s| {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                s.spawn(|| {
                    pairs
                        .iter()
                        .filter(|(a, b, want)| a.and(b) != *want)
                        .map(|(a, b, want)| format!("{a:?} ∧ {b:?} is not {want:?}"))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|t| t.join().expect("a thread panicked"))
            .collect()
    });
    prop_assert!(wrong.is_empty(), "under 8 threads: {}", wrong.join("; "));
    Ok(())
}

fn and_memo_holds_under_load(m: CondMode) {
    // `conds(m)` is never or always in a fifth of draws, and in Cartesian a merge is often
    // `true`; single conditions make up the count.
    let handle = prop_oneof![conds(m), cond().prop_map(Conds::single)];
    let strategy = (vec(handle, 4 * HANDLES), any::<u64>());
    run(8, strategy, |(drawn, seed)| {
        check_and_memo_under_load(m, drawn, seed)
    });
}

#[test]
fn and_memo_holds_under_load_dnf() {
    and_memo_holds_under_load(CondMode::Dnf);
}

#[test]
fn and_memo_holds_under_load_cartesian() {
    in_own_process(
        "cond::props::memo::and_memo_holds_under_load_cartesian",
        || {
            with_mode(CondMode::Cartesian, || {
                and_memo_holds_under_load(CondMode::Cartesian)
            })
        },
    );
}
