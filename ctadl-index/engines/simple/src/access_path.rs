//! Access paths and summary constraints.
//!
//! An abstract state is a set of set constraints over *access paths* `ω`, a
//! root followed by a sequence of accessors ([`PathSegment`]s):
//!
//! ```text
//! ω ⊇ ω′        ω ⊇ {l}        ω ⊇ {c}
//! ```
//!
//! A procedure's summary is the set of constraints it adds to whatever state
//! its caller is in. In a published summary the paths are rooted at the
//! *symbolic variables* the analysis introduces per procedure, `par_i@p` for
//! the `i`-th formal and `ret@p` for the return value, or at a global
//! `$C.f`. While a procedure is still being summarized, paths may also be
//! rooted at its locals and at its calls' vertices; those are left out of
//! the summary it publishes.
//!
//! The accessors are a field `.f`, a constant index `[c]`, `[π]` for an
//! index that cannot be decided yet (a variable index whose points-to set is
//! not all constants), and the low-level `.[k]`, `.deref` and `.#value`.
//!
//! A root is a [`FlowVariable`] and the accessors are an interned [`Path`], which is always in
//! normal form ([`ctadl_ir::cir::path`]). A root names no procedure: every row that holds an
//! access path also holds the procedure it belongs to, its *holder*, and `par_i@p`, `ret@p` and
//! a call's vertices are the holder's. So printing a path takes the holder and a [`Names`]
//! table ([`Show`]).
//!
//! The prefix helpers the rules use find their keys by lookup and never intern: a key that was
//! never interned is in no relation, so the join after it would fail anyway. A member of the
//! path set has its splits precomputed ([`PathSet::splits`]); any other path's keys are looked
//! up in the interner ([`Path::try_cons`]) and skipped when absent.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;

use ctadl_index::facts::{
    CallDispatchKey, CallTargetObject, DeepResultId, FlowVariable, FlowVariableKind, FlowVertex,
    FormalIndex, FunctionId, GlobalId, InsnId, Path, Str, match_prefix_split,
};
use ctadl_index::index_engine::path_set::PathSet;
use ctadl_ir::cir::{Offset, PathSegment};

/// The index of a formal or of a call's argument. Index 0 is the receiver.
pub type ArgIdx = i16;

/// The index of a return slot or of a call's result slot. Slot 0 is the return value.
pub type RetIdx = i16;

/// The root of an access path: a program variable, one of the symbolic
/// variables the analysis invents to stand for values that flow into or out
/// of a procedure, or one of the per-call vertices of a call.
///
/// The roots play two different roles. Every root may *key* a `points` row,
/// but only a published root, `par_i@p`, `ret@p` or a global `$C.f`, is ever
/// a *value* of one ([`BaseExt::is_symbolic_value`]): it names what a caller,
/// or for a global the global frame, supplies. A local is eliminated before
/// publication and a placeholder ([`BaseExt::is_placeholder`]) is a vertex
/// values flow through, so neither stands for anything a caller could
/// resolve.
///
/// A root is stored as a [`FlowVariable`]; this is its decoded form, to match on. The
/// procedure of `par_i@p` and `ret@p`, and the one containing a call's vertices, is the row's
/// holder. [`Base::pack`] and [`BaseExt::base`] convert.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Base {
    /// A local of the procedure being summarized. Transitively eliminated
    /// before the summary is published, so never seen by a caller.
    Var(Str),
    /// `par_i@p`: whatever the caller passes as `p`'s `i`-th argument.
    /// Index 0 is the receiver, matching [`crate::ir`]'s `formal`.
    /// Stored as `Formal(i)`.
    Param(ArgIdx),
    /// `ret{i}@p`: `p`'s return slot `i`. Slot 0 is the return value,
    /// printed `ret@p`. Stored as `Formal(-(i+1))`.
    Ret(RetIdx),
    /// The `i`-th argument of the call `s`, known or critical, in the
    /// procedure that contains it: the vertex a callee's `par_i` is
    /// instantiated onto. The call wires it both ways to its actual,
    /// `Arg(s, i) ⊇ a_i` and `a_i ⊇ Arg(s, i)`, so a callee's store through
    /// `par_i` writes back to the actual. The vertex is an ordinary node of
    /// the constraint graph, so a callee summary is an edge between two vertices
    /// of one call, never rebased onto the actuals. It keys `points` rows and
    /// edges but is never a value: whatever flows into it is in the points-to
    /// set of whatever it flows into. It is never published: a caller sees a
    /// decided call's effects as guarded constraints over the holder's
    /// parameters instead (see [`crate::cond`]), so the vertex needs no call
    /// string to tell its instances apart. For an `lv[v]` access the operand
    /// slots (`BASE_SLOT` and the others) are its
    /// arguments. Stored as `CallArg(s, i)`.
    Arg(InsnId, ArgIdx),
    /// Result slot `i` of the call (or `lv[v]` load, slot 0) `s`: the vertex
    /// a callee's `ret{i}` is instantiated onto, wired `r ⊇ ArgRet(s, i)`.
    /// Stored as `CallArg(s, -(i+1))`.
    ArgRet(InsnId, RetIdx),
    /// `$C.f`: the static field `f` of class `C`, one global per field. A
    /// symbolic value, published by every procedure that mentions it, and
    /// left as it is by the renaming at a call. It is always closed: no
    /// guard is ever stated over a global path. Facts about it pool in the
    /// global frame ([`ctadl_index::facts::GLOBAL_FRAME`]).
    Global(GlobalId),
    /// A deep read's result in the procedure that makes it: the root its
    /// destination `y.d` holds (see [`crate::deep`]). Not in the simple
    /// design, which has no deep reads. It flows like a parameter inside its
    /// procedure but is never a published root, so no caller ever sees it.
    /// Stored as [`FlowVariable::site`].
    Site(DeepResultId),
}

