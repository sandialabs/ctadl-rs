//! Deep reads: the rules that summarize reads below a path.
//!
//! A deep read is a variant of a feature ctadl does not support, the `*` access path. A deep
//! summary `n1.p1 <-* n2.p2` of a callee says `n1.p1` gets the labels of every access path
//! extension of `n2.p2`. The simple design has no deep reads; these rules attach them to its
//! relations. A deep read's result is a site root ([`Base::Site`](crate::access_path::Base)),
//! which flows like a parameter inside its procedure, by the analysis's own rules, and is never
//! published. The rules here read `points` where it holds always, and derive the procedure's
//! own deep summaries from where the sites' results land.
//!
//! Every rule has `deep_on` as a clause. It has a row only when the run has a deep summary, so
//! a run without one derives nothing here and pays for none of it.

use ascent::ascent_source;
use ctadl_index::facts::{FlowVariable, IdMap, Path, Root};
use ctadl_index::index_engine::deep_counts::{self, DeepRelations, MapRows};
use ctadl_index::index_engine::profile::IndexProfile;
use ctadl_index::index_engine::site::DeepOn;
use ctadl_index::index_engine::{AssignLikeRow, FunctionSummary, distinct_rows, distinct_seed};

use crate::access_path::{AccessPath, PtVal};
use crate::analysis::HybridAnalysis;

