//! Concurrency stress tests of the lock-free interners, memos and caches, ignored by default:
//!
//! ```text
//! COND_STRESS_SECS=60 COND_STRESS_THREADS=16 cargo test --profile pbt -p ctadl-index-simple \
//!     --lib cond::stress -- --ignored --test-threads 1
//! ```
//!
//! Each test runs for `COND_STRESS_SECS` (default 20) on `COND_STRESS_THREADS` threads (default
//! 16). The memo and interner tests use their own small tables, so slots collide and tables
//! grow while other threads read them; the differential tests run the oracle's programs on
//! every thread at once and check each result against the frozen copy, run on one thread.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Barrier;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::*;
use crate::cond_oracle::{New, Old, Out, PConds, PGuard, Side, State, sample_programs};
use crate::testing::{in_own_process, with_mode};

fn secs() -> Duration {
    let s = std::env::var("COND_STRESS_SECS")
        .ok()
        .and_then(|s| s.parse().ok());
    Duration::from_secs(s.unwrap_or(20))
}

fn threads() -> usize {
    let n = std::env::var("COND_STRESS_THREADS")
        .ok()
        .and_then(|s| s.parse().ok());
    n.unwrap_or(16)
}

/// SplitMix64.
fn rand(s: &mut u64) -> u64 {
    *s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *s;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Runs `body(thread, stop)` on each of `threads()` threads, sets `stop` after `secs()`, and
/// returns what each thread's `body` returned.
fn hammer<R: Send>(body: impl Fn(usize, &AtomicBool) -> R + Sync) -> Vec<R> {
    let stop = AtomicBool::new(false);
    let start = Barrier::new(threads() + 1);
    std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads())
            .map(|t| {
                let (body, stop, start) = (&body, &stop, &start);
                s.spawn(move || {
                    start.wait();
                    body(t, stop)
                })
            })
            .collect();
        start.wait();
        std::thread::sleep(secs());
        stop.store(true, Relaxed);
        hs.into_iter()
            .map(|h| h.join().expect("a stress thread panicked"))
            .collect()
    })
}

// -- Memos -------------------------------------------------------------------------------------

/// Sums the threads' `(hits, stores)` of the memo test `name`, prints them, and checks that
/// both were common.
fn check_counts(name: &str, counts: &[(u64, u64)]) {
    let (h, p): (u64, u64) = counts.iter().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    eprintln!("{name}: {h} hits, {p} stores");
    assert!(h > 1000 && p > 1000);
}

/// What every memo test stores under a key: a function of the key alone, so a value read with
/// the wrong key, or half of one write and half of another, shows.
fn val(k: u64) -> u64 {
    mix(k ^ 0x5555_AAAA_0F0F_F0F0) | 1
}

#[test]
#[ignore = "stress: minutes"]
fn memo16_small_table() {
    static M: Memo16<16> = Memo16::new();
    let tags = [Tag::CondAnd, Tag::Lub, Tag::Covers];
    let counts = hammer(|t, stop| {
        let mut s = t as u64;
        let (mut hits, mut puts) = (0u64, 0u64);
        while !stop.load(Relaxed) {
            let r = rand(&mut s);
            let (tg, k) = (tags[(r % 3) as usize], (r >> 8) % 256);
            let want = val(k ^ (tg as u64) << 56) as u32;
            match M.get(tg, k) {
                Some(v) => {
                    assert_eq!(v, want, "Memo16: key {k} tag {} read {v:#x}", tg as u8);
                    hits += 1;
                }
                None => puts += M.put(tg, k, want) as u64,
            }
        }
        (hits, puts)
    });
    check_counts("memo16", &counts);
}

/// `n` keys of each of two slots of `slot_of`, drawn from `draw`.
fn colliding<K: Clone, S: PartialEq>(
    n: usize,
    mut draw: impl FnMut(&mut u64) -> K,
    slot_of: impl Fn(&K) -> S,
) -> Vec<K> {
    let mut seed = 7;
    let first = draw(&mut seed);
    let a = slot_of(&first);
    let second = loop {
        let k = draw(&mut seed);
        if slot_of(&k) != a {
            break k;
        }
    };
    let b = slot_of(&second);
    let mut out = vec![first, second];
    let (mut na, mut nb) = (1, 1);
    while na < n || nb < n {
        let k = draw(&mut seed);
        let s = slot_of(&k);
        if s == a && na < n {
            na += 1;
            out.push(k);
        } else if s == b && nb < n {
            nb += 1;
            out.push(k);
        }
    }
    out
}