impl Base {
    /// The stored form of this root.
    pub fn pack(self) -> FlowVariable {
        match self {
            Base::Var(v) => FlowVariable::local(v),
            Base::Param(i) => FlowVariable::formal_index(FormalIndex::new(i)),
            Base::Ret(i) => FlowVariable::formal_index(FormalIndex::new(-(i + 1))),
            Base::Arg(s, i) => FlowVariable::call_actual(s, FormalIndex::new(i)),
            Base::ArgRet(s, i) => FlowVariable::call_actual(s, FormalIndex::new(-(i + 1))),
            Base::Global(g) => FlowVariable::global(g),
            Base::Site(s) => FlowVariable::site(s),
        }
    }
}

/// S's methods on a root, for its stored form.
pub trait BaseExt: Sized {
    /// The decoded root. Panics on an uninitialized variable, which the analysis never makes.
    fn base(&self) -> Base;

    /// True for the roots that may be a symbolic *value* in a points-to set:
    /// the published roots `par_i@p` and `ret@p`, which stand for what a
    /// caller supplies, and the globals `$C.f`, which stand for what the
    /// global frame holds. Only they survive into a published summary. Only
    /// the parameters stay open, unknown until a caller supplies them, and
    /// are what a guard is renamed onto: a global is always closed.
    fn is_symbolic_value(&self) -> bool;

    /// The base an `assign` side's root stands for: a local is [`Base::Var`].
    /// An `assign`'s roots are already [`FlowVariable`]s, so this is the root itself.
    fn of_root(r: &Self) -> Self;

    /// True for the per-call vertices, a call's arguments and result. A
    /// placeholder keys `points` rows and edges like a local does, and a
    /// guard stated over one is open in its holder, but it is never a value.
    fn is_placeholder(&self) -> bool;

    /// The call this root is a vertex of, if any.
    fn call_stmt(&self) -> Option<InsnId>;

    /// True for `par_i@holder`, a parameter of the procedure whose row holds this root.
    fn is_param(&self) -> bool;

    /// True for `par_i@q`, where `holder` is the procedure whose row holds this root:
    /// [`BaseExt::is_param`] and `holder == q`.
    fn is_param_of(&self, holder: FunctionId, q: FunctionId) -> bool {
        self.is_param() && holder == q
    }

    /// σ: a callee's root, as seen at the call `s`, known or decided.
    /// `par_i@callee` lands on the call's vertex `Arg(s, i)` and
    /// `ret{i}@callee` on `ArgRet(s, i)`; a global is the same global in the
    /// caller. A summary and its guards are renamed by this alone.
    /// [`FlowVariable::call_root`] of the root, for a root that has one.
    fn at_call(&self, s: InsnId) -> Option<Self>;
}

impl BaseExt for FlowVariable {
    fn base(&self) -> Base {
        match self.kind() {
            FlowVariableKind::Local(v) => Base::Var(v),
            FlowVariableKind::Formal(i) if *i >= 0 => Base::Param(*i),
            FlowVariableKind::Formal(i) => Base::Ret(-*i - 1),
            FlowVariableKind::CallArg(c) => {
                let id = ctadl_index::facts::CallArgId::try_from(c).expect("a packed call arg");
                if id.formal >= 0 {
                    Base::Arg(id.insn_id, id.formal)
                } else {
                    Base::ArgRet(id.insn_id, -id.formal - 1)
                }
            }
            FlowVariableKind::Global(g) => Base::Global(g),
            FlowVariableKind::Site(s) => Base::Site(s),
            FlowVariableKind::Uninit => unreachable!("the analysis makes no uninit variable"),
        }
    }

    #[inline]
    fn is_symbolic_value(&self) -> bool {
        self.is_formal() || self.is_global()
    }

    #[inline]
    fn of_root(r: &Self) -> Self {
        *r
    }

    #[inline]
    fn is_placeholder(&self) -> bool {
        self.is_call_arg()
    }

    fn call_stmt(&self) -> Option<InsnId> {
        match self.base() {
            Base::Arg(s, _) | Base::ArgRet(s, _) => Some(s),
            _ => None,
        }
    }

    #[inline]
    fn is_param(&self) -> bool {
        self.formal().is_some_and(|i| *i >= 0)
    }

    #[inline]
    fn at_call(&self, s: InsnId) -> Option<Self> {
        self.as_root().map(|r| FlowVariable::call_root(s, r))
    }
}

/// The classes of a normal-form path (ctadl's S3), checked in this order.
///
/// - `Void`: a field, `deref` or index follows `#value`: it denotes nothing.
/// - `Address`: ends in an offset: not a cell.
/// - `Location`: everything else: empty, or ending in a field, index, `deref` or `#value`.
pub use ctadl_ir::cir::path::PathClass as PathKind;

/// True if `accessors` has an offset or `#value`, the only segments S2
/// rewrites. Java and dex paths never do.
#[inline]
pub fn has_equations(accessors: Path) -> bool {
    accessors
        .iter()
        .any(|a| matches!(a, PathSegment::Offset(_) | PathSegment::Value))
}

/// The class of the normal-form path `accessors` (ctadl `docs/ir.md` S3):
/// void, else address, else location. `ctadl_ir::cir::path::classify` on a [`Path`], in one
/// walk and without collecting its segments.
pub fn path_kind(accessors: Path) -> PathKind {
    let mut after_value = false;
    let mut last = None;
    for a in accessors.iter() {
        if after_value
            && matches!(
                a,
                PathSegment::Field(_)
                    | PathSegment::Deref
                    | PathSegment::Index(_)
                    | PathSegment::IndexUnknown
            )
        {
            return PathKind::Void;
        }
        after_value |= a.is_value();
        last = Some(a);
    }
    match last {
        Some(PathSegment::Offset(_)) => PathKind::Address,
        _ => PathKind::Location,
    }
}

/// True if `a` is an offset or `#value`: a segment a source `k.[m]` may match with an
/// adjustment, or be absorbed by.
#[inline]
fn is_equation(a: Option<&PathSegment>) -> bool {
    matches!(a, Some(PathSegment::Offset(_) | PathSegment::Value))
}

/// The interned path `p[..n] · base`, by lookup: `None` if it was never interned. `p[..n] ·
/// base` must be in normal form as it stands. Recurses `n` deep instead of collecting `p`'s
/// segments.
fn lookup_prefix(p: Path, n: usize, base: Path) -> Option<Path> {
    if n == 0 {
        return Some(base);
    }
    let head = p.head()?;
    let tail = lookup_prefix(p.tail(), n - 1, base)?;
    Path::try_cons(head, tail)
}

