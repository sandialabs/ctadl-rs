//! Canonical conditions: a condition named by its guards.
//!
//! A condition's guards are its rows of `cond_guard`, each with the condition id removed and
//! function ids replaced by names. Condition ids are numbered per run, so two runs may give one
//! condition different ids; [`index_canon::Names`] gives two conditions, on either side, one
//! name exactly when they have the same set of guards, as it does for instructions
//! ([`crate::insn`]).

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
/// guard by guard, a proper prefix first. [`Conditions::TRUE`], with no guards, is the condition
/// of an id `cond_guard` does not hold.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct CanonCond(u32);

/// A condition column that may be empty, as `settle`'s `by_cond_id`. Its own type, since
/// `Option` cannot have a [`Col`] of its own beside the one every [`DumpCol`] has.
///
/// [`DumpCol`]: ctadl_index::index_engine::dump::DumpCol
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct MaybeCond(pub Option<CanonCond>);

/// One outcome of one guard, less its condition: what a row of `cond_guard` says.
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

/// Both sides' distinct conditions, each stored once, with the names [`index_canon::Names`]
/// gives them: equal exactly when the guards are, and ordered as the guards are by content.
pub struct Conditions {
    guards: Vec<CanonGuard>,
    /// Condition `id` is `guards[starts[id]..starts[id + 1]]`.
    starts: Vec<usize>,
}

impl Conditions {
    /// The condition with no guards, which always holds.
    pub const TRUE: CanonCond = CanonCond(0);

    /// No conditions but the true one, for a diff of tables that name no condition.
    pub fn empty() -> Self {
        Conditions {
            guards: Vec::new(),
            starts: vec![0, 0],
        }
    }

    /// Each of `names`' conditions, once.
    fn of(names: &Names<CondId, CanonGuard>) -> Self {
        let mut conds = Conditions {
            guards: Vec::new(),
            starts: vec![0],
        };
        for id in 0..names.len() {
            let id = u32::try_from(id).expect("fewer than 2^32 conditions");
            conds.guards.extend_from_slice(names.facts_of(id));
            conds.starts.push(conds.guards.len());
        }
        conds
    }

    /// The guards of condition `c`, sorted by content.
    pub fn get(&self, c: CanonCond) -> &[CanonGuard] {
        let i = c.0 as usize;
        &self.guards[self.starts[i]..self.starts[i + 1]]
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

/// One side's map from condition id to canonical condition, sorted by id.
pub(crate) struct CondMap {
    map: Vec<(CondId, CanonCond)>,
}

impl CondMap {
    pub(crate) fn empty() -> Self {
        CondMap { map: Vec::new() }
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
        let names = Names::build(&a, &b, &CondId::cmp, &CanonGuard::content_cmp)
            .ok_or_else(|| Error::new("naming conditions: guards out of order or too many"))?;
        let map = |rows: &[(CondId, CanonGuard)], side_b: bool| {
            let mut map: Vec<(CondId, CanonCond)> = rows
                .iter()
                .map(|(c, _)| (*c, CanonCond(names.name(side_b, c, &CondId::cmp))))
                .collect();
            map.dedup_by_key(|e| e.0);
            CondMap { map }
        };
        let maps = [map(&a, false), map(&b, true)];
        Ok((Conditions::of(&names), maps))
    }

    /// The canonical condition `c`. A condition with no rows in `cond_guard` has no guards:
    /// [`Conditions::TRUE`].
    pub(crate) fn get(&self, c: CondId) -> CanonCond {
        match self.map.binary_search_by_key(&c, |e| e.0) {
            Ok(i) => self.map[i].1,
            Err(_) => Conditions::TRUE,
        }
    }
}

/// `dir`'s guards, by condition and then by content, or none if `present` is false.
fn load_guards(
    dir: &FsPath,
    side: Side,
    present: bool,
    fns: &FunctionNames,
) -> Result<Vec<(CondId, CanonGuard)>, Error> {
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
        rows.push((row.1, guard));
    }
    rows.sort_unstable_by(|x, y| x.0.cmp(&y.0).then_with(|| x.1.content_cmp(&y.1)));
    Ok(rows)
}

/// Row `row` of `cond_guard`, less its condition.
pub(crate) fn canon_guard(
    fns: &FunctionNames,
    (f, _cond, kind, var, path, target, value): &cond_guard::Record,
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

/// Prints the condition's function and guards, `f: g1 & g2`, or `true` if it has none. A
/// condition whose guards are in several functions names each guard's function.
impl Col for CanonCond {
    fn col(&self, cx: &Cx<'_>, out: &mut String) {
        let guards = cx.conditions().get(*self);
        let Some(first) = guards.first() else {
            out.push_str("true");
            return;
        };
        let one_function = guards.iter().all(|g| g.function == first.function);
        if one_function {
            write!(out, "{}: ", first.function.as_str()).unwrap();
        }
        for (i, g) in guards.iter().enumerate() {
            if i > 0 {
                out.push_str(" & ");
            }
            if !one_function {
                write!(out, "{}: ", g.function.as_str()).unwrap();
            }
            g.col(cx, out);
        }
    }
}
