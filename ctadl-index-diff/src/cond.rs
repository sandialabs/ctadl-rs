//! Canonical conditions: a condition named by its guards.
//!
//! A guard of a condition is its rows of `cond_guard` with one `guard` number, each with the
//! condition id and guard number removed and function ids replaced by names: its outcomes, any
//! of which meets it. A condition is the set of its guards, all of which must hold. Condition
//! ids and guard numbers are numbered per run, so two runs may give one condition different
//! ids; [`index_canon::Names`] names each guard by its set of rows, and then each condition by
//! its set of guard names, so two conditions, on either side, get one name exactly when they
//! have the same set of guards, as it does for instructions ([`crate::insn`]). `x:A ∧ x:B` (two
//! guards) and `x:{A,B}` (one guard of two outcomes) are two conditions.

use std::cmp::Ordering;
use std::fmt::Write as _;
use std::path::Path as FsPath;

use index_canon::Names;

use ctadl_index::facts::schema::{Table, cond_guard};
use ctadl_index::facts::{CondId, FlowVariable, FlowVariableKind, GuardKind, Path, Str};

use crate::canon::{CanonTarget, ContentOrd, FnName};
use crate::insn::SigVar;
use crate::names::FunctionNames;
use crate::render::{Col, Cx};
use crate::table::load_raw;
use crate::{Error, Side};

/// A condition, named by its guards. Ids are ordered as the conditions' guards are by content:
/// guard by guard, a proper prefix first, and a guard as its outcomes are. [`Conditions::TRUE`],
/// with no guards, is the condition of a null `settle.cond_id`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct CanonCond(u32);

/// A condition column that may be empty, as `settle`'s `by_cond_id`. Its own type, since
/// `Option` cannot have a [`Col`] of its own beside the one every [`DumpCol`] has.
///
/// [`DumpCol`]: ctadl_index::index_engine::dump::DumpCol
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct MaybeCond(pub Option<CanonCond>);

/// One outcome of one guard, less its condition and guard number: what a row of `cond_guard`
/// says.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct CanonGuard {
    pub function: FnName,
    pub kind: GuardKind,
    /// A parameter, local or global; never a call argument, since a saved guard is closed in
    /// its function.
    pub var: SigVar,
    pub path: Path,
    pub target: Option<CanonTarget>,
    pub value: Option<Str>,
}

impl CanonGuard {
    /// Orders by content. A guard holds no instruction, so this needs no interner.
    pub fn content_cmp(&self, other: &Self) -> Ordering {
        let opt = |a: &Option<CanonTarget>, b: &Option<CanonTarget>| match (a, b) {
            (Some(a), Some(b)) => a.content_cmp(b),
            _ => a.is_some().cmp(&b.is_some()),
        };
        let opt_str = |a: &Option<Str>, b: &Option<Str>| match (a, b) {
            (Some(a), Some(b)) => a.content_cmp(b),
            _ => a.is_some().cmp(&b.is_some()),
        };
        self.function
            .0
            .content_cmp(&other.function.0)
            .then_with(|| self.kind.cmp(&other.kind))
            .then_with(|| self.var.content_cmp(&other.var))
            .then_with(|| self.path.content_cmp(&other.path))
            .then_with(|| opt(&self.target, &other.target))
            .then_with(|| opt_str(&self.value, &other.value))
    }
}

/// `v`, the variable of a guard. A call argument is an error.
fn guard_var(v: FlowVariable) -> Result<SigVar, String> {
    Ok(match v.kind() {
        FlowVariableKind::Uninit => SigVar::Uninit,
        FlowVariableKind::Local(s) => SigVar::Local(s),
        FlowVariableKind::Formal(i) => SigVar::Formal(i),
        FlowVariableKind::Global(g) => SigVar::Global(g),
        FlowVariableKind::Site(s) => return Err(format!("a deep-read site {s} is never saved")),
        FlowVariableKind::CallArg(_) => {
            return Err(
                "a guard over a call argument: a saved guard is closed in its function".to_string(),
            );
        }
    })
}

/// Both sides' distinct guards and conditions, each stored once, with the names
/// [`index_canon::Names`] gives them: equal exactly when the outcomes, and the guards, are, and
/// ordered as they are by content.
pub struct Conditions {
    outcomes: Vec<CanonGuard>,
    /// Guard `g` is `outcomes[guard_starts[g]..guard_starts[g + 1]]`, sorted by content.
    guard_starts: Vec<usize>,
    guards: Vec<u32>,
    /// Condition `id` is the guards `guards[starts[id]..starts[id + 1]]`, ascending.
    starts: Vec<usize>,
}

/// A guard of a condition on one side: the condition and its `guard` number.
type GuardKey = (CondId, u32);

impl Conditions {
    /// The condition with no guards, which always holds.
    pub const TRUE: CanonCond = CanonCond(0);

