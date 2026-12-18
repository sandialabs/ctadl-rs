/*! Lookups by constant key, specialized at import.

Some programs look objects up by an `int` key through a chain of static methods that decode the
key and branch on it. An obfuscated dependency-injection container is the large case: `Di.get(id)`
passes the id down to a dispatcher that switches on `(id >> 14) & 0x7f` into one of a few dozen
tables, each of which switches on `id & 0x3fff` into a case that builds one object:

```text
Di.get(I):           return A04(ctx, ctx, p0)
X/1Yv.A00(I, …):     v0 = (p0 >> 14) & 0x7f; packed-switch v0 → X/1Yv.A01(p0, …), X/1lZ.A00(p0, …), …
X/1Yv.A01(I, …):     v1 = p0 & 0x3fff; if v1 > 0x118 …; packed-switch v1 → new C; <init>; return
caller:              const v0, 0x3b; invoke-static {v0}, Di.get(I)
```

Lowered as is, every branch on the key is a nondeterministic branch, so every lookup returns the
union of every object any key builds, and that union reaches the result of every call. In a large
app that can be thousands of classes at tens of thousands of call sites.

Almost every call passes a constant key. This module finds the *key functions* -- static methods
with an `int` parameter that they branch on, or pass on as the key of another key function -- and
the call sites that pass one a constant. For each key `k` some site needs, a key function `f` gets
a specialization `f$key<k>`: a copy of `f` with every branch on the key folded to the way `k`
goes, and with each call that passes the key on redirected to the callee's specialization for
the key it computes. A constant-key site calls the specialization. A site whose key is not a
known constant still calls `f`, whose body is unchanged, so nothing is lost -- unless `f` is a
massive dispatcher (see [`KeyedCalls::massive`]): that call is dropped, which is unsound by
design, and reported as `CTADL0117.massive-dispatcher-calls-dropped`.

This is sound because the specialization only runs with the key it is named for: the one call
that reaches it passes that constant, and a nested call passes what the specialized function
computes from it. Folding a branch on a value the copy knows is ordinary constant folding.

A specialization is made only when it is small: when the code `k` reaches in `f` is at most
[`SMALL`] instructions or a quarter of `f`. Otherwise copying `f` would cost more than the union it
removes.
*/

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use hashbrown::hash_map::HashMap;
use hashbrown::hash_set::HashSet;
use smallvec::SmallVec;

use dex_reader::DexParser;
use dex_reader::basic_blocks::{basic_blocks, block_successors};
use dex_reader::instructions::{Instruction, Reg};
use dex_reader::parser::{DecodedCodeItem, decode_code_item};
use dex_reader::types::{ACC_STATIC, CodeItem};

use crate::merged::{Switch, switch_at};

/// A specialization is made when the code its key reaches is at most this many instructions, or
/// at most a quarter of the function.
const SMALL: usize = 256;

/// A dispatcher that branches on its key at least this many ways is massive (see
/// [`KeyedCalls::massive`]).
const MASSIVE_WAYS: usize = 64;

/// The most operations a key expression records; a longer one is not followed.
const MAX_OPS: usize = 6;

/// The most specializations made in all, and of any one function.
const MAX_SPECIALIZATIONS: usize = 400_000;
const MAX_PER_FUNCTION: usize = 20_000;

/// An integer operation with a constant operand, applied to the key: `Add(c)` is `x + c`,
/// `Rsub(c)` is `c - x`, and so on, with Java's 32-bit `int` semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Op {
    Add,
    Rsub,
    Mul,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    Ushr,
}

impl Op {
    fn apply(self, x: i32, c: i32) -> i32 {
        match self {
            Op::Add => x.wrapping_add(c),
            Op::Rsub => c.wrapping_sub(x),
            Op::Mul => x.wrapping_mul(c),
            Op::And => x & c,
            Op::Or => x | c,
            Op::Xor => x ^ c,
            Op::Shl => x.wrapping_shl(c as u32 & 31),
            Op::Shr => x.wrapping_shr(c as u32 & 31),
            Op::Ushr => ((x as u32).wrapping_shr(c as u32 & 31)) as i32,
        }
    }

    fn commutes(self) -> bool {
        matches!(self, Op::Add | Op::Mul | Op::And | Op::Or | Op::Xor)
    }
}

/// A value computed from the method's parameter in register slot `slot` by `ops`, in order.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct KeyExpr {
    slot: u16,
    ops: SmallVec<[(Op, i32); 3]>,
}

impl KeyExpr {
    fn param(slot: u16) -> Self {
        Self {
            slot,
            ops: SmallVec::new(),
        }
    }

    fn then(&self, op: Op, c: i32) -> Option<Self> {
        if self.ops.len() >= MAX_OPS {
            return None;
        }
        let mut next = self.clone();
        next.ops.push((op, c));
        Some(next)
    }

    /// Whether a call passing this to a key function is followed from a function whose key is in
    /// `slot`: the value must come from the key, and a function passing itself a value computed
    /// from its key, as a recursive encoder does with `k >> 7`, is not followed, or every level
    /// would ask for a new specialization. A computed key passed to another function is: a
    /// table hands a case past its switch to an overflow table as `k & 0x3fff`.
    fn followed(&self, slot: u16, into_itself: bool) -> bool {
        self.slot == slot && (self.ops.is_empty() || !into_itself)
    }

    fn eval(&self, k: i32) -> i32 {
        self.ops.iter().fold(k, |x, &(op, c)| op.apply(x, c))
    }
}