/// An access path `ω`, a [`FlowVariable`] and a suffix of accessors, e.g. `par_1@getP["cur"]` or
/// `ret@p.f[π]`. `Copy`: the root is 8 bytes and the suffix an interned 4-byte [`Path`], so
/// extending a path interns its suffix. It is a [`FlowVertex`] with S's field names.
///
/// `Ord` acts on the handles, so it is not reproducible across runs: sort with
/// [`AccessPath::content_cmp`] wherever the order is printed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccessPath {
    pub base: FlowVariable,
    pub accessors: Path,
}

impl From<FlowVertex> for AccessPath {
    fn from(FlowVertex(base, accessors): FlowVertex) -> Self {
        Self { base, accessors }
    }
}

impl From<AccessPath> for FlowVertex {
    fn from(a: AccessPath) -> Self {
        FlowVertex(a.base, a.accessors)
    }
}

impl AccessPath {
    /// The bare path `base`, with no accessors.
    pub fn new(base: FlowVariable) -> Self {
        Self {
            base,
            accessors: Path::EMPTY,
        }
    }

    /// The path `base.accessors` in normal form. A [`Path`] is always in normal form.
    pub fn with_accessors(base: FlowVariable, accessors: Path) -> Self {
        Self { base, accessors }
    }

    /// The path `v` for a program variable.
    pub fn var(v: impl Into<Str>) -> Self {
        Self::new(Base::Var(v.into()).pack())
    }

    /// The path `par_i@p`, for the holder `p`.
    pub fn param(i: ArgIdx) -> Self {
        Self::new(Base::Param(i).pack())
    }

    /// The path `ret@p`, return slot 0.
    pub fn ret() -> Self {
        Self::ret_slot(0)
    }

    /// The path `ret{i}@p`, return slot `i`.
    pub fn ret_slot(i: RetIdx) -> Self {
        Self::new(Base::Ret(i).pack())
    }

    /// The path `$t.f`, rooted at a static field.
    pub fn global(g: GlobalId) -> Self {
        Self::new(Base::Global(g).pack())
    }

    /// The vertex for argument `i` of the call `s`. Argument 0 is the
    /// receiver of a virtual call.
    pub fn arg(s: InsnId, i: ArgIdx) -> Self {
        Self::new(Base::Arg(s, i).pack())
    }

    /// The vertex for result slot 0 of the call `s`.
    pub fn arg_ret(s: InsnId) -> Self {
        Self::arg_ret_slot(s, 0)
    }

    /// The vertex for result slot `i` of the call `s`.
    pub fn arg_ret_slot(s: InsnId, i: RetIdx) -> Self {
        Self::new(Base::ArgRet(s, i).pack())
    }

    /// The same root with the accessors `accessors`.
    #[inline]
    fn with_path(&self, accessors: Path) -> Self {
        Self {
            base: self.base,
            accessors,
        }
    }

    /// `self.a`, built: interns the new suffix.
    fn extended(&self, a: PathSegment) -> Self {
        self.with_path(Path::from_accesses(
            self.accessors.iter().cloned().chain(std::iter::once(a)),
        ))
    }

    /// `ω.f`
    pub fn field(&self, f: &str) -> Self {
        self.extended(PathSegment::Field(f.into()))
    }

    /// `ω[c]`
    pub fn index(&self, c: &str) -> Self {
        self.extended(PathSegment::Index(c.into()))
    }

    /// `ω[π]`
    pub fn index_unknown(&self) -> Self {
        self.extended(PathSegment::IndexUnknown)
    }

    /// The class of this path (ctadl `docs/ir.md` S3); see [`path_kind`].
    pub fn kind(&self) -> PathKind {
        path_kind(self.accessors)
    }

    pub fn is_void(&self) -> bool {
        self.kind() == PathKind::Void
    }

    pub fn is_address(&self) -> bool {
        self.kind() == PathKind::Address
    }

    /// [`match_prefix_split`] on the suffixes, when `self` and `prefix` share
    /// a root.
    pub fn match_prefix_split(&self, prefix: &AccessPath) -> Option<(Option<i64>, Path)> {
        if self.base != prefix.base {
            return None;
        }
        match_prefix_split(&self.accessors, &prefix.accessors)
    }

    /// `(k, m)` with `self = k.[m]`, if `self` ends in an offset. A member of `ps` reads `k`
    /// off its splits; another path walks to its last segment and looks `k` up only when that
    /// segment is an offset. `None` too when `k` was never interned.
    pub fn split_last_offset(&self, ps: &PathSet) -> Option<(AccessPath, i64)> {
        if let [.., (k, last), _] = ps.splits(&self.accessors) {
            return last.head_offset().map(|m| (self.with_path(*k), m));
        }
        let (mut last, mut n) = (self.accessors, 0);
        while !last.tail().is_empty() {
            last = last.tail();
            n += 1;
        }
        let m = last.head_offset()?;
        let k = lookup_prefix(self.accessors, n, Path::EMPTY)?;
        Some((self.with_path(k), m))
    }

    /// Each strict prefix of `self` that an offset or `#value` follows: the
    /// `k` for which a source `k.[m]` may match `self` with an adjustment, or
    /// be absorbed ([`match_prefix_split`]). None for a path without offsets
    /// or `#value`. A key that was never interned is skipped.
    pub fn offset_prefixes<'a>(&'a self, ps: &'a PathSet) -> impl Iterator<Item = AccessPath> + 'a {
        let eq = has_equations(self.accessors);
        let splits = if eq { ps.splits(&self.accessors) } else { &[] };
        let lookups = if eq && splits.is_empty() {
            self.accessors.len()
        } else {
            0
        };
        let mut rest = self.accessors;
        let members = splits
            .iter()
            .filter(|(_, rest)| is_equation(rest.head()))
            .map(|(k, _)| self.with_path(*k));
        let looked_up = (0..lookups).filter_map(move |n| {
            let r = rest;
            rest = rest.tail();
            if !is_equation(r.head()) {
                return None;
            }
            lookup_prefix(self.accessors, n, Path::EMPTY).map(|k| self.with_path(k))
        });
        members.chain(looked_up)
    }