#[test]
#[ignore = "stress: minutes"]
fn wide_memo_colliding_keys() {
    static M: Memo = Memo::new();
    let keys = colliding(
        24,
        |s| [tag(Tag::Discharge) | rand(s) >> 4, rand(s)],
        |k| ptr::from_ref(M.slot(*k)) as usize,
    );
    let counts = hammer(|t, stop| {
        let mut s = t as u64 + 100;
        let (mut hits, mut puts) = (0u64, 0u64);
        while !stop.load(Relaxed) {
            let k = keys[(rand(&mut s) % keys.len() as u64) as usize];
            let want = val(k[0] ^ mix(k[1]));
            match M.get(k) {
                Some(v) => {
                    assert_eq!(v, want, "Memo: key {k:x?} read {v:#x}");
                    hits += 1;
                }
                None => puts += M.put(k, want) as u64,
            }
        }
        (hits, puts)
    });
    check_counts("wide memo", &counts);
}

#[test]
#[ignore = "stress: minutes"]
fn list_memo_colliding_lists() {
    static M: ListMemo = ListMemo::new();
    let tags = [ListTag::FromCondsDnf, ListTag::JoinAllDnf];
    // Lists of 1 to LIST_MAX keys, from a small pool so that one is often a prefix of another.
    let lists = colliding(
        24,
        |s| {
            let t = (rand(s) % 2) as usize;
            let n = 1 + (rand(s) % LIST_MAX as u64) as usize;
            let keys: Vec<u32> = (0..n).map(|_| 64 + (rand(s) % 6) as u32).collect();
            (t, keys)
        },
        |(t, keys)| {
            let head = (tags[*t] as u32) << 8 | keys.len() as u32;
            ptr::from_ref(M.slot(head, keys)) as usize
        },
    );
    let lval = |t: usize, keys: &[u32]| {
        val(keys.iter().fold(t as u64 + 1, |h, &k| mix(h ^ k as u64))) as u32
    };
    let counts = hammer(|th, stop| {
        let mut s = th as u64 + 200;
        let (mut hits, mut puts) = (0u64, 0u64);
        while !stop.load(Relaxed) {
            let (t, keys) = &lists[(rand(&mut s) % lists.len() as u64) as usize];
            let want = lval(*t, keys);
            match M.get(tags[*t], keys) {
                Some(v) => {
                    assert_eq!(v, want, "ListMemo: {keys:?} read {v:#x}");
                    hits += 1;
                }
                None => puts += M.put(tags[*t], keys, want) as u64,
            }
            // A prefix of a list must never read the list's entry.
            if keys.len() > 1 {
                let pre = &keys[..keys.len() - 1];
                if let Some(v) = M.get(tags[*t], pre) {
                    assert_eq!(v, lval(*t, pre), "ListMemo: prefix {pre:?} read {v:#x}");
                }
            }
        }
        (hits, puts)
    });
    check_counts("list memo", &counts);
}

// -- The interner ------------------------------------------------------------------------------

/// A record with a slice in the arena, each part a function of `x`.
struct Rec {
    x: u64,
    y: u64,
    s: &'static [u64],
    z: u64,
}

struct TestArena(Bump<u64>);

impl Arena for TestArena {
    const EMPTY: Self = TestArena(Bump::new());

    fn bytes(&self) -> usize {
        self.0.bytes()
    }
}

fn rec_ok(r: &Rec, x: u64) -> bool {
    r.x == x
        && r.y == mix(x)
        && r.z == !x
        && r.s.len() == (x % 5) as usize + 1
        && r.s
            .iter()
            .enumerate()
            .all(|(i, &v)| v == x.wrapping_mul(i as u64 + 3))
}