/// A register's value, where the analysis knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Val {
    Const(i32),
    Key(KeyExpr),
}

type State = std::collections::HashMap<u32, Val>;

/// How an `if` compares the key with a constant, the key on the left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cmp {
    Eq,
    Ne,
    Lt,
    Ge,
    Gt,
    Le,
}

impl Cmp {
    fn holds(self, a: i32, b: i32) -> bool {
        match self {
            Cmp::Eq => a == b,
            Cmp::Ne => a != b,
            Cmp::Lt => a < b,
            Cmp::Ge => a >= b,
            Cmp::Gt => a > b,
            Cmp::Le => a <= b,
        }
    }

    /// The comparison with its operands swapped: `c < x` is `x > c`.
    fn swapped(self) -> Self {
        match self {
            Cmp::Lt => Cmp::Gt,
            Cmp::Gt => Cmp::Lt,
            Cmp::Le => Cmp::Ge,
            Cmp::Ge => Cmp::Le,
            other => other,
        }
    }
}

#[derive(Debug, Clone)]
enum Test {
    Switch(Switch),
    If {
        cmp: Cmp,
        rhs: i32,
        taken: usize,
        fall: usize,
    },
}

/// A branch on a key: the pc of the branch instruction and how it picks its target.
#[derive(Debug, Clone)]
struct Branch {
    key: KeyExpr,
    test: Test,
}

impl Branch {
    /// How many ways the branch goes: a switch's cases and its default, or an `if`'s two.
    fn ways(&self) -> usize {
        match &self.test {
            Test::Switch(s) => s.arm_count() + 1,
            Test::If { .. } => 2,
        }
    }

    fn target(&self, k: i32) -> usize {
        let x = self.key.eval(k);
        match &self.test {
            Test::Switch(s) => s.target(i64::from(x)),
            Test::If {
                cmp,
                rhs,
                taken,
                fall,
            } => {
                if cmp.holds(x, *rhs) {
                    *taken
                } else {
                    *fall
                }
            }
        }
    }
}

/// A static call one of whose arguments the analysis knows: the callee, the argument's slot
/// among the callee's parameter registers, and its value.
#[derive(Debug, Clone)]
struct Call {
    pc: usize,
    callee: String,
    slot: u16,
    /// The argument's value, or `None` for an argument the analysis does not know: what a call
    /// with an unknown key passes.
    arg: Option<Val>,
}

/// What a key function's body looks like to the specializer: its blocks and the branches and
/// key-passing calls in them.
#[derive(Debug)]
struct Body {
    /// Each block's first pc, in order.
    starts: Vec<usize>,
    /// Each block's instruction count.
    insns: Vec<usize>,
    succs: Vec<Vec<usize>>,
    /// The branches on a key, by the pc of the branch.
    branches: HashMap<usize, Branch>,
    /// The pc of each block's last instruction.
    last_pc: Vec<Option<usize>>,
    /// Calls that pass a key expression.
    calls: Vec<Call>,
    total: usize,
}

impl Body {
    fn block_at(&self, pc: usize) -> Option<usize> {
        self.starts.binary_search(&pc).ok()
    }

    fn block_of(&self, pc: usize) -> usize {
        match self.starts.binary_search(&pc) {
            Ok(b) => b,
            Err(b) => b - 1,
        }
    }

    /// The blocks reachable from the entry when every branch on the key in `slot` is folded for
    /// `k`, and their instruction count.
    fn reach(&self, slot: u16, k: i32) -> (Vec<bool>, usize) {
        let mut seen = vec![false; self.starts.len()];
        let mut insns = 0;
        if self.starts.is_empty() {
            return (seen, 0);
        }
        let mut work = vec![0];
        seen[0] = true;
        while let Some(b) = work.pop() {
            insns += self.insns[b];
            let folded = self.last_pc[b]
                .and_then(|pc| self.branches.get(&pc))
                .filter(|br| br.key.slot == slot)
                .and_then(|br| self.block_at(br.target(k)));
            let next: SmallVec<[usize; 4]> = match folded {
                Some(t) => SmallVec::from_slice(&[t]),
                None => SmallVec::from_slice(&self.succs[b]),
            };
            for s in next {
                if !seen[s] {
                    seen[s] = true;
                    work.push(s);
                }
            }
        }
        (seen, insns)
    }
}

#[derive(Debug)]
struct KeyFn {
    slot: u16,
    body: Body,
}

#[derive(Debug, Default, Clone, Copy)]
struct Counts {
    key_fns: usize,
    /// Calls to key functions, and those with a constant key.
    sites: usize,
    constant: usize,
    redirected: usize,
    specializations: usize,
    too_large: usize,
    massive: usize,
    dropped: usize,
}

/// The key functions of a program, the specializations its constant-key calls need, and where
/// each call goes.
#[derive(Debug, Default)]
pub(crate) struct KeyedCalls {
    keys: HashMap<String, KeyFn>,
    /// The keys each key function is specialized for.
    specs: HashMap<String, BTreeSet<i32>>,
    /// Constant-key call sites, by the signature of the method they are in, then by pc: the
    /// specialization they call.
    sites: HashMap<String, HashMap<usize, String>>,
    /// Inside the specialization of a key function for a key, the calls that pass the key on:
    /// by pc, the specialization they call.
    nested: HashMap<(String, i32), HashMap<usize, String>>,
    /// Calls to a massive dispatcher (see [`KeyedCalls::massive`]) that reach no specialization,
    /// by the signature of the method they are in: the pcs of calls lowered with no target.
    dropped: HashMap<String, HashSet<usize>>,
    /// The same calls by the dispatcher they call (see [`KeyedCalls::dropped_by_dispatcher`]).
    dropped_by_dispatcher: BTreeMap<String, (usize, String)>,
    counts: Counts,
}

