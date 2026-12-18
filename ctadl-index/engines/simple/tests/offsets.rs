//! ctadl's address model in the analysis's access paths: offsets `.[k]`,
//! `.deref` and `.#value`. The path type and input validation: the normal form (S2 of
//! `docs/ir.md`), classification (S3), display, the prefix matcher
//! (`match_prefix_split`), the path set's rejection of void suffixes and the
//! rejection of address destinations (S5).

mod common;

use common::B;
use ctadl_index_simple::access_path::{AccessPath, Base, PathKind, Show};
use ctadl_index_simple::analysis::{HybridAnalysis, run_hybrid};
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names::{cx, proc_, stmt};
use ctadl_index_simple::path_set::{PathCheck, PathSet};
use ctadl_ir::cir::{Offset, PathSegment};

fn f(name: &str) -> PathSegment {
    PathSegment::Field(name.into())
}

fn o(k: i64) -> PathSegment {
    PathSegment::Offset(Offset(k))
}

fn idx(c: &str) -> PathSegment {
    PathSegment::Index(c.into())
}

const DEREF: PathSegment = PathSegment::Deref;
const VALUE: PathSegment = PathSegment::Value;

/// `x.accessors`, through the normalizing constructor.
fn x(accessors: &[PathSegment]) -> AccessPath {
    AccessPath::with_accessors(Base::Var("x".into()).pack(), path(accessors))
}

/// `x.accessors` exactly as given, bypassing every constructor. A [`Path`]
/// is in normal form however it is built, so the accessors are their normal
/// form.
fn raw(accessors: &[PathSegment]) -> AccessPath {
    AccessPath {
        base: Base::Var("x".into()).pack(),
        accessors: path(accessors),
    }
}

fn path(accessors: &[PathSegment]) -> Path {
    Path::from_accesses(accessors.iter().cloned())
}

/// The segments of the [`Path`] built from `accessors`: its normal form.
fn normalize(accessors: &[PathSegment]) -> Vec<PathSegment> {
    path(accessors).segments()
}

/// A [`Path`]'s segments, in order.
trait Segments {
    fn segments(&self) -> Vec<PathSegment>;
}

impl Segments for Path {
    fn segments(&self) -> Vec<PathSegment> {
        self.iter().cloned().collect()
    }
}

/// [`AccessPath::extend`] by `rest`'s accessors. `extend` finds the path by
/// lookup and never interns, so the normal form of the whole path is interned
/// first, for it to find.
trait Ext {
    fn ext(&self, rest: &[PathSegment]) -> AccessPath;
}

impl Ext for AccessPath {
    fn ext(&self, rest: &[PathSegment]) -> AccessPath {
        Path::from_accesses(self.accessors.iter().cloned().chain(rest.iter().cloned()));
        self.extend(path(rest)).expect("the extension is interned")
    }
}

/// ctadl's `match_prefix_split` on the paths built from `p` and `prefix`,
/// the rest as its segments.
fn match_prefix_split(
    p: &[PathSegment],
    prefix: &[PathSegment],
) -> Option<(Option<i64>, Vec<PathSegment>)> {
    ctadl_index::facts::match_prefix_split(&path(p), &path(prefix))
        .map(|(adjust, rest)| (adjust, rest.segments()))
}

// =========================================================================
// S2: the normal form
// =========================================================================

#[test]
fn offsets_add() {
    assert_eq!(normalize(&[o(4), o(8)]), [o(12)]);
    assert_eq!(normalize(&[f("a"), o(4), o(8), o(-2)]), [f("a"), o(10)]);
    assert_eq!(normalize(&[o(4), o(8), DEREF]), [o(12), DEREF]);
}

#[test]
fn a_zero_offset_vanishes() {
    assert_eq!(normalize(&[o(0)]), []);
    assert_eq!(normalize(&[f("a"), o(0)]), [f("a")]);
    assert_eq!(normalize(&[o(0), f("a")]), [f("a")]);
    assert_eq!(normalize(&[DEREF, o(0), DEREF]), [DEREF, DEREF]);
}

#[test]
fn offsets_that_sum_to_zero_vanish() {
    assert_eq!(normalize(&[o(4), o(-4)]), []);
    assert_eq!(normalize(&[f("a"), o(4), o(-4), f("b")]), [f("a"), f("b")]);
    assert_eq!(normalize(&[o(4), o(4), o(-8), DEREF]), [DEREF]);
}

