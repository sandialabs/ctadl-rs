//! [`diff_query`]: the comparison of two SARIF files.

use std::cmp::Ordering;
use std::path::Path;

use diff_report::{Samples, Smallest};
use multiset_diff::multiset_diff;
use rustc_hash::FxHashSet;
use sarif_canon::label_pairs::LabelRow;
use sarif_canon::types::{CanonResult, RawRun};
use sarif_canon::u32_atoms::{canon_runs_u32, cmp_pair_u32, cmp_result_u32, label_pairs_u32};

use crate::report::{LabelPairs, Report};
use crate::{Atoms, Error, ErrorKind, read_runs, render};

/// The rule whose results `--endpoints-only` compares by their thread flows' endpoints. Its
/// results of kind `fail` are the path results, which [`Mode::LabelPairs`] compares by the
/// label pairs they witness.
pub const ENDPOINTS_RULE: &str = "C0001.tainted-path";

/// What a comparison compares.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Every result whole.
    #[default]
    Full,
    /// Results of [`ENDPOINTS_RULE`] by the endpoints of their thread flows, leaving out their
    /// interior steps, primary locations and result taint vertices. Each endpoint is compared
    /// whole, its step properties included.
    EndpointsOnly,
    /// The path results, those of [`ENDPOINTS_RULE`] and kind `fail`, as the set of label
    /// pairs they witness: each pair of a label in a path result's `taintLabels` and one in
    /// its `sinkLabels`. Nothing else of a path result is compared, nor how many there are.
    /// Every other result is compared whole, as in [`Mode::Full`]. A file with a path result
    /// that lacks either property is refused.
    LabelPairs,
}

/// How to compare and how much to print.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// The most differing rows printed per side, for each of results, label pairs,
    /// notifications, invocations and queries.
    pub limit: usize,
    /// What to compare.
    pub mode: Mode,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            limit: 20,
            mode: Mode::Full,
        }
    }
}

/// Compares the SARIF files `a` and `b`, each pooled over its runs: their results as multisets
/// of canonical results, and their execution notifications, invocation statuses and run
/// queries as multisets of rows. Under [`Mode::LabelPairs`], their path results instead as
/// sets of label pairs. An error names the file it is about.
pub fn diff_query(a: &Path, b: &Path, opts: &Options) -> Result<Report, Error> {
    diff_with(a, b, opts, Atoms::new())
}

/// Compares the SARIF files `a` and `b` as [`diff_query`] does, interning their strings into
/// `atoms`, which may already hold some. The report does not depend on which atom each string
/// gets.
pub(crate) fn diff_with(
    a: &Path,
    b: &Path,
    opts: &Options,
    mut atoms: Atoms,
) -> Result<Report, Error> {
    let parse = |file: &Path, atoms: &mut Atoms| {
        read_runs(file, atoms).map_err(|e| error(file, ErrorKind::Parse(e)))
    };
    let pa = parse(a, &mut atoms)?;
    let pb = parse(b, &mut atoms)?;

    let canon = |file: &Path, runs: Vec<RawRun<u32>>, endpoints_rule: Option<u32>| {
        canon_runs_u32(&runs, endpoints_rule).map_err(|e| error(file, ErrorKind::Canon(e)))
    };
    let (ca, cb, pairs) = match opts.mode {
        Mode::Full => (canon(a, pa.runs, None)?, canon(b, pb.runs, None)?, None),
        Mode::EndpointsOnly => {
            // An absent atom means neither file has a result of the rule, so there is nothing
            // to cut.
            let rule = atoms.get_id(ENDPOINTS_RULE);
            (canon(a, pa.runs, rule)?, canon(b, pb.runs, rule)?, None)
        }
        Mode::LabelPairs => {
            // Interned even when absent, so a file without them gets atoms no result holds.
            let rule = atoms.intern(ENDPOINTS_RULE);
            let fail = atoms.intern("fail");
            let side = |file: &Path, mut runs: Vec<RawRun<u32>>| {
                let pairs = take_label_pairs(file, &mut runs, rule, fail)?;
                Ok::<_, Error>((pairs, canon(file, runs, None)?))
            };
            let (pairs_a, ca) = side(a, pa.runs)?;
            let (pairs_b, cb) = side(b, pb.runs)?;
            (ca, cb, Some((pairs_a, pairs_b)))
        }
    };

    // Samples are chosen and ordered by their printed form, which does not depend on which
    // atom a string got.
    let render = |r: &CanonResult<u32>| render::result(r, &atoms);
    let by_text = |x: &CanonResult<u32>, y: &CanonResult<u32>| render(x).cmp(&render(y));
    let (more_in_a, more_in_b) = differing(&ca, &cb, cmp_result_u32, by_text, render, opts.limit);
    // A row is its own printed form, so it is compared and sampled by the same order.
    let rows = |a: &[String], b: &[String]| {
        differing(a, b, String::cmp, String::cmp, String::clone, opts.limit)
    };
    let (notifications_more_in_a, notifications_more_in_b) =
        rows(&pa.notifications, &pb.notifications);
    let (invocations_more_in_a, invocations_more_in_b) = rows(&pa.statuses, &pb.statuses);
    let (queries_more_in_a, queries_more_in_b) = rows(&pa.queries, &pb.queries);
    let label_pairs = pairs.map(|(pairs_a, pairs_b)| {
        let labels = |p: &(u32, u32)| (atoms.get(p.0), atoms.get(p.1));
        let by_text = |x: &(u32, u32), y: &(u32, u32)| labels(x).cmp(&labels(y));
        let render = |p: &(u32, u32)| {
            let (taint, sink) = labels(p);
            serde_json::json!({"taintLabel": taint, "sinkLabel": sink}).to_string()
        };
        let (only_in_a, only_in_b) = differing(
            &pairs_a,
            &pairs_b,
            cmp_pair_u32,
            by_text,
            render,
            opts.limit,
        );
        LabelPairs {
            pairs_a: pairs_a.len(),
            pairs_b: pairs_b.len(),
            only_in_a,
            only_in_b,
        }
    });
    Ok(Report {
        a: a.display().to_string(),
        b: b.display().to_string(),
        endpoints_only: opts.mode == Mode::EndpointsOnly,
        limit: opts.limit,
        results_a: ca.len(),
        results_b: cb.len(),
        more_in_a,
        more_in_b,
        notifications_a: pa.notifications.len(),
        notifications_b: pb.notifications.len(),
        notifications_more_in_a,
        notifications_more_in_b,
        invocations_a: pa.statuses.len(),
        invocations_b: pb.statuses.len(),
        invocations_more_in_a,
        invocations_more_in_b,
        queries_a: pa.queries.len(),
        queries_b: pb.queries.len(),
        queries_more_in_a,
        queries_more_in_b,
        label_pairs,
    })
}