    /// No conditions but the true one, for a diff of tables that name no condition.
    pub fn empty() -> Self {
        Conditions {
            outcomes: Vec::new(),
            guard_starts: vec![0, 0],
            guards: Vec::new(),
            starts: vec![0, 0],
        }
    }

    /// Each of `guards`' guards and `conds`' conditions, once.
    fn of(guards: &Names<GuardKey, CanonGuard>, conds: &Names<CondId, u32>) -> Self {
        let mut c = Conditions {
            outcomes: Vec::new(),
            guard_starts: vec![0],
            guards: Vec::new(),
            starts: vec![0],
        };
        for id in 0..guards.len() {
            let id = u32::try_from(id).expect("fewer than 2^32 guards");
            c.outcomes.extend_from_slice(guards.facts_of(id));
            c.guard_starts.push(c.outcomes.len());
        }
        for id in 0..conds.len() {
            let id = u32::try_from(id).expect("fewer than 2^32 conditions");
            c.guards.extend_from_slice(conds.facts_of(id));
            c.starts.push(c.guards.len());
        }
        c
    }

    /// The guards of condition `c`, in content order, each its outcomes in content order.
    pub fn guards(&self, c: CanonCond) -> impl Iterator<Item = &[CanonGuard]> {
        let i = c.0 as usize;
        self.guards[self.starts[i]..self.starts[i + 1]]
            .iter()
            .map(|&g| {
                &self.outcomes[self.guard_starts[g as usize]..self.guard_starts[g as usize + 1]]
            })
    }

    /// How many distinct conditions there are, the true one included.
    pub fn len(&self) -> usize {
        self.starts.len() - 1
    }

    /// Always false: the true condition is always there.
    pub fn is_empty(&self) -> bool {
        false
    }
}

/// One side's map from condition id to canonical condition, sorted by id, and from each guard
/// of a condition to its place among the canonical condition's guards.
pub(crate) struct CondMap {
    map: Vec<(CondId, CanonCond)>,
    places: Vec<(GuardKey, u32)>,
}

impl CondMap {
    pub(crate) fn empty() -> Self {
        CondMap {
            map: Vec::new(),
            places: Vec::new(),
        }
    }

    /// Reads both sides' `cond_guard` and names each condition in it by its guards. `present[i]`
    /// says whether side `i`'s directory holds the table.
    pub(crate) fn build_both(
        dirs: [&FsPath; 2],
        present: [bool; 2],
        fns: [&FunctionNames; 2],
    ) -> Result<(Conditions, [CondMap; 2]), Error> {
        let a = load_guards(dirs[0], Side::A, present[0], fns[0])?;
        let b = load_guards(dirs[1], Side::B, present[1], fns[1])?;
        let guards = Names::build(&a, &b, &GuardKey::cmp, &CanonGuard::content_cmp)
            .ok_or_else(|| Error::new("naming guards: outcomes out of order or too many"))?;
        // Each side's conditions, as sets of guard names.
        let of_cond = |rows: &[(GuardKey, CanonGuard)], side_b: bool| {
            let mut sets: Vec<(CondId, u32)> = rows
                .iter()
                .map(|(k, _)| (k.0, guards.name(side_b, k, &GuardKey::cmp)))
                .collect();
            sets.sort_unstable();
            sets.dedup();
            sets
        };
        let (sets_a, sets_b) = (of_cond(&a, false), of_cond(&b, true));
        let conds = Names::build(&sets_a, &sets_b, &CondId::cmp, &u32::cmp)
            .ok_or_else(|| Error::new("naming conditions: guards out of order or too many"))?;
        let map = |rows: &[(GuardKey, CanonGuard)], side_b: bool| {
            let cond = |c: &CondId| conds.name(side_b, c, &CondId::cmp);
            let mut map: Vec<(CondId, CanonCond)> = rows
                .iter()
                .map(|((c, _), _)| (*c, CanonCond(cond(c))))
                .collect();
            map.dedup_by_key(|e| e.0);
            let mut places: Vec<(GuardKey, u32)> = rows
                .iter()
                .map(|(k, _)| {
                    let g = guards.name(side_b, k, &GuardKey::cmp);
                    let place = conds
                        .facts_of(cond(&k.0))
                        .binary_search(&g)
                        .expect("a condition holds its guards");
                    (*k, place as u32)
                })
                .collect();
            places.dedup_by_key(|e| e.0);
            CondMap { map, places }
        };
        let maps = [map(&a, false), map(&b, true)];
        Ok((Conditions::of(&guards, &conds), maps))
    }

    /// The canonical condition `c`. A condition with no rows in `cond_guard` is an error: the
    /// index writes `true` as a null `settle.cond_id`, never as an id.
    pub(crate) fn get(&self, c: CondId) -> Result<CanonCond, String> {
        match self.map.binary_search_by_key(&c, |e| e.0) {
            Ok(i) => Ok(self.map[i].1),
            Err(_) => Err(format!(
                "condition id {} is not in {}",
                c.0,
                cond_guard::FILENAME
            )),
        }
    }

