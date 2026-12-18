//! The admissible access-path suffixes, frozen before the fixpoint.
//!
//! Suffix congruence and the `lv[v]` rules build longer paths during the
//! analysis, and nothing else bounds how long they get. A [`PathSet`] is the
//! universe of accessor suffixes the analysis may build: a rule that builds a
//! path derives its fact only when the new suffix is a member. The set is an
//! input, so a front end can seed it with the paths its own program mentions
//! (CTADL's syntactic and codegen paths, for instance); without one, the
//! analysis derives a default from the program's own accessors.
//!
//! This is the approximation CTADL's index makes with its admissible paths: a
//! flow that needs a path outside the set is dropped, silently. Checks and
//! rejections are counted, so a run can say how often the bound cut
//! something.
//!
//! Only rules that *lengthen* a suffix check membership. Rebasing a path onto
//! a call's argument vertex keeps its suffix, and an `assign` or an actual
//! seeds its own paths straight from the program, which
//! [`PathSet::syntactic`] always contains.
//!
//! The members are held by ctadl's frozen set
//! ([`ctadl_index::index_engine::path_set::PathSet`]), which checks a joined
//! path `prefix · [adjust] · rest` without building it. This module adds the
//! counters and the ways of building a set from a program.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ctadl_index::index_engine::path_set as frozen;
use ctadl_ir::cir::{PathSegment, Symbol};

use crate::access_path::{PathKind, path_kind};
use crate::ir::{Path, Program};

/// The rules that check a path against the set, for counting which of them
/// builds the candidates the set admits or rejects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathCheck {
    /// The store rule: a store's destination moved onto a symbolic path.
    Store,
    /// Suffix congruence, destination side.
    CongruenceDst,
    /// Suffix congruence, source side.
    CongruenceSrc,
    /// A decided `lv[v]` access.
    Index,
    /// A read through the global frame: the frame's value at `k.rest` landed
    /// at the read edge's destination `x.rest`.
    FrameRead,
}

impl PathCheck {
    pub const ALL: [PathCheck; 5] = [
        PathCheck::Store,
        PathCheck::CongruenceDst,
        PathCheck::CongruenceSrc,
        PathCheck::Index,
        PathCheck::FrameRead,
    ];

    /// The name a run's statistics use for this rule.
    pub fn name(self) -> &'static str {
        match self {
            PathCheck::Store => "store",
            PathCheck::CongruenceDst => "congr_dst",
            PathCheck::CongruenceSrc => "congr_src",
            PathCheck::Index => "index",
            PathCheck::FrameRead => "frame_read",
        }
    }
}

/// The admissible accessor suffixes. See the module docs.
pub struct PathSet {
    members: Arc<frozen::PathSet>,
    /// Membership checks, hit or miss.
    checked: AtomicUsize,
    /// Membership checks that failed.
    rejected: AtomicUsize,
    /// `checked` and `rejected` per rule, indexed by [`PathCheck`], for the
    /// checks made through [`PathSet::admits_for`].
    by_rule: [(AtomicUsize, AtomicUsize); PathCheck::ALL.len()],
}

/// The empty set.
impl Default for PathSet {
    fn default() -> Self {
        Self::from_suffixes([])
    }
}

impl PathSet {
    /// The set of exactly `suffixes`.
    pub fn from_suffixes(suffixes: impl IntoIterator<Item = Path>) -> Self {
        Self::from_frozen(frozen::PathSetRef(Arc::new(frozen::PathSet::from_paths(
            suffixes,
        ))))
    }

    /// The set `members` as it is, shared and not copied: ctadl's computed
    /// set, for instance.
    pub fn from_frozen(members: frozen::PathSetRef) -> Self {
        PathSet {
            members: members.0,
            checked: AtomicUsize::new(0),
            rejected: AtomicUsize::new(0),
            by_rule: Default::default(),
        }
    }