/// The name of `sig`'s specialization for `k`: `La;->f(I)V` and 59 give `La;->f$key59(I)V`.
pub(crate) fn specialized(sig: &str, k: i32) -> String {
    let key = if k < 0 {
        format!("$keym{}", k.unsigned_abs())
    } else {
        format!("$key{k}")
    };
    match sig.find('(') {
        Some(i) => format!("{}{key}{}", &sig[..i], &sig[i..]),
        None => format!("{sig}{key}"),
    }
}

impl KeyedCalls {
    /// Finds the key functions and constant-key call sites across every dex of a program, and
    /// the specializations they need.
    pub(crate) fn scan(parsers: &[&DexParser<'_>]) -> Self {
        use rayon::prelude::*;
        let started = std::time::Instant::now();
        let mut this = Self::default();

        // Candidates: static methods with an `int` parameter that branch on it or pass it on.
        let mut candidates: HashMap<String, Candidate> = HashMap::new();
        let found: Vec<Vec<(String, Candidate)>> = parsers
            .par_iter()
            .map(|parser| {
                parser
                    .class_defs
                    .par_iter()
                    .flat_map_iter(|class_def| candidates_in(parser, class_def))
                    .collect()
            })
            .collect();
        for (sig, c) in found.into_iter().flatten() {
            candidates.insert(sig, c);
        }

        // Key functions: a candidate that branches on an `int` parameter, then, to a fixed
        // point, one that passes an `int` parameter as the key of a key function.
        let mut slot_of: HashMap<String, u16> = HashMap::new();
        for (sig, c) in &candidates {
            // The key is the parameter the function branches on most ways: a switch counts its
            // cases, an `if` two. A table that switches on its case and tests another `int`
            // parameter once is keyed by the case.
            let mut by_slot: BTreeMap<u16, usize> = BTreeMap::new();
            for br in c.body.branches.values() {
                *by_slot.entry(br.key.slot).or_default() += br.ways();
            }
            if let Some((&slot, _)) = by_slot
                .iter()
                .max_by_key(|(s, n)| (**n, std::cmp::Reverse(**s)))
            {
                slot_of.insert(sig.clone(), slot);
            }
        }
        loop {
            let mut added = Vec::new();
            for (sig, c) in &candidates {
                if slot_of.contains_key(sig) {
                    continue;
                }
                let forwards = c.body.calls.iter().find_map(|call| match &call.arg {
                    Some(Val::Key(e))
                        if e.ops.is_empty() && slot_of.get(&call.callee) == Some(&call.slot) =>
                    {
                        Some(e.slot)
                    }
                    _ => None,
                });
                if let Some(slot) = forwards {
                    added.push((sig.clone(), slot));
                }
            }
            if added.is_empty() {
                break;
            }
            slot_of.extend(added);
        }
        for (sig, c) in candidates {
            if let Some(&slot) = slot_of.get(&sig) {
                this.keys.insert(sig, KeyFn { slot, body: c.body });
            }
        }
        this.counts.key_fns = this.keys.len();
        log::debug!(target: "ctadl_dex::timing", "keyed calls: key functions: {:.2?}", started.elapsed());

        // Constant-key call sites, in every method.
        let started = std::time::Instant::now();
        let sites: Vec<Vec<(String, usize, String, Option<i32>)>> = parsers
            .par_iter()
            .map(|parser| this.sites_in(parser))
            .collect();
        log::debug!(target: "ctadl_dex::timing", "keyed calls: sites: {:.2?}", started.elapsed());

        // The specializations those sites need, and the ones theirs need in turn.
        let mut work: VecDeque<(String, i32)> = VecDeque::new();
        let mut sites_found: Vec<(String, usize, String, Option<i32>)> = Vec::new();
        for (caller, pc, callee, k) in sites.into_iter().flatten() {
            if let Some(k) = k {
                work.push_back((callee.clone(), k));
            }
            sites_found.push((caller, pc, callee, k));
        }
        this.counts.sites = sites_found.len();
        this.counts.constant = sites_found.iter().filter(|s| s.3.is_some()).count();
        let mut accepted: HashMap<(String, i32), bool> = HashMap::new();
        let mut nested_raw: Vec<((String, i32), Vec<(usize, String, i32)>)> = Vec::new();
        let mut made = 0usize;
        // The specializations, and the instructions they copy, of each key function, for the
        // debug log of the largest.
        let mut per_fn: HashMap<String, (usize, usize)> = HashMap::new();
        while let Some((f, k)) = work.pop_front() {
            if accepted.contains_key(&(f.clone(), k)) {
                continue;
            }
            let Some(key_fn) = this.keys.get(&f) else {
                accepted.insert((f, k), false);
                continue;
            };
            let (seen, insns) = key_fn.body.reach(key_fn.slot, k);
            let small = insns <= SMALL || insns * 4 <= key_fn.body.total;
            let room = made < MAX_SPECIALIZATIONS
                && this.specs.get(&f).map_or(0, BTreeSet::len) < MAX_PER_FUNCTION;
            if !small || !room {
                this.counts.too_large += 1;
                log::debug!(
                    "keyed calls: not specializing {f} for {k}: {insns} of {} instructions",
                    key_fn.body.total
                );
                accepted.insert((f, k), false);
                continue;
            }
            made += 1;
            let e = per_fn.entry(f.clone()).or_default();
            e.0 += 1;
            e.1 += insns;
            accepted.insert((f.clone(), k), true);
            let mut nested = Vec::new();
            for call in &key_fn.body.calls {
                let Some(Val::Key(e)) = &call.arg else {
                    continue;
                };
                if !e.followed(key_fn.slot, call.callee == f)
                    || !seen[key_fn.body.block_of(call.pc)]
                {
                    continue;
                }
                if this.keys.get(&call.callee).map(|g| g.slot) != Some(call.slot) {
                    continue;
                }
                let k2 = e.eval(k);
                nested.push((call.pc, call.callee.clone(), k2));
                work.push_back((call.callee.clone(), k2));
            }
            this.specs.entry(f.clone()).or_default().insert(k);
            if !nested.is_empty() {
                nested_raw.push(((f, k), nested));
            }
        }
        // A call goes to a specialization only if it was made.
        let made_spec = |g: &str, k: i32| accepted.get(&(g.to_string(), k)) == Some(&true);
        let massive = this.massive();
        this.counts.massive = massive.len();
        for (caller, pc, callee, k) in sites_found {
            match k {
                Some(k) if made_spec(&callee, k) => {
                    this.sites
                        .entry(caller)
                        .or_default()
                        .insert(pc, specialized(&callee, k));
                    this.counts.redirected += 1;
                }
                _ if massive.contains(&callee) => {
                    let (calls, example) = this
                        .dropped_by_dispatcher
                        .entry(callee)
                        .or_insert_with(|| (0, caller.clone()));
                    *calls += 1;
                    if caller < *example {
                        example.clone_from(&caller);
                    }
                    this.dropped.entry(caller).or_default().insert(pc);
                    this.counts.dropped += 1;
                }
                _ => {}
            }
        }
        for (spec, calls) in nested_raw {
            let calls: HashMap<usize, String> = calls
                .into_iter()
                .filter(|(_, g, k2)| made_spec(g, *k2))
                .map(|(pc, g, k2)| (pc, specialized(&g, k2)))
                .collect();
            if !calls.is_empty() {
                this.nested.insert(spec, calls);
            }
        }
        this.counts.specializations = made;
        {
            let mut top: Vec<_> = per_fn.iter().collect();
            top.sort_by_key(|(_, (_, i))| std::cmp::Reverse(*i));
            for (f, (n, i)) in top.iter().take(25) {
                let kf = &this.keys[f.as_str()];
                log::debug!(
                    "keyed calls: {f} (key in slot {}, {} instructions, {} branches on it, {} calls passing it): {n} specializations copying {i} instructions",
                    kf.slot,
                    kf.body.total,
                    kf.body.branches.len(),
                    kf.body.calls.len()
                );
            }
        }
        log::info!(
            "keyed calls: {} key functions called at {} sites, {} of {} constant-key sites \
             redirected, {} \
             specializations, {} not made because too large; {} calls to {} massive dispatchers \
             with no specialization dropped",
            this.counts.key_fns,
            this.counts.sites,
            this.counts.redirected,
            this.counts.constant,
            this.counts.specializations,
            this.counts.too_large,
            this.counts.dropped,
            this.counts.massive,
        );
        this
    }

    /// The constant-key call sites of key functions in one dex file: (caller, pc, callee, key).
    fn sites_in(&self, parser: &DexParser<'_>) -> Vec<(String, usize, String, Option<i32>)> {
        use rayon::prelude::*;
        if self.keys.is_empty() {
            return Vec::new();
        }
        // The key functions this file's method ids name, by method index.
        let key_idx: HashMap<u32, (String, u16)> = parser
            .method_ids
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                let sig = parser.method_signature(m).ok()?;
                let slot = self.keys.get(&sig)?.slot;
                Some((i as u32, (sig, slot)))
            })
            .collect();
        if key_idx.is_empty() {
            return Vec::new();
        }
        parser
            .class_defs
            .par_iter()
            .flat_map_iter(|class_def| {
                let mut out = Vec::new();
                let Ok(class_data) = parser.class_data(class_def) else {
                    return out;
                };
                for enc in class_data
                    .direct_methods
                    .iter()
                    .chain(class_data.virtual_methods.iter())
                {
                    let Ok(Some(code)) = parser.method_code(enc) else {
                        continue;
                    };
                    let Ok(items) = decode_code_item(&code) else {
                        continue;
                    };
                    let calls_key = items.iter().any(|it| match it {
                        DecodedCodeItem::Instruction {
                            inst: Instruction::InvokeStatic(f),
                            ..
                        } => key_idx.contains_key(&f.idx.0),
                        DecodedCodeItem::Instruction {
                            inst: Instruction::InvokeStaticRange(f),
                            ..
                        } => key_idx.contains_key(&f.idx.0),
                        _ => false,
                    });
                    if !calls_key {
                        continue;
                    }
                    let Some(mi) = parser.get_method(enc.method_idx as usize) else {
                        continue;
                    };
                    let Ok(caller) = parser.method_signature(mi) else {
                        continue;
                    };
                    // Every call to a key function, with its key if it is a constant.
                    let filter =
                        |idx: u32, args: &[Option<Val>]| -> Vec<(String, u16, Option<Val>)> {
                            let Some((sig, slot)) = key_idx.get(&idx) else {
                                return Vec::new();
                            };
                            let key = match args.get(*slot as usize) {
                                Some(Some(v @ Val::Const(_))) => Some(v.clone()),
                                _ => None,
                            };
                            vec![(sig.clone(), *slot, key)]
                        };
                    let facts = analyze(&code, &items, State::new(), &filter);
                    for call in facts.calls {
                        let k = match call.arg {
                            Some(Val::Const(k)) => Some(k),
                            _ => None,
                        };
                        out.push((caller.clone(), call.pc, call.callee, k));
                    }
                }
                out
            })
            .collect()
    }

    /// The massive dispatchers: key functions that return an object and branch on their key at
    /// least [`MASSIVE_WAYS`] ways, and those that pass their key on to one. A call to one that
    /// reaches no specialization -- its key is not a constant, or its key's specialization was
    /// not made -- would bring the union of every object the dispatcher can build to its
    /// result, and from there to everything the result reaches; such calls are dropped.
    fn massive(&self) -> HashSet<String> {
        let returns_object = |sig: &str| {
            sig.rsplit_once(')')
                .is_some_and(|(_, r)| r.starts_with('L') || r.starts_with('['))
        };
        let mut out: HashSet<String> = self
            .keys
            .iter()
            .filter(|(sig, f)| {
                returns_object(sig)
                    && f.body
                        .branches
                        .values()
                        .any(|br| br.key.slot == f.slot && br.ways() >= MASSIVE_WAYS)
            })
            .map(|(sig, _)| sig.clone())
            .collect();
        loop {
            let added: Vec<String> = self
                .keys
                .iter()
                .filter(|(sig, f)| {
                    !out.contains(*sig)
                        && returns_object(sig)
                        && f.body.calls.iter().any(|call| {
                            matches!(&call.arg, Some(Val::Key(e)) if e.slot == f.slot)
                                && out.contains(&call.callee)
                        })
                })
                .map(|(sig, _)| sig.clone())
                .collect();
            if added.is_empty() {
                return out;
            }
            out.extend(added);
        }
    }

    /// The pcs in `sig` of calls lowered with no target (see [`KeyedCalls::massive`]).
    pub(crate) fn dropped(&self, sig: &str) -> HashSet<usize> {
        self.dropped.get(sig).cloned().unwrap_or_default()
    }

    /// The massive dispatchers some call to which is dropped: for each, how many calls are, and
    /// the smallest signature among the methods holding them.
    pub(crate) fn dropped_by_dispatcher(&self) -> &BTreeMap<String, (usize, String)> {
        &self.dropped_by_dispatcher
    }

    /// The keys `sig` is specialized for, if any.
    pub(crate) fn specializations(&self, sig: &str) -> Option<&BTreeSet<i32>> {
        self.specs.get(sig)
    }

    /// Where each redirected call in `sig` goes, by pc: in `sig` itself (`key` is `None`), or in
    /// its specialization for `key`.
    pub(crate) fn redirects(&self, sig: &str, key: Option<i32>) -> HashMap<usize, String> {
        let mut out: HashMap<usize, String> = self.sites.get(sig).cloned().unwrap_or_default();
        if let Some(k) = key
            && let Some(nested) = self.nested.get(&(sig.to_string(), k))
        {
            out.extend(nested.iter().map(|(pc, t)| (*pc, t.clone())));
        }
        out
    }

    /// For the specialization of `sig` for `k`: the pc each branch on the key jumps to, by the
    /// pc of the branch.
    pub(crate) fn narrowed(&self, sig: &str, k: i32) -> HashMap<usize, usize> {
        let Some(key_fn) = self.keys.get(sig) else {
            return HashMap::new();
        };
        key_fn
            .body
            .branches
            .iter()
            .filter(|(_, br)| br.key.slot == key_fn.slot)
            .map(|(pc, br)| (*pc, br.target(k)))
            .collect()
    }
}