#[test]
fn value_absorbs_itself() {
    assert_eq!(normalize(&[VALUE, VALUE]), [VALUE]);
    assert_eq!(normalize(&[f("a"), VALUE, VALUE, VALUE]), [f("a"), VALUE]);
}

#[test]
fn value_absorbs_an_offset_before_it() {
    assert_eq!(normalize(&[o(4), VALUE]), [VALUE]);
    assert_eq!(normalize(&[f("a"), o(4), o(8), VALUE]), [f("a"), VALUE]);
}

#[test]
fn value_absorbs_an_offset_after_it() {
    assert_eq!(normalize(&[VALUE, o(4)]), [VALUE]);
    assert_eq!(normalize(&[VALUE, o(-4), o(8)]), [VALUE]);
    assert_eq!(normalize(&[f("a"), VALUE, o(4)]), [f("a"), VALUE]);
}

#[test]
fn value_absorbs_offsets_and_values_on_both_sides_at_once() {
    assert_eq!(normalize(&[o(4), VALUE, o(8), VALUE, o(-2)]), [VALUE]);
    assert_eq!(normalize(&[DEREF, o(4), VALUE, o(8)]), [DEREF, VALUE]);
}

// Fields and `deref` obey no equations: they neither vanish, commute nor
// absorb, and they stop offsets from adding across them.
#[test]
fn fields_and_deref_obey_no_equations() {
    assert_eq!(normalize(&[f("a"), f("b")]), [f("a"), f("b")]);
    assert_ne!(normalize(&[f("a"), f("b")]), normalize(&[f("b"), f("a")]));
    assert_eq!(normalize(&[DEREF, DEREF]), [DEREF, DEREF]);
    assert_eq!(normalize(&[o(4), f("a"), o(4)]), [o(4), f("a"), o(4)]);
    assert_eq!(normalize(&[o(4), DEREF, o(-4)]), [o(4), DEREF, o(-4)]);
    // `#value` does not absorb a field or a `deref` after it: that is void,
    // and stays representable.
    assert_eq!(normalize(&[VALUE, f("a")]), [VALUE, f("a")]);
    assert_eq!(normalize(&[VALUE, DEREF]), [VALUE, DEREF]);
    // Nor anything before it but offsets and `#value`.
    assert_eq!(normalize(&[f("a"), VALUE]), [f("a"), VALUE]);
    assert_eq!(normalize(&[DEREF, VALUE]), [DEREF, VALUE]);
}

#[test]
fn a_normal_path_is_its_own_normal_form() {
    for p in [
        vec![],
        vec![f("a"), o(8), DEREF, f("b")],
        vec![o(-8)],
        vec![DEREF, VALUE],
        vec![VALUE, f("a"), o(4)],
        vec![idx("0"), idx("0")],
        vec![PathSegment::IndexUnknown],
    ] {
        assert_eq!(normalize(&p), p, "{p:?}");
        assert_eq!(normalize(&normalize(&p)), normalize(&p));
    }
}

// `[c]` is an `lv[c]` key, not arithmetic: S2 leaves it alone, and
// `Index("0")` is not the offset `[0]`.
#[test]
fn a_constant_index_is_not_an_offset() {
    assert_eq!(normalize(&[idx("0")]), [idx("0")]);
    assert_eq!(normalize(&[idx("4"), o(4)]), [idx("4"), o(4)]);
    assert_eq!(normalize(&[o(4), idx("4"), o(-4)]), [o(4), idx("4"), o(-4)]);
    assert_eq!(normalize(&[idx("4"), VALUE]), [idx("4"), VALUE]);
    assert_ne!(idx("0"), o(0));
    assert_eq!(x(&[idx("0")]), AccessPath::var("x").index("0"));
    assert_eq!(
        AccessPath::var("x")
            .index("0")
            .show(cx(proc_("p")))
            .to_string(),
        "x[0]"
    );
    assert_eq!(AccessPath::var("x").index("0").kind(), PathKind::Location);
    assert_eq!(
        AccessPath::var("x").index_unknown().kind(),
        PathKind::Location
    );
}

// =========================================================================
// Every constructor normalizes, including at the junction
// =========================================================================