    /// The suffixes `prog` mentions: every non-empty suffix of the normal
    /// form of every `assign` path, destination and source (`y.f.g = x.h`
    /// gives `.f.g`, `.g` and `.h`; `[20].[30].f` gives `[50].f` and `.f`),
    /// and of every `actual_arg` path (`f(o.f.g)` gives `.f.g` and `.g`),
    /// and, when it has an `lv[v]` access, `[π]` and `[c]` for every constant
    /// it assigns (the accessors such an access may be decided to). An
    /// `assign` seeds its paths whole, and the store and congruence rules
    /// append a suffix of one to some other path, so a prefix alone (`.f` of
    /// `.f.g`) is not added.
    pub fn syntactic(prog: &Program) -> Self {
        let mut members: HashSet<Path> = HashSet::new();
        let paths = prog
            .assign
            .iter()
            .flat_map(|(_, _, d, _, src)| [*d, *src])
            .chain(prog.actual_arg.iter().map(|(_, _, _, p)| *p));
        // A `Path` is in normal form, and its suffixes are its tails.
        for mut path in paths {
            while !path.is_empty() {
                members.insert(path);
                path = path.tail();
            }
        }
        let mut add = |a: PathSegment| {
            members.insert(Path::from_accesses([a]));
        };
        if !prog.load_index_var.is_empty() || !prog.store_index_var.is_empty() {
            add(PathSegment::IndexUnknown);
            for (_, _, c) in &prog.const_assign {
                add(PathSegment::Index(Symbol::from(c.as_str())));
            }
        }
        Self::from_suffixes(members)
    }

    /// `self`, plus the normal form of every concatenation of two of its
    /// members (`[4]` · `[8].deref` is `[12].deref`): one level of
    /// composition, as CTADL composes its model paths with its program paths.
    /// A concatenation that is empty (`[8]` · `[-8]`) or void is dropped.
    pub fn with_concatenations(self) -> Self {
        let base: Vec<Path> = self.iter().collect();
        let mut members: HashSet<Path> = base.iter().copied().collect();
        for a in &base {
            for b in &base {
                insert_normalized(&mut members, a.iter().chain(b.iter()).cloned());
            }
        }
        Self::from_suffixes(members)
    }

    /// `self` closed under the terminal `#value`, as ctadl-index's
    /// `with_value_paths` closes the computed set
    /// (`ctadl-index/src/index_engine/mod.rs`): once a member mentions
    /// `#value`, every member `p` and the empty path gain `p.#value` (normal,
    /// so `p.[k].#value` is `p.#value`), and a member with a segment after
    /// `#value` is dropped. A set without `#value` is unchanged.
    fn with_value_paths(self) -> Self {
        if !self.iter().any(|m| m.iter().any(PathSegment::is_value)) {
            return self;
        }
        let mut members = HashSet::with_capacity(2 * self.len() + 1);
        members.insert(Path::from_accesses([PathSegment::Value]));
        for m in self.iter() {
            let base: Vec<PathSegment> = match m.iter().position(PathSegment::is_value) {
                None => m.iter().cloned().collect(),
                Some(i) if i + 1 == m.len() => m.iter().take(i).cloned().collect(),
                Some(_) => continue,
            };
            let with_value = base.iter().cloned().chain([PathSegment::Value]);
            insert_normalized(&mut members, with_value);
            insert_normalized(&mut members, base);
        }
        Self::from_suffixes(members)
    }

    /// `self`, plus `.deref`, `p.deref` and `.deref.p` for every member `p`,
    /// then closed under `#value`: the `deref` model path that ctadl-index's
    /// `compute_paths` adds (`ctadl-index/src/index_engine/mod.rs`), for C,
    /// CIL and pcode.
    pub fn with_deref_paths(self) -> Self {
        let base: Vec<Path> = self.iter().collect();
        let mut members: HashSet<Path> = base.iter().copied().collect();
        members.insert(Path::from_accesses([PathSegment::Deref]));
        for m in &base {
            let m_deref = m.iter().cloned().chain([PathSegment::Deref]);
            let deref_m = [PathSegment::Deref].into_iter().chain(m.iter().cloned());
            insert_normalized(&mut members, m_deref);
            insert_normalized(&mut members, deref_m);
        }
        Self::from_suffixes(members).with_value_paths()
    }

    /// `self ∪ other`.
    pub fn union(self, other: PathSet) -> Self {
        Self::from_suffixes(self.iter().chain(other.iter()))
    }

    /// The default when no set is given: [`PathSet::syntactic`] with
    /// [`PathSet::with_concatenations`], closed under `#value`.
    pub fn default_for(prog: &Program) -> Self {
        Self::syntactic(prog)
            .with_concatenations()
            .with_value_paths()
    }