#[test]
#[ignore = "stress: minutes"]
fn interner_grows_while_read() {
    type I = Interner<Rec, TestArena, 4, 32>;
    let deadline = Instant::now() + secs();
    let mut rounds = 0;
    while Instant::now() < deadline {
        // A fresh interner each round, so its tables grow from empty while others probe them.
        let it: &'static I = Box::leak(Box::new(I::new()));
        let n: u64 = 4000;
        // Odd rounds keep 10 bits of tag, so probes run long and meet other values' records.
        let narrow = rounds % 2 == 1;
        let h = move |x: u64| {
            if narrow {
                mix(x) & 0x0000_03FF_FFFF_FFFF
            } else {
                mix(x)
            }
        };
        let start = Barrier::new(threads());
        let ids: Vec<Vec<u32>> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..threads())
                .map(|t| {
                    let start = &start;
                    s.spawn(move || {
                        let mut order: Vec<u64> = (0..n).collect();
                        let mut seed = (rounds * 1000 + t) as u64;
                        for i in (1..order.len()).rev() {
                            order.swap(i, (rand(&mut seed) % (i as u64 + 1)) as usize);
                        }
                        let mut ids = vec![0u32; n as usize];
                        start.wait();
                        for (j, &x) in order.iter().enumerate() {
                            // Look up values other threads are likely interning now.
                            let y = order[(j + 7) % order.len()];
                            if let Some(id) = it.find(h(y), |r| r.x == y) {
                                assert!(rec_ok(it.get(id), y), "find: torn record of {y}");
                            }
                            let id = it.intern(
                                h(x),
                                |r| r.x == x,
                                |_, a| Rec {
                                    x,
                                    y: mix(x),
                                    s: a.0.alloc(
                                        (0..(x % 5 + 1) as usize)
                                            .map(|i| x.wrapping_mul(i as u64 + 3)),
                                    ),
                                    z: !x,
                                },
                            );
                            assert!(rec_ok(it.get(id), x), "intern: torn record of {x}");
                            ids[x as usize] = id;
                        }
                        ids
                    })
                })
                .collect();
            hs.into_iter()
                .map(|h| h.join().expect("an interner thread panicked"))
                .collect()
        });
        for t in &ids[1..] {
            assert_eq!(t, &ids[0], "threads got different ids for one value");
        }
        assert_eq!(
            ids[0].iter().collect::<HashSet<_>>().len(),
            n as usize,
            "two values share an id"
        );
        assert_eq!(it.stats().entries, n as usize);
        rounds += 1;
    }
    eprintln!("interner: {rounds} rounds");
}

// -- Guards' words -----------------------------------------------------------------------------

#[test]
#[ignore = "stress: minutes"]
fn guard_words_through_the_cache() {
    // Many more guards than the cache has slots, so slots are overwritten while read.
    let strs: Vec<Str> = (0..16)
        .map(|i| Str::from(format!("s{i}").as_str()))
        .collect();
    let classes: Vec<CallTargetObject> = ["W", "X", "Y", "Z"]
        .iter()
        .map(|c| crate::names::ty(c))
        .collect();
    let guard = |r: u64| -> Guard {
        let p = AccessPath::param((r % 1500) as i16);
        match (r >> 16) % 4 {
            0 => Guard::index_is(p, strs[(r >> 20) as usize % strs.len()]),
            1 => Guard::class_is(p, classes[(r >> 20) as usize % 4]),
            2 => Guard::class_any(
                p,
                [
                    classes[(r >> 20) as usize % 4],
                    classes[(r >> 22) as usize % 4],
                ],
            ),
            _ => Guard::index_alloc(p),
        }
    };
    let words: Vec<HashMap<Guard, u64>> = hammer(|t, stop| {
        let mut s = t as u64 + 300;
        let mut seen: HashMap<Guard, u64> = HashMap::new();
        while !stop.load(Relaxed) {
            let g = guard(rand(&mut s) % (1 << 24));
            let w = g.word();
            assert_eq!(*gref(w), g, "a word names another guard");
            assert_eq!(
                GUARDS.get((w & GID) as u32).word,
                w,
                "a word not its record's"
            );
            if let Some(&old) = seen.get(&g) {
                assert_eq!(old, w, "one guard, two words");
            }
            seen.insert(g, w);
            // Conditions of two guards, built both ways round, are one handle.
            let h = guard(rand(&mut s) % (1 << 24));
            let (a, b) = (Cond::from_guards([g, h]), Cond::from_guards([h, g]));
            assert!(a == b, "{a:?} and {b:?}: one condition, two handles");
        }
        seen
    });
    let mut all: HashMap<Guard, u64> = HashMap::new();
    let mut by_word: HashMap<u64, Guard> = HashMap::new();
    for m in &words {
        for (g, &w) in m {
            assert_eq!(
                *all.entry(*g).or_insert(w),
                w,
                "threads got different words for {g:?}"
            );
            assert_eq!(*by_word.entry(w).or_insert(*g), *g, "one word, two guards");
        }
    }
    eprintln!("guard words: {} guards", all.len());
}