/// A static method with an `int` parameter that branches on it or passes it to a static call.
struct Candidate {
    body: Body,
}

/// The candidates `class_def` defines.
fn candidates_in(
    parser: &DexParser<'_>,
    class_def: &dex_reader::types::ClassDef,
) -> Vec<(String, Candidate)> {
    let mut out = Vec::new();
    let Ok(class_data) = parser.class_data(class_def) else {
        return out;
    };
    let cp = parser.constant_pool();
    for enc in &class_data.direct_methods {
        if !ACC_STATIC.is_set_in(enc.access_flags) {
            continue;
        }
        let Some(mi) = parser.get_method(enc.method_idx as usize) else {
            continue;
        };
        // The register slot of each `int` parameter; `long` and `double` take two.
        let Ok(params) = parser.method_parameters(mi) else {
            continue;
        };
        let mut slot = 0u16;
        let mut int_slots = Vec::new();
        for t in params.types {
            let desc = cp
                .type_ids
                .get(t as usize)
                .and_then(|t| t.descriptor_str(&cp.strings).ok());
            match desc {
                Some("I") => {
                    int_slots.push(slot);
                    slot += 1;
                }
                Some("J" | "D") => slot += 2,
                _ => slot += 1,
            }
        }
        if int_slots.is_empty() {
            continue;
        }
        let Ok(Some(code)) = parser.method_code(enc) else {
            continue;
        };
        let Ok(items) = decode_code_item(&code) else {
            continue;
        };
        let first = u32::from(code.first_param_reg());
        let init: State = int_slots
            .iter()
            .map(|&s| (first + u32::from(s), Val::Key(KeyExpr::param(s))))
            .collect();
        // Every argument that is a key expression: which one the callee is keyed by is known
        // only once every key function is.
        let filter = |idx: u32, args: &[Option<Val>]| -> Vec<(String, u16, Option<Val>)> {
            let keys: Vec<(u16, Val)> = args
                .iter()
                .enumerate()
                .filter_map(|(i, a)| match a {
                    Some(v @ Val::Key(_)) => Some((i as u16, v.clone())),
                    _ => None,
                })
                .collect();
            if keys.is_empty() {
                return Vec::new();
            }
            let Some(callee) = parser
                .get_method(idx as usize)
                .and_then(|m| parser.method_signature(m).ok())
            else {
                return Vec::new();
            };
            keys.into_iter()
                .map(|(slot, v)| (callee.clone(), slot, Some(v)))
                .collect()
        };
        let facts = analyze(&code, &items, init, &filter);
        if facts.branches.is_empty() && facts.calls.is_empty() {
            continue;
        }
        let Ok(sig) = parser.method_signature(mi) else {
            continue;
        };
        let blocks = basic_blocks(&code, &items);
        let succs = block_successors(&code, &items);
        let mut starts = Vec::with_capacity(blocks.len());
        let mut insns = Vec::with_capacity(blocks.len());
        let mut last_pc = Vec::with_capacity(blocks.len());
        for b in &blocks {
            starts.push(items[b.start].offset());
            let range = &items[b.start..b.end];
            insns.push(
                range
                    .iter()
                    .filter(|it| matches!(it, DecodedCodeItem::Instruction { .. }))
                    .count(),
            );
            last_pc.push(range.iter().rev().find_map(|it| match it {
                DecodedCodeItem::Instruction { offset, .. } => Some(*offset),
                _ => None,
            }));
        }
        let total = insns.iter().sum();
        out.push((
            sig,
            Candidate {
                body: Body {
                    starts,
                    insns,
                    succs,
                    branches: facts.branches,
                    last_pc,
                    calls: facts.calls,
                    total,
                },
            },
        ));
    }
    out
}