    /// The suffix that moves `self`'s values onto the destination of a
    /// source `k.[m]` that is not a syntactic prefix of `self`: `[n - m]·rest`
    /// for `self = k.[n].rest` (`n ≠ m`), and `#value·rest` for
    /// `self = k.#value·rest`. `None` otherwise, an exact match included.
    ///
    /// Unbuilt, as [`match_prefix_split`] gives it: `(Some(n - m), rest)` or `(None,
    /// #value·rest)`, for `PathSet::concat`. It is `match_prefix_split(self, k.[m])` without
    /// building `k.[m]`: `k` must be an exact prefix, and the segment after it decides.
    pub fn adjusted_rest(&self, k: &AccessPath, m: i64) -> Option<(Option<i64>, Path)> {
        if self.base != k.base {
            return None;
        }
        let after = self.accessors.strip_exact_prefix(&k.accessors)?;
        match after.head()? {
            PathSegment::Offset(Offset(n)) if *n != m => {
                Some((Some(n.wrapping_sub(m)), after.tail()))
            }
            PathSegment::Value => Some((None, after)),
            _ => None,
        }
    }

    /// True for a bare root: a variable or symbolic variable itself.
    pub fn is_base(&self) -> bool {
        self.accessors.is_empty()
    }

    /// The same suffix, in normal form, hung off a different root. This is
    /// the whole of a substitution σ: inlining renames roots and keeps
    /// suffixes.
    pub fn rebase(&self, base: FlowVariable) -> Self {
        Self::with_accessors(base, self.accessors)
    }

    /// The normal form of this path with `rest` appended, used by suffix
    /// congruence. `self` must be in normal form; only the junction and
    /// `rest` are rewritten.
    ///
    /// Found by lookup, never interned: `None` if that path was never interned. A checked
    /// extension takes instead the member `PathSet::concat` returns.
    pub fn extend(&self, rest: Path) -> Option<Self> {
        if rest.is_empty() {
            return Some(*self);
        }
        let (mut len, mut last) = (0, None);
        for a in self.accessors.iter() {
            len += 1;
            last = Some(a);
        }
        let last_off = match last {
            Some(PathSegment::Offset(Offset(a))) => Some(*a),
            _ => None,
        };
        let (n, junction, base) = if last.is_some_and(PathSegment::is_value) {
            // `#value.[k] = #value` and `#value.#value = #value`.
            let absorbed = is_equation(rest.head());
            (len, None, if absorbed { rest.tail() } else { rest })
        } else if rest.head().is_some_and(PathSegment::is_value) {
            // `[k].#value = #value`.
            (len - last_off.is_some() as usize, None, rest)
        } else if let (Some(a), Some(b)) = (last_off, rest.head_offset()) {
            // `[a].[b] = [a+b]`, and a zero sum vanishes.
            let sum = a.wrapping_add(b);
            (len - 1, (sum != 0).then_some(sum), rest.tail())
        } else {
            (len, None, rest)
        };
        let base = match junction {
            Some(s) => Path::try_cons(&PathSegment::Offset(Offset(s)), base)?,
            None => base,
        };
        lookup_prefix(self.accessors, n, base).map(|p| self.with_path(p))
    }

    /// If `self` is `prefix` followed by more accessors, the extra accessors.
    /// `ω.f.g`.strip_prefix(`ω`) is `[.f, .g]`; unrelated paths give `None`.
    /// Exact, as [`Path::strip_exact_prefix`] is, and interns nothing.
    pub fn strip_prefix(&self, prefix: &AccessPath) -> Option<Path> {
        if self.base != prefix.base {
            return None;
        }
        self.accessors.strip_exact_prefix(&prefix.accessors)
    }

    /// Each strict prefix of `self` with the non-empty accessors that follow
    /// it: `ω.f.g` gives `(ω, [.f, .g])` and `(ω.f, [.g])`. A member of `ps` reads them off
    /// its splits, without the last, `(self, [])`; another path's keys are looked up, and one
    /// that was never interned is skipped.
    pub fn proper_prefixes<'a>(
        &'a self,
        ps: &'a PathSet,
    ) -> impl Iterator<Item = (AccessPath, Path)> + 'a {
        let splits = ps.splits(&self.accessors);
        let lookups = if splits.is_empty() {
            self.accessors.len()
        } else {
            0
        };
        let members = splits
            .split_last()
            .map_or(&[][..], |(_, init)| init)
            .iter()
            .map(|(k, rest)| (self.with_path(*k), *rest));
        let mut rest = self.accessors;
        let looked_up = (0..lookups).filter_map(move |n| {
            let r = rest;
            rest = rest.tail();
            lookup_prefix(self.accessors, n, Path::EMPTY).map(|k| (self.with_path(k), r))
        });
        members.chain(looked_up)
    }

    /// Orders by what the root and the accessors denote, not by their ids.
    pub fn content_cmp(&self, other: &Self) -> std::cmp::Ordering {
        FlowVertex::from(*self).content_cmp(&FlowVertex::from(*other))
    }
}

/// The names S's notation prints: of functions, statements, variables, globals, types and
/// signatures. Each default prints the id or T's own notation.
pub trait Names {
    /// The name of the function `f`, as in `par_0@f`.
    fn function(&self, f: FunctionId) -> Cow<'_, str> {
        Cow::Owned(format!("f{}", f.id))
    }

    /// The name of the statement `s` of `holder`, as in `⟨s⟩:arg1`.
    fn statement(&self, holder: FunctionId, s: InsnId) -> Cow<'_, str> {
        let _ = holder;
        Cow::Owned(format!("s{}", s.id))
    }

    /// The name of the local `v`.
    fn variable(&self, v: Str) -> Cow<'_, str> {
        Cow::Borrowed(v.as_str())
    }

    /// The name of the global `g`, `$` included, as in `$C.f`.
    fn global(&self, g: GlobalId) -> Cow<'_, str> {
        Cow::Owned(g.to_string())
    }

    /// The name of a type or allocation, as in `{l14}`.
    fn object(&self, t: CallTargetObject) -> Cow<'_, str> {
        Cow::Owned(t.to_string())
    }

    /// The name of a signature.
    fn signature(&self, k: CallDispatchKey) -> Cow<'_, str> {
        Cow::Owned(k.to_string())
    }
}