// -- The public API, against the frozen copy ---------------------------------------------------

/// Runs `prog` on a fresh state of `S`: every step's result and the antichains it ended with.
fn run<S: Side>(prog: &[crate::cond_oracle::Op]) -> (Vec<Out>, State<S>) {
    let mut st = State::<S>::default();
    let outs = prog.iter().map(|op| st.step(op)).collect();
    (outs, st)
}

/// The oracle's programs on every thread at once, each step checked against the frozen copy on
/// one thread; and across all threads, equal handles for equal values and only for them.
fn differential(m: CondMode) {
    with_mode(m, || {
        Old::set_mode(m);
        let deadline = Instant::now() + secs();
        let (progs_per_round, len) = (4, 150);
        let mut seed = 0x5EED_0000 + m as u64 * 1_000_000;
        let mut conds_of: HashMap<Conds, PConds> = HashMap::new();
        let mut conds_by: BTreeMap<PConds, Conds> = BTreeMap::new();
        let mut cond_of: HashMap<Cond, Vec<PGuard>> = HashMap::new();
        let mut cond_by: BTreeMap<Vec<PGuard>, Cond> = BTreeMap::new();
        let steps = AtomicU64::new(0);
        let mut rounds = 0;
        while Instant::now() < deadline {
            let progs = sample_programs(seed, progs_per_round, len);
            let expected: Vec<Vec<Out>> = progs.iter().map(|p| run::<Old>(p).0).collect();
            let start = Barrier::new(threads());
            let results: Vec<Vec<(Vec<Conds>, Vec<Cond>)>> = std::thread::scope(|s| {
                let hs: Vec<_> = (0..threads())
                    .map(|t| {
                        let (progs, expected, start, steps) = (&progs, &expected, &start, &steps);
                        s.spawn(move || {
                            start.wait();
                            (0..progs.len())
                                .map(|j| {
                                    let p = (t + j) % progs.len();
                                    let (outs, st) = run::<New>(&progs[p]);
                                    for (i, (n, o)) in outs.iter().zip(&expected[p]).enumerate() {
                                        assert!(
                                            n == o,
                                            "seed {seed:#x} program {p} step {i}: {:?}\n  new: {n:?}\n  old: {o:?}",
                                            progs[p][i]
                                        );
                                    }
                                    steps.fetch_add(outs.len() as u64, Relaxed);
                                    let xs = st.conds().to_vec();
                                    let cs = xs.iter().flat_map(New::members).collect();
                                    (xs, cs)
                                })
                                .collect()
                        })
                    })
                    .collect();
                hs.into_iter()
                    .map(|h| h.join().expect("a program thread panicked"))
                    .collect()
            });
            for (xs, cs) in results.iter().flatten() {
                for x in xs {
                    let p = New::plain_conds(x);
                    assert_eq!(
                        conds_of.entry(x.clone()).or_insert_with(|| p.clone()),
                        &p,
                        "one Conds handle, two values"
                    );
                    assert!(
                        *conds_by.entry(p.clone()).or_insert_with(|| x.clone()) == *x,
                        "one antichain, two handles: {p:?}"
                    );
                }
                for c in cs {
                    let p = New::plain_cond(c);
                    assert_eq!(
                        cond_of.entry(c.clone()).or_insert_with(|| p.clone()),
                        &p,
                        "one Cond handle, two values"
                    );
                    assert!(
                        *cond_by.entry(p.clone()).or_insert_with(|| c.clone()) == *c,
                        "one condition, two handles: {p:?}"
                    );
                }
            }
            seed += 1;
            rounds += 1;
        }
        Old::set_mode(CondMode::Dnf);
        assert!(rounds > 0 && steps.load(Relaxed) > 0, "no program ran");
        // Past the test harness's capture, which the child of `in_own_process` keeps.
        use std::io::Write;
        let _ = writeln!(
            std::io::stderr(),
            "differential {m:?}: {rounds} rounds, {} steps, {} antichains, {} conditions",
            steps.load(Relaxed),
            conds_of.len(),
            cond_of.len()
        );
    });
}

#[test]
#[ignore = "stress: minutes"]
fn differential_dnf() {
    in_own_process("cond::stress::differential_dnf", || {
        differential(CondMode::Dnf)
    });
}

#[test]
#[ignore = "stress: minutes"]
fn differential_cartesian() {
    in_own_process("cond::stress::differential_cartesian", || {
        differential(CondMode::Cartesian)
    });
}