#[test]
fn extend_normalizes_at_the_junction() {
    assert_eq!(x(&[o(8)]).ext(&[o(4), f("f")]), x(&[o(12), f("f")]));
    assert_eq!(
        x(&[o(8)]).ext(&[o(4), f("f")]).accessors.segments(),
        [o(12), f("f")]
    );
    assert_eq!(
        x(&[f("f"), o(4)]).ext(&[o(-4)]).accessors.segments(),
        [f("f")]
    );
    assert!(x(&[o(4)]).ext(&[o(-4)]).is_base());
    assert_eq!(x(&[VALUE]).ext(&[o(4)]).accessors.segments(), [VALUE]);
    assert_eq!(x(&[o(4)]).ext(&[VALUE]).accessors.segments(), [VALUE]);
    assert_eq!(x(&[VALUE]).ext(&[VALUE]).accessors.segments(), [VALUE]);
    assert_eq!(x(&[f("f")]).ext(&[o(0)]).accessors.segments(), [f("f")]);
}

#[test]
fn extend_normalizes_its_argument() {
    assert_eq!(
        AccessPath::var("x").ext(&[o(4), o(4)]).accessors.segments(),
        [o(8)]
    );
    assert_eq!(
        AccessPath::var("x")
            .ext(&[o(4), VALUE])
            .accessors
            .segments(),
        [VALUE]
    );
}

#[test]
fn extending_onto_a_void_path_does_not_panic() {
    let v = x(&[VALUE]).ext(&[f("f")]);
    assert_eq!(v.accessors.segments(), [VALUE, f("f")]);
    assert_eq!(v.kind(), PathKind::Void);
    let v2 = v.ext(&[DEREF, o(4)]);
    assert_eq!(v2.kind(), PathKind::Void);
}

#[test]
fn with_accessors_normalizes() {
    let b = Base::Var("x".into()).pack();
    let p = AccessPath::with_accessors(b, path(&[f("f"), o(4), o(-4)]));
    assert_eq!(p.accessors.segments(), [f("f")]);
    let p = AccessPath::with_accessors(b, path(&[o(4), VALUE, o(8)]));
    assert_eq!(p.accessors.segments(), [VALUE]);
}

#[test]
fn rebase_normalizes() {
    let p = raw(&[o(4), o(4), DEREF]).rebase(Base::Var("y".into()).pack());
    assert_eq!(p.base, Base::Var("y".into()).pack());
    assert_eq!(p.accessors.segments(), [o(8), DEREF]);
    let p = raw(&[o(4), o(-4)]).rebase(Base::Param(1).pack());
    assert!(p.is_base());
}

// =========================================================================
// S3: classification
// =========================================================================

#[test]
fn a_path_ending_in_an_offset_is_an_address() {
    assert_eq!(x(&[o(4)]).kind(), PathKind::Address);
    assert_eq!(x(&[o(-4)]).kind(), PathKind::Address);
    assert_eq!(x(&[f("f"), o(4)]).kind(), PathKind::Address);
    assert_eq!(x(&[DEREF, o(16)]).kind(), PathKind::Address);
    assert!(x(&[o(4)]).is_address());
    assert!(!x(&[o(4)]).is_void());
}

#[test]
fn a_path_ending_in_a_field_deref_or_value_is_a_location() {
    assert_eq!(AccessPath::var("x").kind(), PathKind::Location);
    assert_eq!(x(&[f("f")]).kind(), PathKind::Location);
    assert_eq!(x(&[o(4), DEREF]).kind(), PathKind::Location);
    assert_eq!(x(&[o(4), f("f")]).kind(), PathKind::Location);
    assert_eq!(x(&[VALUE]).kind(), PathKind::Location);
    assert_eq!(x(&[f("f"), VALUE]).kind(), PathKind::Location);
    assert!(!x(&[o(4), DEREF]).is_address());
    assert!(!x(&[o(4), DEREF]).is_void());
}

// An offset after `#value` is absorbed, so `x.#value.[4]` is `x.#value`, a
// location, not an address.
#[test]
fn an_offset_after_value_normalizes_away_leaving_a_location() {
    let p = x(&[VALUE, o(4)]);
    assert_eq!(p.accessors.segments(), [VALUE]);
    assert_eq!(p.kind(), PathKind::Location);
}

#[test]
fn a_field_or_deref_after_value_is_void() {
    assert_eq!(x(&[VALUE, f("f")]).kind(), PathKind::Void);
    assert_eq!(x(&[VALUE, DEREF]).kind(), PathKind::Void);
    assert_eq!(x(&[f("g"), VALUE, f("f")]).kind(), PathKind::Void);
    assert!(x(&[VALUE, f("f")]).is_void());
    assert!(!x(&[VALUE, f("f")]).is_address());
}