#[derive(Default)]
struct Facts {
    branches: HashMap<usize, Branch>,
    calls: Vec<Call>,
}

/// A must-analysis of `int` constants and key expressions over the method's blocks, then one pass
/// over each block to record the branches on a key, and the static calls `filter` picks out of
/// the values of their arguments.
///
/// As in [`crate::merged`], a block's out-state is the meet of the states before and after its
/// last instruction, which is sound for its normal and exception successors alike.
fn analyze(
    code: &CodeItem,
    items: &[DecodedCodeItem],
    init: State,
    filter: &dyn Fn(u32, &[Option<Val>]) -> Vec<(String, u16, Option<Val>)>,
) -> Facts {
    let blocks = basic_blocks(code, items);
    let succs = block_successors(code, items);
    let mut facts = Facts::default();
    if blocks.is_empty() {
        return facts;
    }
    let mut ins: Vec<Option<State>> = vec![None; blocks.len()];
    ins[0] = Some(init);
    let mut work: VecDeque<usize> = VecDeque::from([0]);
    while let Some(b) = work.pop_front() {
        let mut state = ins[b].clone().unwrap();
        let mut before_last = state.clone();
        for (i, it) in items[blocks[b].start..blocks[b].end].iter().enumerate() {
            if let DecodedCodeItem::Instruction { offset, inst } = it {
                before_last = state.clone();
                step(
                    items,
                    blocks[b].start + i,
                    inst,
                    *offset,
                    &mut state,
                    None,
                    filter,
                );
            }
        }
        let out = meet(&before_last, &state);
        for &s in &succs[b] {
            let next = match &ins[s] {
                None => out.clone(),
                Some(cur) => meet(cur, &out),
            };
            if ins[s].as_ref() != Some(&next) {
                ins[s] = Some(next);
                work.push_back(s);
            }
        }
    }
    for (b, block) in blocks.iter().enumerate() {
        let Some(mut state) = ins[b].clone() else {
            continue;
        };
        for (i, it) in items[block.start..block.end].iter().enumerate() {
            if let DecodedCodeItem::Instruction { offset, inst } = it {
                step(
                    items,
                    block.start + i,
                    inst,
                    *offset,
                    &mut state,
                    Some(&mut facts),
                    filter,
                );
            }
        }
    }
    facts
}