/// [`Names`]' defaults: ids and T's notation.
pub struct IdNames;

impl Names for IdNames {}

/// What printing in S's notation needs: the names, and the procedure whose row holds what is
/// printed, the `p` of `par_i@p` and of its calls' vertices.
#[derive(Clone, Copy)]
pub struct Cx<'a> {
    pub names: &'a dyn Names,
    pub holder: FunctionId,
}

impl<'a> Cx<'a> {
    pub fn new(names: &'a dyn Names, holder: FunctionId) -> Self {
        Self { names, holder }
    }
}

/// Printing in S's notation, given a [`Cx`].
pub trait Show {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result;

    /// A `Display` of `self` in `cx`.
    fn show<'a>(&'a self, cx: Cx<'a>) -> Shown<'a, Self> {
        Shown { value: self, cx }
    }
}

/// `value` printed in S's notation in `cx`.
pub struct Shown<'a, T: ?Sized> {
    value: &'a T,
    cx: Cx<'a>,
}

impl<T: Show + ?Sized> fmt::Display for Shown<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.value.fmt_in(self.cx, f)
    }
}

impl Show for FlowVariable {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let p = || cx.names.function(cx.holder);
        let s = |s| cx.names.statement(cx.holder, s);
        match self.base() {
            Base::Var(v) => write!(f, "{}", cx.names.variable(v)),
            // A special slot prints as S numbers it (`crate::ir::Slot`).
            Base::Param(i) => write!(f, "par_{}@{}", crate::ir::Slot(i), p()),
            Base::Ret(0) => write!(f, "ret@{}", p()),
            Base::Ret(i) => write!(f, "ret{i}@{}", p()),
            Base::Arg(st, i) => write!(f, "⟨{}⟩:arg{}", s(st), crate::ir::Slot(i)),
            Base::ArgRet(st, 0) => write!(f, "⟨{}⟩:res", s(st)),
            Base::ArgRet(st, i) => write!(f, "⟨{}⟩:res{i}", s(st)),
            Base::Global(g) => write!(f, "{}", cx.names.global(g)),
            Base::Site(site) => {
                let (q, y, d) = *site.get();
                let at = AccessPath::with_accessors(y, d);
                let names = cx.names;
                write!(
                    f,
                    "site<{} {}>",
                    names.function(q),
                    at.show(Cx::new(names, q))
                )
            }
        }
    }
}

/// One step of an access path's suffix, in S's notation.
pub(crate) fn fmt_segment(a: &PathSegment, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match a {
        // `.f`
        PathSegment::Field(fld) => write!(f, ".{fld}"),
        // `[c]`
        PathSegment::Index(c) => write!(f, "[{c}]"),
        // `[π]`: an index the analysis cannot decide under the current context.
        PathSegment::IndexUnknown => write!(f, "[π]"),
        // `.[k]`: address arithmetic by the constant `k` (ctadl's S1). Not an
        // `lv[c]` key: no equation relates it to an index.
        PathSegment::Offset(Offset(k)) => write!(f, ".[{k}]"),
        // `.deref`: the step from an address to the memory there.
        PathSegment::Deref => write!(f, ".deref"),
        // `.#value`: what a variable's value was computed from.
        PathSegment::Value => write!(f, ".#value"),
    }
}

impl Show for Path {
    fn fmt_in(&self, _: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.iter().try_for_each(|a| fmt_segment(a, f))
    }
}

impl Show for AccessPath {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.base.fmt_in(cx, f)?;
        self.accessors.fmt_in(cx, f)
    }
}

/// T's notation for the root and the path, which needs no names.
impl fmt::Debug for AccessPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.base, self.accessors)
    }
}

/// An element of a points-to set: what the right-hand side of a constraint
/// contributes to `pt(ω)`.
///
/// The `Path` case is what makes the whole scheme work. A compositional
/// summary is computed without a caller, so `pt(ω)` genuinely may contain
/// *symbolic* paths — "whatever the caller passes as `par_1@p`" — and the
/// analysis must never drop them. A critical statement is *adequately*
/// decided in its holder exactly when its deciding operand holds no `Path`
/// rooted at something still visible outside the holder.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PtVal {
    /// `ω ⊇ ω′`: an as-yet-unknown value, named by the path it will come from.
    Path(AccessPath),
    /// `ω ⊇ {l}`: the object allocated at site `l`.
    Tag(CallTargetObject),
    /// `ω ⊇ {c}`: the constant `c`.
    Const(Str),
}

impl PtVal {
    /// True for [`PtVal::Path`] — a value the caller may still change.
    pub fn is_path(&self) -> bool {
        matches!(self, PtVal::Path(_))
    }

    /// The constraint `sup ⊇ self`.
    pub fn constrain(&self, sup: AccessPath) -> Constraint {
        match *self {
            PtVal::Path(sub) => Constraint::Path { sup, sub },
            PtVal::Tag(sub) => Constraint::Tag { sup, sub },
            PtVal::Const(sub) => Constraint::Const { sup, sub },
        }
    }
}

impl Show for PtVal {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PtVal::Path(w) => w.fmt_in(cx, f),
            PtVal::Tag(l) => write!(f, "{{{}}}", cx.names.object(*l)),
            PtVal::Const(c) => write!(f, "{{{c}}}"),
        }
    }
}

impl fmt::Debug for PtVal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PtVal::Path(w) => write!(f, "{w:?}"),
            PtVal::Tag(l) => write!(f, "{{{l}}}"),
            PtVal::Const(c) => write!(f, "{{{c}}}"),
        }
    }
}