// An index is a memory access, like a field: after `#value` it is void.
#[test]
fn an_index_after_value_is_void() {
    assert_eq!(x(&[VALUE, idx("0")]).kind(), PathKind::Void);
    assert_eq!(
        x(&[VALUE, PathSegment::IndexUnknown]).kind(),
        PathKind::Void
    );
    assert_eq!(x(&[f("g"), VALUE, idx("c"), o(4)]).kind(), PathKind::Void);
}

// Void is checked before address: `x.#value.f.[4]` ends in an offset but is
// void.
#[test]
fn void_is_checked_before_address() {
    let p = x(&[VALUE, f("f"), o(4)]);
    assert_eq!(p.accessors.segments(), [VALUE, f("f"), o(4)]);
    assert_eq!(p.kind(), PathKind::Void);
    assert!(!p.is_address());
}

// =========================================================================
// Display
// =========================================================================

#[test]
fn display_forms() {
    assert_eq!(path(&[o(8)]).show(cx(proc_("p"))).to_string(), ".[8]");
    assert_eq!(path(&[o(-8)]).show(cx(proc_("p"))).to_string(), ".[-8]");
    assert_eq!(path(&[DEREF]).show(cx(proc_("p"))).to_string(), ".deref");
    assert_eq!(path(&[VALUE]).show(cx(proc_("p"))).to_string(), ".#value");
    assert_eq!(path(&[f("f")]).show(cx(proc_("p"))).to_string(), ".f");
    assert_eq!(path(&[idx("0")]).show(cx(proc_("p"))).to_string(), "[0]");
    assert_eq!(
        x(&[f("f"), o(8), DEREF, o(-4)])
            .show(cx(proc_("p")))
            .to_string(),
        "x.f.[8].deref.[-4]"
    );
    assert_eq!(x(&[VALUE]).show(cx(proc_("p"))).to_string(), "x.#value");
    assert_eq!(
        AccessPath::param(0)
            .ext(&[o(12), DEREF])
            .show(cx(proc_("p")))
            .to_string(),
        "par_0@p.[12].deref"
    );
}

// =========================================================================
// ctadl's match_prefix_split (ctadl-index/src/facts.rs:2140)
// =========================================================================

#[test]
fn an_empty_prefix_matches_the_whole_path() {
    assert_eq!(match_prefix_split(&[], &[]), Some((None, vec![])));
    let p = [f("a"), o(4)];
    assert_eq!(match_prefix_split(&p, &[]), Some((None, p.to_vec())));
}

#[test]
fn an_exact_last_component_is_consumed() {
    let p = [f("a"), f("b"), f("c")];
    assert_eq!(
        match_prefix_split(&p, &[f("a")]),
        Some((None, p[1..].to_vec()))
    );
    assert_eq!(
        match_prefix_split(&p, &[f("a"), f("b")]),
        Some((None, p[2..].to_vec()))
    );
    assert_eq!(match_prefix_split(&p, &p), Some((None, vec![])));
    let p = [DEREF, f("a")];
    assert_eq!(
        match_prefix_split(&p, &[DEREF]),
        Some((None, p[1..].to_vec()))
    );
    let p = [VALUE];
    assert_eq!(match_prefix_split(&p, &[VALUE]), Some((None, vec![])));
    let p = [idx("0"), f("a")];
    assert_eq!(
        match_prefix_split(&p, &[idx("0")]),
        Some((None, p[1..].to_vec()))
    );
}

// T: "An exact offset match (an == pn) is handled by the branch below, which
// consumes the component: emitting a leading `Offset(0)` here instead would
// make the substitution non-injective". So an equal offset gives `None`, never
// `Some(0)`.
#[test]
fn an_exact_offset_match_gives_no_adjustment_not_zero() {
    let p = [f("x"), o(2), f("f")];
    assert_eq!(
        match_prefix_split(&p, &[f("x"), o(2)]),
        Some((None, p[2..].to_vec()))
    );
    let p = [o(8)];
    assert_eq!(match_prefix_split(&p, &[o(8)]), Some((None, vec![])));
}