fn meet(a: &State, b: &State) -> State {
    a.iter()
        .filter(|(r, v)| b.get(*r) == Some(*v))
        .map(|(r, v)| (*r, v.clone()))
        .collect()
}

/// `x op c` where one operand is known: a constant, a key expression, or neither.
fn binop(op: Op, x: Option<&Val>, y: Option<&Val>) -> Option<Val> {
    match (x?, y?) {
        (Val::Const(a), Val::Const(b)) => Some(Val::Const(op.apply(*a, *b))),
        (Val::Key(e), Val::Const(c)) => e.then(op, *c).map(Val::Key),
        (Val::Const(c), Val::Key(e)) if op.commutes() => e.then(op, *c).map(Val::Key),
        _ => None,
    }
}

/// `x - y`, as `x + (-y)` or `y`'s `Rsub`.
fn sub(x: Option<&Val>, y: Option<&Val>) -> Option<Val> {
    match (x?, y?) {
        (Val::Const(a), Val::Const(b)) => Some(Val::Const(a.wrapping_sub(*b))),
        (Val::Key(e), Val::Const(c)) => e.then(Op::Add, c.wrapping_neg()).map(Val::Key),
        (Val::Const(c), Val::Key(e)) => e.then(Op::Rsub, *c).map(Val::Key),
        _ => None,
    }
}