/// One set constraint of an abstract state.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Constraint {
    /// `ω ⊇ ω′`: everything `ω′` may point to, `ω` may point to.
    Path { sup: AccessPath, sub: AccessPath },
    /// `ω ⊇ {l}`: `ω` may point to the object allocated at site `l`.
    Tag {
        sup: AccessPath,
        sub: CallTargetObject,
    },
    /// `ω ⊇ {c}`: `ω` may hold the constant `c`.
    Const { sup: AccessPath, sub: Str },
}

impl Constraint {
    /// The access paths this constraint mentions, left-hand side first.
    pub fn paths(&self) -> impl Iterator<Item = &AccessPath> {
        let (lhs, rhs) = match self {
            Constraint::Path { sup, sub } => (sup, Some(sub)),
            Constraint::Tag { sup, .. } | Constraint::Const { sup, .. } => (sup, None),
        };
        std::iter::once(lhs).chain(rhs)
    }

    /// The constraint's sides as a destination and a value.
    fn sides(&self) -> (AccessPath, PtVal) {
        match *self {
            Constraint::Path { sup, sub } => (sup, PtVal::Path(sub)),
            Constraint::Tag { sup, sub } => (sup, PtVal::Tag(sub)),
            Constraint::Const { sup, sub } => (sup, PtVal::Const(sub)),
        }
    }
}

impl Show for Constraint {
    fn fmt_in(&self, cx: Cx<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (sup, sub) = self.sides();
        write!(f, "{} ⊇ {}", sup.show(cx), sub.show(cx))
    }
}

impl fmt::Debug for Constraint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (sup, sub) = self.sides();
        write!(f, "{sup:?} ⊇ {sub:?}")
    }
}