// `match_prefix_split`'s doc example (ctadl-index/src/facts.rs:2094): path
// `.x.[2]`, prefix `.x.[1]`, suffix `.[1]`.
#[test]
fn a_last_offset_matches_another_offset_with_an_adjustment() {
    let p = [f("x"), o(2)];
    assert_eq!(
        match_prefix_split(&p, &[f("x"), o(1)]),
        Some((Some(1), vec![]))
    );
    let p = [o(12), DEREF];
    assert_eq!(
        match_prefix_split(&p, &[o(8)]),
        Some((Some(4), p[1..].to_vec()))
    );
    // The adjustment may be negative.
    let p = [f("f"), o(4), DEREF, f("g")];
    assert_eq!(
        match_prefix_split(&p, &[f("f"), o(12)]),
        Some((Some(-8), p[2..].to_vec()))
    );
}

// T: "`[m].#value = #value`: an offset prefix is absorbed by a `#value` in the
// path, and the suffix keeps the `#value`."
#[test]
fn a_last_offset_is_absorbed_by_value_and_the_rest_keeps_it() {
    let p = [VALUE];
    assert_eq!(match_prefix_split(&p, &[o(4)]), Some((None, p.to_vec())));
    let p = [f("a"), VALUE];
    assert_eq!(
        match_prefix_split(&p, &[f("a"), o(-8)]),
        Some((None, p[1..].to_vec()))
    );
}

#[test]
fn every_prefix_component_but_the_last_must_match_exactly() {
    // A non-last offset is never adjusted.
    let p = [o(8), f("f")];
    assert_eq!(match_prefix_split(&p, &[o(4), f("f")]), None);
    // A non-last offset before `#value` cannot occur: `[4].#value` normalizes
    // to `#value`.
    assert_ne!(path(&[o(4), VALUE]).segments(), [o(4), VALUE], "not normal");
    let p = [f("a"), f("b")];
    assert_eq!(match_prefix_split(&p, &[f("b"), f("b")]), None);
}

#[test]
fn an_offset_never_matches_a_field() {
    assert_eq!(match_prefix_split(&[f("a")], &[o(4)]), None);
    assert_eq!(match_prefix_split(&[o(4)], &[f("a")]), None);
    assert_eq!(match_prefix_split(&[DEREF], &[o(4)]), None);
    assert_eq!(match_prefix_split(&[o(4)], &[DEREF]), None);
}

// A constant index is a key: it matches only an equal key, never an offset,
// and has no arithmetic.
#[test]
fn an_index_matches_only_the_same_index() {
    assert_eq!(match_prefix_split(&[idx("1")], &[idx("0")]), None);
    assert_eq!(match_prefix_split(&[o(4)], &[idx("4")]), None);
    assert_eq!(match_prefix_split(&[idx("4")], &[o(4)]), None);
}

#[test]
fn other_mismatches_give_none() {
    // The path is shorter than the prefix.
    assert_eq!(match_prefix_split(&[], &[f("a")]), None);
    assert_eq!(match_prefix_split(&[], &[o(4)]), None);
    assert_eq!(match_prefix_split(&[f("a")], &[f("a"), f("b")]), None);
    assert_eq!(match_prefix_split(&[f("a")], &[f("a"), o(4)]), None);
    // Only an offset prefix is absorbed by `#value`.
    assert_eq!(match_prefix_split(&[VALUE], &[f("a")]), None);
    assert_eq!(match_prefix_split(&[VALUE], &[DEREF]), None);
    // `#value` in the prefix does not absorb an offset in the path.
    assert_eq!(match_prefix_split(&[o(4)], &[VALUE]), None);
    assert_eq!(match_prefix_split(&[f("a")], &[f("b")]), None);
}

#[test]
fn the_access_path_form_requires_the_same_root() {
    let p = x(&[f("a"), o(12), DEREF]);
    assert_eq!(
        p.match_prefix_split(&x(&[f("a"), o(8)])),
        Some((Some(4), path(&[DEREF])))
    );
    assert_eq!(
        p.match_prefix_split(&x(&[f("a")])),
        Some((None, path(&[o(12), DEREF])))
    );
    assert_eq!(
        p.match_prefix_split(&AccessPath::var("x")),
        Some((None, p.accessors))
    );
    let y = AccessPath::var("y").ext(&[f("a")]);
    assert_eq!(p.match_prefix_split(&y), None);
}

// =========================================================================
// PathSet rejects void suffixes
// =========================================================================