// The deep-read rules, which the analysis includes after its own.
ascent_source! { deep_rules:
    /// `deep_on(on)`: one row, present only when the run has a deep summary. Every rule here
    /// has it as a clause, after the relations that are empty without deep summaries, since
    /// Ascent tests a rule's relations for emptiness only when it has more than a two-clause
    /// join, and without that test an empty join still costs an iteration in every round. The
    /// rules that read all of `points` start from it, so without deep summaries they never
    /// scan it.
    #[ds($crate::small_scan)]
    relation deep_on(ctadl_index::index_engine::site::DeepOn);

    /// `deep_summary(p, a, b)`: `a <-* b` in `p`'s deep summary, `a` gets the labels of every
    /// extension of `b`. Input (the models' deep summaries), and derived below for every
    /// procedure whose deep reads reach its out-roots.
    #[ds($crate::grouped)]
    relation deep_summary(Proc, AccessPath, AccessPath);

    /// `deep_assign(q, y, x)`: a callee's deep summary at a call of `q` whose condition holds
    /// always, `y <-* x` between the call's vertices. Like `edge`, but for deep summaries'
    /// instances. A call that holds only under a condition makes none: deep reads stay
    /// unconditional.
    #[ds($crate::grouped)]
    relation deep_assign(Proc, AccessPath, AccessPath);
    deep_assign(*q, a.rebase(ta), b.rebase(tb)) <--
        deep_summary(p, a, b),
        call_site(q, s, p, rs), if rs.holds_always(),
        deep_on(_),
        if let Some(ta) = a.base.at_call(*s), if let Some(tb) = b.base.at_call(*s);

    // The deep result at `y`, as a value: `y` holds all of it. The analysis's rules carry it
    // wherever it flows, and it is no published root, so it never reaches a summary. Its site
    // is interned by its destination `(f, y)`, so the deep reads into one destination share a
    // site.
    points(*f, *y, PtVal::Path(AccessPath::new(FlowVariable::site(s))), Conds::always()) <--
        deep_assign(f, y, _),
        deep_on(_),
        let s = ctadl_index::facts::DeepResultId::intern(&(*f, y.base, y.accessors));

    // A string crosses a deep site `y.d <-* x.key` only when it is the object read, at `x.key`
    // or `x.key.#value`, not a string held under it: a digest's text rarely equals one of its
    // fields. It lands on `y.d` without a trailing `#value`, so a digest's `ret.#value` is still
    // the string. This is ctadl's former constant-reach rule for deep sites, on `points`'s constants.
    points(*f, *dst, PtVal::Const(*c), Conds::always()) <--
        deep_str_at(f, a, dst),
        points(f, a, ?PtVal::Const(c), cs), if cs.holds_always(),
        deep_on(_);

    /// `deep_str_at(f, a, y.d)`: a deep site `y.d <-* x.key` of `f` reads the strings at the
    /// key `a`, `x.key` or `x.key.#value`, onto `y.d` without a trailing `#value`. Keyed by
    /// `(f, a)` for the string rule.
    #[ds($crate::grouped)]
    relation deep_str_at(Proc, AccessPath, AccessPath);
    deep_str_at(*f, *a, AccessPath::with_accessors(y.base, d2)) <--
        deep_assign(f, y, x),
        root_key(f, x.base, a),
        deep_on(_),
        if let Some(rest) = a.accessors.strip_exact_prefix(&x.accessors),
        if rest.is_empty() || rest.is_value(),
        let d2 = y.accessors.without_trailing_value(),
        path_set(ps),
        if d2.is_empty() || ps.contains(&d2);

    // What a deep site `y <-* x.key` reads: the values under `x.key`, and from them the deep
    // summaries of the procedure. These are the only rules that compute "under", and apart from
    // the strings above nothing they derive enters `points` or `edge`.

    /// `deep_under(f, x.k, s)`: `x.k` with `k = key·rest` is under site `s`'s key `x.key`,
    /// `x.key` itself included: a reached location the site reads. It joins `deep_assign` with
    /// `root_key` on the key's root: the path set cannot list a key's extensions, and going from
    /// `points` to each prefix of its keys would scan all of `points` in every round where
    /// `deep_assign` grows.
    #[ds($crate::grouped)]
    relation deep_under(Proc, AccessPath, ctadl_index::facts::DeepResultId);
    deep_under(*f, *a, s) <--
        deep_assign(f, y, x),
        root_key(f, x.base, a),
        deep_on(_),
        if let Some(rest) = a.accessors.strip_exact_prefix(&x.accessors),
        if rest.under(),
        let s = ctadl_index::facts::DeepResultId::intern(&(*f, y.base, y.accessors));

    /// `deep_above(f, x.k, s, rest)`: `key = k·rest` with `rest` non-empty: a proper prefix
    /// `x.k` of site `s`'s key `x.key`.
    #[ds($crate::grouped)]
    relation deep_above(Proc, AccessPath, ctadl_index::facts::DeepResultId, Path);
    deep_above(*f, k, s, rest) <--
        deep_assign(f, y, x),
        deep_on(_),
        let s = ctadl_index::facts::DeepResultId::intern(&(*f, y.base, y.accessors)),
        path_set(ps),
        for (k, rest) in x.proper_prefixes(ps);

    /// `deep_out(f, s, n.q)`: the published location `n.q`, a parameter, return or global,
    /// whose labels site `s` reads.
    #[ds($crate::grouped)]
    relation deep_out(Proc, ctadl_index::facts::DeepResultId, AccessPath);
    // `x.k` holds `n.q`, so `x.key` has `n.q`'s labels under it.
    deep_out(*f, *s, *nq) <--
        deep_under(f, k, s),
        points(f, k, ?PtVal::Path(nq), c),
        deep_on(_),
        if c.holds_always(),
        if !nq.base.is_site();
    // A key rooted at a global is itself a published location the site reads, whether or not
    // the procedure has a `points` row at that global: ctadl roots every global a procedure
    // mentions at itself.
    deep_out(*f, s, *x) <--
        deep_assign(f, y, x),
        deep_on(_),
        if x.base.is_global(),
        let s = ctadl_index::facts::DeepResultId::intern(&(*f, y.base, y.accessors));
    // `x.k` holds `n.q`, so `x.key = x.k·rest` holds `n.(q·rest)`.
    deep_out(*f, *s, nq2) <--
        deep_above(f, k, s, rest),
        points(f, k, ?PtVal::Path(nq), c),
        deep_on(_),
        if c.holds_always(),
        if !nq.base.is_site(),
        path_set(ps),
        if let Some(q2) = ps.admits(&nq.accessors, None, rest),
        let nq2 = AccessPath::with_accessors(nq.base, q2);

    /// `site_out(f, s, a)`: `a` holds site `s`'s whole result. A non-empty path below the site
    /// is a field of the result, which a deep read gives nothing.
    #[ds($crate::grouped)]
    relation site_out(Proc, ctadl_index::facts::DeepResultId, AccessPath);
    site_out(*f, s, *a) <--
        deep_on(on),
        if on.scan(),
        points(f, a, ?PtVal::Path(w), c),
        if let Some(s) = w.base.as_site(),
        if w.is_base(),
        if c.holds_always();

    /// `site_nest(f, s, s2)`: nested deep reads: a location under `s`'s key holds `s2`'s whole
    /// result, so `s` reads what `s2` read.
    #[ds($crate::grouped)]
    relation site_nest(Proc, ctadl_index::facts::DeepResultId, ctadl_index::facts::DeepResultId);
    site_nest(*f, *s, *s2) <--
        deep_under(f, k, s),
        site_out(f, s2, k),
        deep_on(_);
    deep_out(*f, *s, *nq) <--
        site_nest(f, s, s2),
        deep_out(f, s2, nq),
        deep_on(_);

    /// `site_dst(f, s, a)`: site `s`'s result reaches `a`, a location of `f`'s published
    /// vocabulary that is out ([`HybridAnalysis::out_root`]), as a `pub_edge` destination is.
    #[ds($crate::grouped)]
    relation site_dst(Proc, ctadl_index::facts::DeepResultId, AccessPath);
    site_dst(*f, *s, *a) <--
        site_out(f, s, a),
        out_root(f, a.base, t),
        deep_on(_),
        if isout(&a.base, *t, &a.accessors);

    // A deep read between two globals is no procedure's summary.
    deep_summary(*f, *a, *b) <--
        site_dst(f, s, a),
        deep_out(f, s, b),
        deep_on(_),
        if !(a.base.is_global() && b.base.is_global());
}