    /// The place of guard `g` of condition `c` among its canonical condition's guards, which
    /// are in content order.
    pub(crate) fn place(&self, c: CondId, g: u32) -> u32 {
        let i = self
            .places
            .binary_search_by_key(&(c, g), |e| e.0)
            .expect("a guard of cond_guard has a place");
        self.places[i].1
    }
}

/// `dir`'s outcomes, by condition and guard and then by content, or none if `present` is false.
fn load_guards(
    dir: &FsPath,
    side: Side,
    present: bool,
    fns: &FunctionNames,
) -> Result<Vec<(GuardKey, CanonGuard)>, Error> {
    if !present {
        return Ok(Vec::new());
    }
    let raw = load_raw(dir, side, Table::CondGuard, |d| cond_guard::try_load(d))?;
    let mut rows = Vec::with_capacity(raw.len());
    for (i, row) in raw.iter().enumerate() {
        let guard = canon_guard(fns, row).map_err(|msg| {
            Error::new(format!(
                "{} in {side}, row {i} {row:?}: {msg}",
                cond_guard::FILENAME
            ))
        })?;
        rows.push(((row.1, row.2), guard));
    }
    rows.sort_unstable_by(|x, y| x.0.cmp(&y.0).then_with(|| x.1.content_cmp(&y.1)));
    rows.dedup_by(|x, y| x.0 == y.0 && x.1.content_cmp(&y.1).is_eq());
    Ok(rows)
}

/// Row `row` of `cond_guard`, less its condition and guard number.
pub(crate) fn canon_guard(
    fns: &FunctionNames,
    (f, _cond, _guard, kind, var, path, target, value): &cond_guard::Record,
) -> Result<CanonGuard, String> {
    Ok(CanonGuard {
        function: fns.get(*f)?,
        kind: *kind,
        var: guard_var(*var)?,
        path: *path,
        target: target
            .map(|t| CanonTarget::from_object(t, |f| fns.get(f)))
            .transpose()?,
        value: *value,
    })
}

impl ContentOrd for CanonGuard {
    fn content_order(&self, other: &Self, _: &Cx<'_>) -> Ordering {
        self.content_cmp(other)
    }
}

/// Names are ordered as the conditions are by content.
impl ContentOrd for CanonCond {
    fn content_order(&self, other: &Self, _: &Cx<'_>) -> Ordering {
        self.cmp(other)
    }
}

impl ContentOrd for MaybeCond {
    fn content_order(&self, other: &Self, cx: &Cx<'_>) -> Ordering {
        self.0.content_order(&other.0, cx)
    }
}

/// Prints the condition, or nothing if there is none.
impl Col for MaybeCond {
    fn col(&self, cx: &Cx<'_>, out: &mut String) {
        if let Some(c) = &self.0 {
            c.col(cx, out)
        }
    }
}

/// Prints the guard's vertex, then its kind and outcome: `formal(0) class ptr<f>`,
/// `formal(0).k const "a"`, `formal(0) alloc`. A row whose outcome does not fit its kind prints
/// what it holds.
impl Col for CanonGuard {
    fn col(&self, cx: &Cx<'_>, out: &mut String) {
        self.var.col(cx, out);
        write!(out, "{}", self.path).unwrap();
        out.push_str(match self.kind {
            GuardKind::Class => " class",
            GuardKind::IndexConst => " const",
            GuardKind::IndexAlloc => " alloc",
        });
        if let Some(t) = &self.target {
            out.push(' ');
            t.col(cx, out);
        }
        if let Some(v) = &self.value {
            write!(out, " {:?}", v.as_str()).unwrap();
        }
    }
}

/// Prints the condition's function and guards, `f: g1 & g2`, a guard of several outcomes as
/// `o1 | o2` (in parentheses beside another guard), or `true` if it has none. A condition
/// whose guards are in several functions names each outcome's function.
impl Col for CanonCond {
    fn col(&self, cx: &Cx<'_>, out: &mut String) {
        let conds = cx.conditions();
        let Some(first) = conds.guards(*self).flatten().next() else {
            out.push_str("true");
            return;
        };
        let one_function = conds
            .guards(*self)
            .flatten()
            .all(|g| g.function == first.function);
        if one_function {
            write!(out, "{}: ", first.function.as_str()).unwrap();
        }
        let several = conds.guards(*self).nth(1).is_some();
        for (i, guard) in conds.guards(*self).enumerate() {
            if i > 0 {
                out.push_str(" & ");
            }
            let paren = several && guard.len() > 1;
            if paren {
                out.push('(');
            }
            for (j, g) in guard.iter().enumerate() {
                if j > 0 {
                    out.push_str(" | ");
                }
                if !one_function {
                    write!(out, "{}: ", g.function.as_str()).unwrap();
                }
                g.col(cx, out);
            }
            if paren {
                out.push(')');
            }
        }
    }
}