    /// The member equal to the normal form of `prefix · [adjust] · rest`, if
    /// it is admissible: a member, and not void (S3 of `docs/ir.md`).
    /// `[adjust]` is an offset segment, present only when `adjust` is `Some`.
    /// Neither builds the path nor allocates ([`frozen::PathSet::concat`]); a
    /// whole path `p` is checked as `admits(&p, None, &Path::EMPTY)`. Every
    /// check is counted, and every miss.
    #[inline]
    pub fn admits(&self, prefix: &Path, adjust: Option<i64>, rest: &Path) -> Option<Path> {
        self.checked.fetch_add(1, Ordering::Relaxed);
        // The frozen set holds whatever it was given, a void path included.
        let hit = self
            .members
            .concat(prefix, adjust, rest)
            .filter(|m| path_kind(*m) != PathKind::Void);
        if hit.is_none() {
            self.rejected.fetch_add(1, Ordering::Relaxed);
        }
        hit
    }

    /// [`PathSet::admits`], also counted against `rule`.
    #[inline]
    pub fn admits_for(
        &self,
        rule: PathCheck,
        prefix: &Path,
        adjust: Option<i64>,
        rest: &Path,
    ) -> Option<Path> {
        let hit = self.admits(prefix, adjust, rest);
        let (checked, rejected) = &self.by_rule[rule as usize];
        checked.fetch_add(1, Ordering::Relaxed);
        if hit.is_none() {
            rejected.fetch_add(1, Ordering::Relaxed);
        }
        hit
    }

    /// Whether `suffix` is a member as written. Members are normal, as every
    /// [`Path`] is.
    pub fn contains(&self, suffix: &Path) -> bool {
        self.members.contains(suffix)
    }

    /// Every member, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = Path> + '_ {
        self.members.iter()
    }

    pub fn len(&self) -> usize {
        self.members.len()
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    /// Membership checks so far, through [`PathSet::admits`].
    pub fn checked(&self) -> usize {
        self.checked.load(Ordering::Relaxed)
    }

    /// Failed membership checks so far: checks, not paths, since a candidate
    /// is checked again when its rule re-fires.
    pub fn rejected(&self) -> usize {
        self.rejected.load(Ordering::Relaxed)
    }

    /// `(checked, rejected)` for the checks `rule` made.
    pub fn checks_by(&self, rule: PathCheck) -> (usize, usize) {
        let (checked, rejected) = &self.by_rule[rule as usize];
        (
            checked.load(Ordering::Relaxed),
            rejected.load(Ordering::Relaxed),
        )
    }
}

/// The frozen set, for the access-path helpers that look up a member's
/// prefixes and splits ([`frozen::PathSet::splits`]).
impl std::ops::Deref for PathSet {
    type Target = frozen::PathSet;
    fn deref(&self) -> &frozen::PathSet {
        &self.members
    }
}

/// Adds the normal form of `path` to `members`, unless it is empty or void.
fn insert_normalized(members: &mut HashSet<Path>, path: impl IntoIterator<Item = PathSegment>) {
    let n = Path::from_accesses(path);
    if !n.is_empty() && path_kind(n) != PathKind::Void {
        members.insert(n);
    }
}

/// A shared [`PathSet`] that can sit in a relation: it compares and hashes by
/// identity, since the analysis holds exactly one.
#[derive(Clone)]
pub struct PathSetRef(pub Arc<PathSet>);

impl PartialEq for PathSetRef {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for PathSetRef {}
impl std::hash::Hash for PathSetRef {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (Arc::as_ptr(&self.0) as usize).hash(state)
    }
}
impl fmt::Debug for PathSetRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PathSet({} suffixes)", self.0.len())
    }
}
impl std::ops::Deref for PathSetRef {
    type Target = PathSet;
    fn deref(&self) -> &PathSet {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(x: &str) -> PathSegment {
        PathSegment::Field(x.into())
    }

    fn path(accessors: impl IntoIterator<Item = PathSegment>) -> Path {
        Path::from_accesses(accessors)
    }

    #[test]
    fn membership_is_exact_and_misses_are_counted() {
        let ps = PathSet::from_suffixes([path([f("a")]), path([f("a"), f("b")])]);
        let admits = |p: Path| ps.admits(&p, None, &Path::EMPTY).is_some();
        assert!(admits(path([f("a")])));
        assert!(admits(path([f("a"), f("b")])));
        assert!(!admits(path([f("b")])));
        assert!(!admits(path([f("a"), f("b"), f("b")])));
        assert_eq!(ps.rejected(), 2);
    }

    #[test]
    fn concatenation_is_one_level() {
        let ps = PathSet::from_suffixes([path([f("a")]), path([f("b")])]).with_concatenations();
        assert_eq!(ps.len(), 6);
        assert!(ps.contains(&path([f("b"), f("a")])));
        assert!(!ps.contains(&path([f("a"), f("a"), f("a")])));
    }
}