#[test]
fn the_path_set_never_admits_a_void_suffix() {
    let ps = PathSet::from_suffixes([
        path(&[VALUE]),
        path(&[VALUE, f("a")]),
        path(&[VALUE, DEREF]),
        path(&[f("b"), VALUE, f("a")]),
        path(&[DEREF, f("a")]),
        path(&[o(8), DEREF]),
    ]);
    assert!(ps.admits(&path(&[VALUE]), None, &Path::EMPTY).is_some());
    assert!(
        ps.admits(&path(&[DEREF, f("a")]), None, &Path::EMPTY)
            .is_some()
    );
    assert!(
        ps.admits(&path(&[o(8), DEREF]), None, &Path::EMPTY)
            .is_some()
    );
    assert!(
        ps.admits(&path(&[VALUE, f("a")]), None, &Path::EMPTY)
            .is_none(),
        "#value.a is void"
    );
    assert!(
        ps.admits(&path(&[VALUE, DEREF]), None, &Path::EMPTY)
            .is_none(),
        "#value.deref is void"
    );
    assert!(
        ps.admits(&path(&[f("b"), VALUE, f("a")]), None, &Path::EMPTY)
            .is_none(),
        ".b.#value.a is void"
    );
    assert!(
        ps.admits_for(
            PathCheck::Store,
            &path(&[VALUE, f("a")]),
            None,
            &Path::EMPTY
        )
        .is_none()
    );
    assert_eq!(ps.rejected(), 4);
}

// =========================================================================
// S5: an address is never an assign destination
//
// The library check is `Program::validate()`, returning `Err` naming the
// offending statement; its message must contain "address". The test builder
// (`B::assign_path`) and the analysis's fact loading
// (`HybridAnalysis::for_program*`) panic with that message.
// =========================================================================

fn one_assign(d: &[PathSegment], src: &[PathSegment]) -> Program {
    let mut prog = Program::default();
    prog.procedure = vec![(proc_("q"),)];
    prog.in_proc = vec![(stmt("A1"), proc_("q"), 0)];
    prog.push_assign(stmt("A1"), "p", path(d), "e", path(src));
    prog
}

#[test]
fn validate_rejects_an_address_destination() {
    for d in [vec![o(8)], vec![f("f"), o(8)], vec![DEREF, o(-4)]] {
        let err = one_assign(&d, &[]).validate().expect_err(&format!("{d:?}"));
        assert!(err.contains("address"), "{err}");
    }
    let mut prog = Program::default();
    prog.push_assign(stmt("G1"), global("C", "f"), path(&[o(8)]), "e", path(&[]));
    assert!(prog.validate().is_err(), "a global's address destination");
}

#[test]
fn validate_accepts_the_rewritten_form_and_other_locations() {
    // `p.[8] = e` rewritten by S5: `p = e.[-8]`. An address source is fine.
    assert_eq!(one_assign(&[], &[o(-8)]).validate(), Ok(()));
    assert_eq!(one_assign(&[o(8), DEREF], &[]).validate(), Ok(()));
    assert_eq!(one_assign(&[VALUE], &[]).validate(), Ok(()));
    assert_eq!(one_assign(&[f("f")], &[o(4)]).validate(), Ok(()));
    // An `lv[c]` key is not an offset.
    assert_eq!(one_assign(&[idx("0")], &[]).validate(), Ok(()));
}

#[test]
#[should_panic(expected = "address")]
fn the_test_builder_rejects_an_address_destination() {
    let mut b = B::default();
    b.proc_("q", &["e"]);
    b.assign_path("A1", "q", "p", path(&[o(8)]), "e", path(&[]));
}

#[test]
fn the_test_builder_accepts_the_rewritten_form() {
    let mut b = B::default();
    b.proc_("q", &["e"]);
    b.assign_path("A1", "q", "p", path(&[]), "e", path(&[o(-8)]));
    b.assign_path("A2", "q", "p", path(&[o(8), DEREF]), "e", path(&[]));
    assert_eq!(b.prog.assign.len(), 2);
}

#[test]
#[should_panic(expected = "address")]
fn the_analysis_rejects_an_address_destination() {
    HybridAnalysis::for_program(&one_assign(&[o(8)], &[]));
}

#[test]
#[should_panic(expected = "address")]
fn the_analysis_with_a_path_set_rejects_an_address_destination() {
    HybridAnalysis::for_program_with_paths(&one_assign(&[f("f"), o(8)], &[]), PathSet::default());
}

#[test]
fn the_analysis_accepts_the_rewritten_form() {
    run_hybrid(&one_assign(&[], &[o(-8)]));
    run_hybrid(&one_assign(&[o(8), DEREF], &[]));
}