/// One instruction's effect on `state`, recording into `facts` when given. `index` is the
/// instruction's position in `items`.
fn step(
    items: &[DecodedCodeItem],
    index: usize,
    inst: &Instruction,
    pc: usize,
    state: &mut State,
    facts: Option<&mut Facts>,
    filter: &dyn Fn(u32, &[Option<Val>]) -> Vec<(String, u16, Option<Val>)>,
) {
    let set = |state: &mut State, r: Reg, v: Option<Val>| match v {
        Some(v) => _ = state.insert(r.0, v),
        None => _ = state.remove(&r.0),
    };
    let fall = || items.get(index + 1).map(|it| it.offset());
    let record_if =
        |facts: Option<&mut Facts>, a: Option<Val>, b: Option<Val>, cmp: Cmp, tgt: i32| {
            let Some(facts) = facts else { return };
            let (key, cmp, rhs) = match (a, b) {
                (Some(Val::Key(e)), Some(Val::Const(c))) => (e, cmp, c),
                (Some(Val::Const(c)), Some(Val::Key(e))) => (e, cmp.swapped(), c),
                _ => return,
            };
            let Some(taken) = usize::try_from(pc as i64 + i64::from(tgt)).ok() else {
                return;
            };
            let Some(fall) = fall() else { return };
            facts.branches.insert(
                pc,
                Branch {
                    key,
                    test: Test::If {
                        cmp,
                        rhs,
                        taken,
                        fall,
                    },
                },
            );
        };
    use Instruction as I;
    match inst {
        I::Const4(f) => set(state, f.a, Some(Val::Const(f.lit.into()))),
        I::Const16(f) => set(state, f.a, Some(Val::Const(f.lit.into()))),
        I::Const(f) => set(state, f.a, Some(Val::Const(f.lit))),
        I::ConstHigh16(f) => set(state, f.a, Some(Val::Const((f.lit as i32) << 16))),
        I::Move(f) => {
            let v = state.get(&f.b.0).cloned();
            set(state, f.a, v)
        }
        I::MoveFrom16(f) => {
            let v = state.get(&f.b.0).cloned();
            set(state, f.a, v)
        }
        I::Move16(f) => {
            let v = state.get(&f.b.0).cloned();
            set(state, f.a, v)
        }
        I::AddInt(f)
        | I::MulInt(f)
        | I::AndInt(f)
        | I::OrInt(f)
        | I::XorInt(f)
        | I::ShlInt(f)
        | I::ShrInt(f)
        | I::UshrInt(f) => {
            let op = match inst {
                I::AddInt(_) => Op::Add,
                I::MulInt(_) => Op::Mul,
                I::AndInt(_) => Op::And,
                I::OrInt(_) => Op::Or,
                I::XorInt(_) => Op::Xor,
                I::ShlInt(_) => Op::Shl,
                I::ShrInt(_) => Op::Shr,
                _ => Op::Ushr,
            };
            let v = binop(op, state.get(&f.b.0), state.get(&f.c.0));
            set(state, f.a, v)
        }
        I::SubInt(f) => {
            let v = sub(state.get(&f.b.0), state.get(&f.c.0));
            set(state, f.a, v)
        }
        I::AddInt2Addr(f)
        | I::MulInt2Addr(f)
        | I::AndInt2Addr(f)
        | I::OrInt2Addr(f)
        | I::XorInt2Addr(f)
        | I::ShlInt2Addr(f)
        | I::ShrInt2Addr(f)
        | I::UshrInt2Addr(f) => {
            let op = match inst {
                I::AddInt2Addr(_) => Op::Add,
                I::MulInt2Addr(_) => Op::Mul,
                I::AndInt2Addr(_) => Op::And,
                I::OrInt2Addr(_) => Op::Or,
                I::XorInt2Addr(_) => Op::Xor,
                I::ShlInt2Addr(_) => Op::Shl,
                I::ShrInt2Addr(_) => Op::Shr,
                _ => Op::Ushr,
            };
            let v = binop(op, state.get(&f.a.0), state.get(&f.b.0));
            set(state, f.a, v)
        }
        I::SubInt2Addr(f) => {
            let v = sub(state.get(&f.a.0), state.get(&f.b.0));
            set(state, f.a, v)
        }
        I::AddIntLit16(f)
        | I::MulIntLit16(f)
        | I::AndIntLit16(f)
        | I::OrIntLit16(f)
        | I::XorIntLit16(f)
        | I::RsubInt(f) => {
            let op = match inst {
                I::AddIntLit16(_) => Op::Add,
                I::MulIntLit16(_) => Op::Mul,
                I::AndIntLit16(_) => Op::And,
                I::OrIntLit16(_) => Op::Or,
                I::XorIntLit16(_) => Op::Xor,
                _ => Op::Rsub,
            };
            let v = match state.get(&f.b.0) {
                Some(Val::Const(x)) => Some(Val::Const(op.apply(*x, f.lit.into()))),
                Some(Val::Key(e)) => e.then(op, f.lit.into()).map(Val::Key),
                None => None,
            };
            set(state, f.a, v)
        }
        I::AddIntLit8(f)
        | I::MulIntLit8(f)
        | I::AndIntLit8(f)
        | I::OrIntLit8(f)
        | I::XorIntLit8(f)
        | I::RsubIntLit8(f)
        | I::ShlIntLit8(f)
        | I::ShrIntLit8(f)
        | I::UshrIntLit8(f) => {
            let op = match inst {
                I::AddIntLit8(_) => Op::Add,
                I::MulIntLit8(_) => Op::Mul,
                I::AndIntLit8(_) => Op::And,
                I::OrIntLit8(_) => Op::Or,
                I::XorIntLit8(_) => Op::Xor,
                I::RsubIntLit8(_) => Op::Rsub,
                I::ShlIntLit8(_) => Op::Shl,
                I::ShrIntLit8(_) => Op::Shr,
                _ => Op::Ushr,
            };
            let v = match state.get(&f.b.0) {
                Some(Val::Const(x)) => Some(Val::Const(op.apply(*x, f.c.into()))),
                Some(Val::Key(e)) => e.then(op, f.c.into()).map(Val::Key),
                None => None,
            };
            set(state, f.a, v)
        }
        I::IfEq(f) | I::IfNe(f) | I::IfLt(f) | I::IfGe(f) | I::IfGt(f) | I::IfLe(f) => {
            let cmp = match inst {
                I::IfEq(_) => Cmp::Eq,
                I::IfNe(_) => Cmp::Ne,
                I::IfLt(_) => Cmp::Lt,
                I::IfGe(_) => Cmp::Ge,
                I::IfGt(_) => Cmp::Gt,
                _ => Cmp::Le,
            };
            let (a, b) = (state.get(&f.a.0).cloned(), state.get(&f.b.0).cloned());
            record_if(facts, a, b, cmp, f.tgt.into());
        }
        I::IfEqz(f) | I::IfNez(f) | I::IfLtz(f) | I::IfGez(f) | I::IfGtz(f) | I::IfLez(f) => {
            let cmp = match inst {
                I::IfEqz(_) => Cmp::Eq,
                I::IfNez(_) => Cmp::Ne,
                I::IfLtz(_) => Cmp::Lt,
                I::IfGez(_) => Cmp::Ge,
                I::IfGtz(_) => Cmp::Gt,
                _ => Cmp::Le,
            };
            let a = state.get(&f.a.0).cloned();
            record_if(facts, a, Some(Val::Const(0)), cmp, f.tgt);
        }
        I::PackedSwitch(f) | I::SparseSwitch(f) => {
            if let Some(facts) = facts
                && let Some(Val::Key(key)) = state.get(&f.a.0)
                && let Some(switch) = switch_at(items, pc, f.tgt)
            {
                facts.branches.insert(
                    pc,
                    Branch {
                        key: key.clone(),
                        test: Test::Switch(switch),
                    },
                );
            }
        }
        I::InvokeStatic(_) | I::InvokeStaticRange(_) => {
            let (idx, args) = match inst {
                I::InvokeStatic(f) => (f.idx, f.args.as_slice()),
                I::InvokeStaticRange(f) => (f.idx, f.args.as_slice()),
                _ => unreachable!(),
            };
            if let Some(facts) = facts {
                let vals: Vec<Option<Val>> =
                    args.iter().map(|r| state.get(&r.0).cloned()).collect();
                for (callee, slot, arg) in filter(idx.0, &vals) {
                    facts.calls.push(Call {
                        pc,
                        callee,
                        slot,
                        arg,
                    });
                }
            }
        }
        _ => {
            for r in inst.data_flow().dest {
                state.remove(&r.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(ops: &[(Op, i32)]) -> KeyExpr {
        KeyExpr {
            slot: 0,
            ops: ops.iter().copied().collect(),
        }
    }

    #[test]
    fn specialized_names() {
        assert_eq!(specialized("La;->f(I)V", 59), "La;->f$key59(I)V");
        assert_eq!(specialized("La;->f(I)V", -3), "La;->f$keym3(I)V");
    }

    #[test]
    fn key_expressions_use_int_semantics() {
        // A two-level decoding: the table is (id >> 14) & 0x7f, the case id & 0x3fff.
        let id = (5 << 14) | 0x3b;
        assert_eq!(key(&[(Op::Shr, 14), (Op::And, 0x7f)]).eval(id), 5);
        assert_eq!(key(&[(Op::And, 0x3fff)]).eval(id), 0x3b);
        assert_eq!(key(&[(Op::Ushr, 28)]).eval(-1), 0xf);
        assert_eq!(key(&[(Op::Shr, 28)]).eval(-1), -1);
        assert_eq!(key(&[(Op::Rsub, 10)]).eval(3), 7);
        assert_eq!(key(&[(Op::Add, i32::MAX)]).eval(1), i32::MIN);
    }

    #[test]
    fn subtraction_of_a_key() {
        let k = Val::Key(KeyExpr::param(0));
        let c = Val::Const(10);
        let Some(Val::Key(e)) = sub(Some(&k), Some(&c)) else {
            panic!()
        };
        assert_eq!(e.eval(15), 5);
        let Some(Val::Key(e)) = sub(Some(&c), Some(&k)) else {
            panic!()
        };
        assert_eq!(e.eval(15), -5);
        assert_eq!(binop(Op::Shl, Some(&c), Some(&k)), None);
    }

    #[test]
    fn an_if_on_the_key_takes_one_way() {
        let br = Branch {
            key: key(&[(Op::And, 0x3fff)]),
            test: Test::If {
                cmp: Cmp::Gt,
                rhs: 0x118,
                taken: 100,
                fall: 4,
            },
        };
        assert_eq!(br.target(0x3b), 4);
        assert_eq!(br.target(0x200), 100);
        assert_eq!(Cmp::Lt.swapped(), Cmp::Gt);
    }
}