/// An abstract summary `c : a ↦ a ∪ a_n`, represented by the new constraints
/// `a_n` the procedure contributes.
pub type Summary = BTreeSet<Constraint>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    use ctadl_index::facts::CallTargetObjectKind;

    /// Test names: each name gets the next id.
    #[derive(Default)]
    struct Table {
        functions: RefCell<Vec<String>>,
        statements: RefCell<Vec<String>>,
    }

    fn id_of(names: &RefCell<Vec<String>>, name: &str) -> usize {
        let mut names = names.borrow_mut();
        names.iter().position(|n| n == name).unwrap_or_else(|| {
            names.push(name.to_string());
            names.len() - 1
        })
    }

    impl Table {
        fn f(&self, name: &str) -> FunctionId {
            FunctionId::new(id_of(&self.functions, name) as u32)
        }

        fn s(&self, name: &str) -> InsnId {
            InsnId::new(id_of(&self.statements, name) as u64)
        }

        fn cx(&self, holder: &str) -> Cx<'_> {
            Cx::new(self, self.f(holder))
        }
    }

    impl Names for Table {
        fn function(&self, f: FunctionId) -> Cow<'_, str> {
            Cow::Owned(self.functions.borrow()[f.id as usize].clone())
        }

        fn statement(&self, _: FunctionId, s: InsnId) -> Cow<'_, str> {
            Cow::Owned(self.statements.borrow()[s.id as usize].clone())
        }

        fn object(&self, t: CallTargetObject) -> Cow<'_, str> {
            match t.kind() {
                CallTargetObjectKind::Symbol(l) => Cow::Owned(l.to_string()),
                _ => Cow::Owned(t.to_string()),
            }
        }
    }

    fn alloc(l: &str) -> CallTargetObject {
        CallTargetObjectKind::Symbol(l.into()).into()
    }

    // `crate::figure5`'s getP: `return map[key]` where map is par_1 and key is
    // par_2. Under the context that pins key to "cur" the result is
    // par_1@getP["cur"]; with no context the index is undecidable, π.
    #[test]
    fn display_notation() {
        let n = Table::default();
        let cx = n.cx("getP");
        let map = AccessPath::param(1);
        assert_eq!(
            map.index(r#""cur""#).show(cx).to_string(),
            r#"par_1@getP["cur"]"#
        );
        assert_eq!(map.index_unknown().show(cx).to_string(), "par_1@getP[π]");
        assert_eq!(
            AccessPath::ret().field("g").show(cx).to_string(),
            "ret@getP.g"
        );
        assert_eq!(AccessPath::var("tv").show(cx).to_string(), "tv");

        let c = Constraint::Path {
            sup: AccessPath::ret(),
            sub: AccessPath::param(1),
        };
        assert_eq!(
            c.show(n.cx("FacadeImpl.id")).to_string(),
            "ret@FacadeImpl.id ⊇ par_1@FacadeImpl.id"
        );
    }

    #[test]
    fn extending_a_path_leaves_the_original_untouched() {
        let map = AccessPath::param(1);
        let cur = map.index(r#""cur""#);
        assert!(map.is_base());
        assert!(!cur.is_base());
        assert_eq!(map.base, cur.base);
    }

    #[test]
    fn a_placeholder_prints_its_statement() {
        let n = Table::default();
        let cx = n.cx("p");
        let s = n.s("L25");
        assert_eq!(AccessPath::arg(s, 0).show(cx).to_string(), "⟨L25⟩:arg0");
        assert_eq!(AccessPath::arg_ret(s).show(cx).to_string(), "⟨L25⟩:res");
        // σ at any call: a callee's formals and return land on the call's
        // per-argument vertices.
        assert_eq!(
            Base::Param(1).pack().at_call(s),
            Some(Base::Arg(s, 1).pack())
        );
        assert_eq!(
            Base::Ret(0).pack().at_call(s),
            Some(Base::ArgRet(s, 0).pack())
        );
        assert_eq!(Base::Var("x".into()).pack().at_call(s), None);
    }

    #[test]
    fn rebasing_keeps_the_suffix_and_stripping_recovers_it() {
        let n = Table::default();
        let callee = AccessPath::param(1).index(r#""cur""#);
        let sigma = callee.rebase(Base::Var("map@caller".into()).pack());
        assert_eq!(
            sigma.show(n.cx("caller")).to_string(),
            r#"map@caller["cur"]"#
        );

        let root = AccessPath::var("map@caller");
        assert_eq!(sigma.strip_prefix(&root).unwrap().len(), 1);
        assert_eq!(root.strip_prefix(&sigma), None);
        assert_eq!(sigma.strip_prefix(&callee), None); // different roots
        assert_eq!(root.extend(sigma.strip_prefix(&root).unwrap()), Some(sigma));
    }

    #[test]
    fn only_published_roots_are_symbolic_values() {
        let n = Table::default();
        let s = n.s("L25");
        let (foo, bar) = (n.f("foo"), n.f("bar"));
        assert!(!Base::Var("tv".into()).pack().is_symbolic_value());
        assert!(Base::Param(1).pack().is_symbolic_value());
        assert!(Base::Ret(0).pack().is_symbolic_value());
        assert!(!Base::Arg(s, 0).pack().is_symbolic_value());
        assert!(!Base::ArgRet(s, 0).pack().is_symbolic_value());
        assert!(!Base::Var("tv".into()).pack().is_placeholder());
        assert!(!Base::Param(1).pack().is_placeholder());
        assert!(!Base::Ret(0).pack().is_placeholder());
        assert!(Base::Arg(s, 0).pack().is_placeholder());
        assert!(Base::ArgRet(s, 0).pack().is_placeholder());
        assert_eq!(Base::ArgRet(s, 0).pack().call_stmt(), Some(s));
        assert_eq!(Base::Ret(0).pack().call_stmt(), None);
        // `par_1@foo` is the parameter of `foo`, the row that holds it.
        assert!(Base::Param(1).pack().is_param_of(foo, foo));
        assert!(!Base::Param(1).pack().is_param_of(foo, bar));
    }

    // A procedure has several return slots; in dex slot 0 is the value and
    // slot 1 the thrown exception. Slot 0 keeps the old names and rendering,
    // so `ret`/`arg_ret` are its shorthand; slot `i > 0` renders with its
    // index after `ret` and `res`.
    #[test]
    fn a_return_slot_prints_its_index_unless_it_is_slot_zero() {
        let n = Table::default();
        let cx = n.cx("p");
        let s = n.s("L25");
        assert_eq!(AccessPath::ret(), AccessPath::ret_slot(0));
        assert_eq!(
            AccessPath::ret_slot(1),
            AccessPath::new(Base::Ret(1).pack())
        );
        assert_eq!(AccessPath::arg_ret(s), AccessPath::arg_ret_slot(s, 0));
        assert_eq!(
            AccessPath::arg_ret_slot(s, 1),
            AccessPath::new(Base::ArgRet(s, 1).pack())
        );

        assert_eq!(AccessPath::ret_slot(0).show(cx).to_string(), "ret@p");
        assert_eq!(AccessPath::ret_slot(1).show(cx).to_string(), "ret1@p");
        assert_eq!(
            AccessPath::ret_slot(1).field("f").show(cx).to_string(),
            "ret1@p.f"
        );
        assert_eq!(AccessPath::ret_slot(2).show(cx).to_string(), "ret2@p");
        assert_eq!(
            AccessPath::arg_ret_slot(s, 0).show(cx).to_string(),
            "⟨L25⟩:res"
        );
        assert_eq!(
            AccessPath::arg_ret_slot(s, 1).show(cx).to_string(),
            "⟨L25⟩:res1"
        );
        assert_eq!(
            AccessPath::arg_ret_slot(s, 1)
                .field("f")
                .show(cx)
                .to_string(),
            "⟨L25⟩:res1.f"
        );
        let c = Constraint::Path {
            sup: AccessPath::ret_slot(1),
            sub: AccessPath::param(0),
        };
        assert_eq!(c.show(cx).to_string(), "ret1@p ⊇ par_0@p");
    }

    // σ keeps the slot: a callee's `ret{i}` lands on the call's `res{i}`,
    // never on another slot's vertex.
    #[test]
    fn at_call_maps_each_return_slot_to_its_own_result_vertex() {
        let n = Table::default();
        let s = n.s("L25");
        assert_eq!(
            Base::Ret(1).pack().at_call(s),
            Some(Base::ArgRet(s, 1).pack())
        );
        assert_ne!(
            Base::Ret(1).pack().at_call(s),
            Some(Base::ArgRet(s, 0).pack())
        );
        assert_eq!(
            Base::Ret(0).pack().at_call(s),
            Some(Base::ArgRet(s, 0).pack())
        );
        assert_ne!(Base::Ret(0).pack(), Base::Ret(1).pack());
        assert_ne!(Base::ArgRet(s, 0).pack(), Base::ArgRet(s, 1).pack());
    }

    // Every return slot is a published, symbolic root, and every result slot
    // of a call is a placeholder vertex of that call.
    #[test]
    fn every_return_slot_is_a_symbolic_value_and_every_result_slot_a_placeholder() {
        let n = Table::default();
        let s = n.s("L25");
        let foo = n.f("foo");
        let ret1 = Base::Ret(1).pack();
        let res1 = Base::ArgRet(s, 1).pack();
        assert!(ret1.is_symbolic_value());
        assert!(!ret1.is_placeholder());
        assert!(!ret1.is_global());
        assert_eq!(ret1.call_stmt(), None);
        assert!(!ret1.is_param_of(foo, foo));
        assert!(!res1.is_symbolic_value());
        assert!(res1.is_placeholder());
        assert_eq!(res1.call_stmt(), Some(s));
        assert_eq!(res1.at_call(n.s("L26")), None);
    }

    // A static field is its own root, `$C.f`, not class `$C` with a path. It
    // is a published, symbolic value like `par_i@p`, never a per-call vertex,
    // and the renaming at a call leaves it as it is: a callee's fact about
    // `$C.f` is the caller's fact about the same global.
    #[test]
    fn a_global_is_a_symbolic_value_not_a_placeholder() {
        let n = Table::default();
        let cx = n.cx("p");
        let c = n.f("C");
        let g = Base::Global(GlobalId::new("C.f")).pack();
        assert_eq!(g.show(cx).to_string(), "$C.f");
        assert_eq!(
            AccessPath::global(GlobalId::new("C.f"))
                .field("g")
                .show(cx)
                .to_string(),
            "$C.f.g"
        );
        assert!(g.is_symbolic_value());
        assert!(!g.is_placeholder());
        assert_eq!(g.call_stmt(), None);
        assert!(!g.is_param_of(c, c));
        let s = n.s("L25");
        assert_eq!(g.at_call(s), Some(g));
    }

    #[test]
    fn a_pt_value_renders_as_the_constraint_it_stands_for() {
        let n = Table::default();
        let ret = AccessPath::ret();
        assert_eq!(
            PtVal::Tag(alloc("l14"))
                .constrain(ret)
                .show(n.cx("Z.poly"))
                .to_string(),
            "ret@Z.poly ⊇ {l14}"
        );
        assert_eq!(
            PtVal::Path(AccessPath::param(1))
                .constrain(AccessPath::ret())
                .show(n.cx("Y.poly"))
                .to_string(),
            "ret@Y.poly ⊇ par_1@Y.poly"
        );
        assert!(PtVal::Path(ret).is_path());
        assert!(!PtVal::Const("0".into()).is_path());
    }

    #[test]
    fn a_constraint_yields_its_paths_lhs_first() {
        let l = AccessPath::ret();
        let r = AccessPath::param(1);
        let subset = Constraint::Path { sup: l, sub: r };
        assert_eq!(subset.paths().collect::<Vec<_>>(), vec![&l, &r]);
        let alloc = Constraint::Tag {
            sup: l,
            sub: alloc("l14"),
        };
        assert_eq!(alloc.paths().collect::<Vec<_>>(), vec![&l]);
    }
}

/// Tests of the prefix helpers on T's `Path`, which S's own tests do not cover.
#[cfg(test)]
mod helper_tests {
    use super::*;

    fn ap(path: &str) -> AccessPath {
        AccessPath::with_accessors(Base::Var("x".into()).pack(), Path::parse(path).unwrap())
    }

    fn keys(it: impl Iterator<Item = (AccessPath, Path)>) -> Vec<(String, String)> {
        it.map(|(k, r)| (k.accessors.to_string(), r.to_string()))
            .collect()
    }

    #[test]
    fn proper_prefixes_are_s_strict_splits_for_members_and_not() {
        let w = ap(".f.g.h");
        let want = vec![
            ("".to_string(), ".f.g.h".to_string()),
            (".f".to_string(), ".g.h".to_string()),
            (".f.g".to_string(), ".h".to_string()),
        ];
        let members = PathSet::from_paths([w.accessors]);
        assert_eq!(keys(w.proper_prefixes(&members)), want);
        // Not a member: the keys are looked up, and `.f`, `.f.g` were interned by `from_paths`.
        let empty = PathSet::from_paths([]);
        assert_eq!(keys(w.proper_prefixes(&empty)), want);
        // A key never interned is skipped.
        let fresh = ap(".p4_fresh_a.p4_fresh_b");
        assert_eq!(
            keys(fresh.proper_prefixes(&empty)),
            vec![("".to_string(), ".p4_fresh_a.p4_fresh_b".to_string())]
        );
        assert_eq!(keys(ap("").proper_prefixes(&empty)), vec![]);
    }

    #[test]
    fn offset_prefixes_and_split_last_offset() {
        let w = ap(".f.[8].g.#value");
        let ps = PathSet::from_paths([w.accessors, ap(".f.[8]").accessors]);
        let ks: Vec<String> = w
            .offset_prefixes(&ps)
            .map(|k| k.accessors.to_string())
            .collect();
        assert_eq!(ks, vec![".f", ".f.[8].g"]);
        let none = PathSet::from_paths([]);
        let ks: Vec<String> = w
            .offset_prefixes(&none)
            .map(|k| k.accessors.to_string())
            .collect();
        assert_eq!(ks, vec![".f", ".f.[8].g"]);
        assert_eq!(ap(".f.g").offset_prefixes(&ps).count(), 0);

        let src = ap(".f.[8]");
        for set in [&ps, &none] {
            let (k, m) = src.split_last_offset(set).unwrap();
            assert_eq!((k.accessors.to_string(), m), (".f".to_string(), 8));
            assert_eq!(ap(".f.g").split_last_offset(set), None);
            assert_eq!(ap("").split_last_offset(set), None);
        }
    }

    #[test]
    fn adjusted_rest_is_match_prefix_split_of_k_m() {
        let k = ap(".f");
        let adj = |w: &str, m| ap(w).adjusted_rest(&k, m).map(|(a, r)| (a, r.to_string()));
        assert_eq!(adj(".f.[12].g", 8), Some((Some(4), ".g".to_string())));
        assert_eq!(adj(".f.[8].g", 8), None);
        assert_eq!(adj(".f.#value", 8), Some((None, ".#value".to_string())));
        assert_eq!(adj(".f.g", 8), None);
        assert_eq!(adj(".h.[12]", 8), None);
    }

    #[test]
    fn extend_normalizes_the_junction_by_lookup() {
        let ext = |p: &str, r: &str| {
            ap(p)
                .extend(Path::parse(r).unwrap())
                .map(|w| w.accessors.to_string())
        };
        // Intern the expected results first.
        for p in [".f.[12].g", ".f.g", ".f.#value", ".f"] {
            Path::parse(p).unwrap();
        }
        assert_eq!(ext(".f.[8]", ".[4].g").as_deref(), Some(".f.[12].g"));
        assert_eq!(ext(".f.[8]", ".[-8].g").as_deref(), Some(".f.g"));
        assert_eq!(ext(".f.[8]", ".#value").as_deref(), Some(".f.#value"));
        assert_eq!(ext(".f.#value", ".[4]").as_deref(), Some(".f.#value"));
        assert_eq!(ext(".f", "").as_deref(), Some(".f"));
        assert_eq!(ext(".f", ".p4_never_interned_g"), None);
    }

    #[test]
    fn an_index_after_value_is_void() {
        assert_eq!(ap(".#value.[\"c\"]").kind(), PathKind::Void);
        assert_eq!(ap(".#value.[π]").kind(), PathKind::Void);
        assert_eq!(ap(".#value.f").kind(), PathKind::Void);
        assert_eq!(ap(".#value").kind(), PathKind::Location);
        assert_eq!(ap(".f.[8]").kind(), PathKind::Address);
        assert_eq!(ap(".f.[\"c\"]").kind(), PathKind::Location);
    }
}