/// The access path of a saved summary's side in its own function.
fn side(n: Root, p: Path) -> AccessPath {
    AccessPath::with_accessors(FlowVariable::from_root(n), p)
}

/// Seeds the deep summaries into the analysis, before its run, and, if there is one, the gate
/// `deep_on` of the deep-read rules.
pub fn seed(h: &mut HybridAnalysis, deep_summary: Vec<FunctionSummary>) {
    if deep_summary.is_empty() {
        return;
    }
    h.deep_on = vec![(DeepOn::default(),)];
    h.deep_summary = distinct_seed(
        deep_summary
            .into_iter()
            .map(|(f, n1, p1, n2, p2)| (f, side(n1, p1), side(n2, p2))),
    )
    .into_iter()
    .collect();
}

/// The saved `deep_summary` and `deep_assign` tables, each distinct. `deep_summary` holds the
/// input deep summaries and the derived ones.
pub fn output(h: &HybridAnalysis) -> (Vec<FunctionSummary>, Vec<AssignLikeRow>) {
    let summaries: Vec<FunctionSummary> = h
        .deep_summary
        .iter()
        .filter_map(|(f, a, b)| {
            Some((
                *f,
                a.base.as_root()?,
                a.accessors,
                b.base.as_root()?,
                b.accessors,
            ))
        })
        .collect();
    let assigns: Vec<AssignLikeRow> = h
        .deep_assign
        .iter()
        .map(|(f, y, x)| (*f, y.base, y.accessors, x.base, x.accessors))
        .collect();
    (
        distinct_rows(summaries.iter()),
        distinct_rows(assigns.iter()),
    )
}

/// The root a value's base stands for: a formal, a global or a site.
fn value_root(v: &FlowVariable) -> Option<Root> {
    v.as_root().or_else(|| v.as_site().map(Root::site))
}

/// Sets the profile's deep-read counts, as ctadl's former engine did, when the run had a deep
/// summary: the scans of `points` that `site_out` started, the `points` rows whose value is a
/// site, the most sites in one function, and [`deep_counts::record`]'s counts.
pub fn record(h: &HybridAnalysis, profile: &mut IndexProfile, id_map: Option<&IdMap>) {
    let Some((on,)) = h.deep_on.first() else {
        return;
    };
    profile.site_out_scans = on.scans();
    let (mut always, mut conditional) = (0, 0);
    for (_, _, v, cs) in &h.points {
        if matches!(v, PtVal::Path(w) if w.base.is_site()) {
            if cs.holds_always() {
                always += 1;
            } else {
                conditional += 1;
            }
        }
    }
    profile.site_source_points_always = Some(always);
    profile.site_source_points_conditional = Some(conditional);
    let (deep_summary, deep_assign) = output(h);
    profile.max_sites_per_function = Some(ctadl_index::index_engine::max_sites_per_function(
        deep_assign.iter(),
    ));
    let deep_under: Vec<_> = h
        .deep_under
        .iter()
        .map(|(f, k, s)| (*f, k.base, k.accessors, *s))
        .collect();
    let deep_above: Vec<_> = h
        .deep_above
        .iter()
        .map(|(f, k, s, rest)| (*f, k.base, k.accessors, *s, *rest))
        .collect();
    let deep_out: Vec<_> = h
        .deep_out
        .iter()
        .filter_map(|(f, s, nq)| Some((*f, *s, value_root(&nq.base)?, nq.accessors)))
        .collect();
    let site_out: Vec<_> = h
        .site_out
        .iter()
        .map(|(f, s, a)| (*f, *s, a.base, a.accessors))
        .collect();
    let call_site = MapRows::new(&h.call_site, |(q, s, p, cs)| {
        Some((*q, *s, *p, cs.holds_always()))
    });
    let points = MapRows::new(&h.points, |(f, w, v, cs)| match v {
        PtVal::Path(nq) => Some((
            *f,
            w.base,
            w.accessors,
            value_root(&nq.base)?,
            nq.accessors,
            cs.holds_always(),
        )),
        _ => None,
    });
    let [(ps,)] = &h.path_set[..] else {
        panic!("path_set holds {} rows, not one", h.path_set.len());
    };
    deep_counts::record(
        &DeepRelations {
            deep_summary: &deep_summary,
            deep_assign: &deep_assign,
            call_site: &call_site,
            deep_under: &deep_under,
            deep_above: &deep_above,
            deep_out: &deep_out,
            site_out: &site_out,
            formal_param: &h.out_root,
            points: &points,
            path_set: &ps.0,
            id_map,
        },
        profile,
    );
}