/// The label pairs the path results of `runs`, those of `rule` and kind `fail`, witness, each
/// once and sorted by [`cmp_pair_u32`]. The path results are taken out of `runs` and dropped,
/// leaving the other results in order. A path result with no `taintLabels` or no `sinkLabels`
/// is an error about `file`.
fn take_label_pairs(
    file: &Path,
    runs: &mut [RawRun<u32>],
    rule: u32,
    fail: u32,
) -> Result<Vec<(u32, u32)>, Error> {
    // Each path result gives up its two label lists and is dropped, steps and all. The lists
    // are normalized as sets, so a repeated row is formed into pairs once.
    let set = |mut labels: Vec<u32>| {
        labels.sort_unstable();
        labels.dedup();
        labels
    };
    let mut distinct = FxHashSet::default();
    for run in runs {
        for r in run
            .results
            .extract_if(.., |r| r.rule == Some(rule) && r.kind == fail)
        {
            distinct.insert((r.props.labels.map(set), r.props.sink_labels.map(set)));
        }
    }
    let rows: Vec<LabelRow<u32>> = distinct
        .into_iter()
        .map(|(labels, sink_labels)| LabelRow {
            rule: Some(rule),
            kind: fail,
            labels,
            sink_labels,
        })
        .collect();
    label_pairs_u32(&rows, rule, fail).map_err(|_| {
        // The only error is a row lacking a list. Which one is named does not depend on the
        // set's order.
        let property = if rows.iter().any(|r| r.sink_labels.is_none()) {
            "sinkLabels"
        } else {
            "taintLabels"
        };
        error(file, ErrorKind::NoLabels { property })
    })
}

/// Of `a` and `b`, each sorted by `cmp`: the values `a` has more of than `b`, and those `b` has
/// more of, as at most `limit` samples each, the first by `by_text`, each printed by `render`.
fn differing<T>(
    a: &[T],
    b: &[T],
    cmp: impl Fn(&T, &T) -> Ordering,
    by_text: impl Fn(&T, &T) -> Ordering,
    render: impl Fn(&T) -> String,
    limit: usize,
) -> (Samples, Samples) {
    let mut more_in_a = Smallest::new(limit);
    let mut more_in_b = Smallest::new(limit);
    for d in multiset_diff(a, b, cmp) {
        if d.count_a > d.count_b {
            more_in_a.push(d, &by_text);
        } else {
            more_in_b.push(d, &by_text);
        }
    }
    (
        more_in_a.finish(&by_text, &render),
        more_in_b.finish(&by_text, &render),
    )
}

fn error(file: &Path, kind: ErrorKind) -> Error {
    Error {
        file: file.to_path_buf(),
        kind,
    }
}
