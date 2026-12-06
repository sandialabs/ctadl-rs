//! [`diff_query`]: the comparison of two SARIF files.

use std::cmp::Ordering;
use std::path::Path;

use diff_report::{Samples, Smallest};
use multiset_diff::multiset_diff;
use rustc_hash::FxHashSet;
use sarif_canon::label_pairs::LabelRow;
use sarif_canon::types::{CanonResult, End, RawRun};
use sarif_canon::u32_atoms::{
    canon_end_u32, canon_runs_u32, cmp_end_u32, cmp_pair_u32, cmp_result_u32, label_pairs_u32,
};
use serde::Serialize;

use crate::parse::{Form, RunForm};
use crate::report::{Connections, Report};
use crate::{Atoms, Error, ErrorKind, read_runs, render};

/// The rule of path results.
pub const PATH_RULE: &str = "C0001.tainted-path";

/// The rule of absorbing results.
pub const ABSORBING_RULE: &str = "C0007.absorbing-function";

/// The rules of source and sink results.
const ENDPOINT_RULES: [&str; 2] = ["C0003.taint-source", "C0004.taint-sink"];

/// The notification that counts path results with no code flow.
const PATH_WITHOUT_CODE_FLOW: &str = "CTADL0103.path-without-code-flow";

/// What a comparison compares.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Every result whole.
    Full,
    /// The path results, those of [`PATH_RULE`] and kind `fail`, as the set of connections they
    /// give: each path result's `source` and `sink`, cut down by the form of the query the files
    /// record. Under `each -> each` a connection is the pair of both ends, under `each -> any` the
    /// source, under `any -> each` the sink, and under `any -> any` nothing, so that only whether a
    /// file has a path result is compared. A run that records no query is `any -> any`; files whose
    /// runs record different forms, a right side of `sink` and one of `absorbing` among them, are
    /// compared by both ends. Two ends are equal when their vertex, owner, caller, set of
    /// physical locations and saturating flag are. Nothing else of a path result is compared,
    /// nor how many give one connection.
    ///
    /// The absorbing results, those of [`ABSORBING_RULE`] and kind `review`, give connections
    /// the same way, with the absorption of their `absorbed` end, its `callee` and `argument`,
    /// in place of a sink: the rest of that end, `callSitesReached` and `flowPathLength` are not
    /// compared.
    ///
    /// Every other result is compared whole, as in [`Mode::Full`], except that the
    /// `taintLabels` of source and sink results are not, and neither is the notification that
    /// counts results with no code flow. A path result without `source` or `sink`, an absorbing
    /// result without `source` or `absorbed`, or a recorded query without its form, is an
    /// error.
    #[default]
    Pairs,
}

/// How to compare and how much to print.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// The most differing rows printed per side, for each of results, connections,
    /// notifications, invocations and queries.
    pub limit: usize,
    /// What to compare.
    pub mode: Mode,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            limit: 20,
            mode: Mode::Pairs,
        }
    }
}

/// Compares the SARIF files `a` and `b`, each pooled over its runs: their results as multisets
/// of canonical results, and their execution notifications, invocation statuses and run
/// queries as multisets of rows. Under [`Mode::Pairs`], their path results instead as sets of
/// connections. An error names the file it is about.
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
    let mut pa = parse(a, &mut atoms)?;
    let mut pb = parse(b, &mut atoms)?;

    let canon = |file: &Path, runs: Vec<RawRun<u32>>| {
        canon_runs_u32(&runs).map_err(|e| error(file, ErrorKind::Canon(e)))
    };
    let (ca, cb, taken) = match opts.mode {
        Mode::Full => (canon(a, pa.runs)?, canon(b, pb.runs)?, None),
        Mode::Pairs => {
            let form = common_form(a, &pa.forms, b, &pb.forms)?;
            // Interned even when absent, so a file without them gets atoms no result holds.
            let rules = Rules {
                path: atoms.intern(PATH_RULE),
                fail: atoms.intern("fail"),
                absorbing: atoms.intern(ABSORBING_RULE),
                review: atoms.intern("review"),
            };
            let endpoint_rules = ENDPOINT_RULES.map(|r| atoms.intern(r));
            let mut kept = Kept::default();
            let paths_a = take_paths(&mut pa.runs, &rules, form, Side::A, &mut kept)
                .map_err(|k| error(a, k))?;
            let paths_b = take_paths(&mut pb.runs, &rules, form, Side::B, &mut kept)
                .map_err(|k| error(b, k))?;
            for runs in [&mut pa.runs, &mut pb.runs] {
                for r in runs.iter_mut().flat_map(|run| run.results.iter_mut()) {
                    if r.rule.is_some_and(|x| endpoint_rules.contains(&x)) {
                        r.props.labels = None;
                    }
                }
            }
            for p in [&mut pa, &mut pb] {
                p.notifications
                    .retain(|(_, id)| id.as_deref() != Some(PATH_WITHOUT_CODE_FLOW));
            }
            let taken = connections(paths_a, paths_b, kept, rules.path, rules.fail);
            (canon(a, pa.runs)?, canon(b, pb.runs)?, Some(taken))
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
    let notification_rows = |ns: Vec<(String, Option<String>)>| -> Vec<String> {
        ns.into_iter().map(|(r, _)| r).collect()
    };
    let notifications_a = notification_rows(pa.notifications);
    let notifications_b = notification_rows(pb.notifications);
    let (notifications_more_in_a, notifications_more_in_b) =
        rows(&notifications_a, &notifications_b);
    let (invocations_more_in_a, invocations_more_in_b) = rows(&pa.statuses, &pb.statuses);
    let (queries_more_in_a, queries_more_in_b) = rows(&pa.queries, &pb.queries);
    let connections = taken.map(|t| {
        let render = |c: &Connection| {
            let source = c.0.map(|n| &t.ends[n as usize]);
            render::connection(source, c.1.map(|n| t.right(n)), &atoms)
        };
        let by_text = |x: &Connection, y: &Connection| render(x).cmp(&render(y));
        let (only_in_a, only_in_b) =
            differing(&t.a, &t.b, cmp_pair_u32, by_text, render, opts.limit);
        Connections {
            connections_a: t.a.len(),
            connections_b: t.b.len(),
            only_in_a,
            only_in_b,
        }
    });
    Ok(Report {
        a: a.display().to_string(),
        b: b.display().to_string(),
        mode: opts.mode,
        limit: opts.limit,
        results_a: ca.len(),
        results_b: cb.len(),
        more_in_a,
        more_in_b,
        notifications_a: notifications_a.len(),
        notifications_b: notifications_b.len(),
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
        connections,
    })
}

/// The form the path and absorbing results of `a`, whose runs record `forms_a`, and of `b` are
/// compared by: the one form every run of both records, a run that records no query being
/// `any -> any`, and `each -> each` when they record several. A run that records a query
/// without its form is an error.
fn common_form(
    a: &Path,
    forms_a: &[RunForm],
    b: &Path,
    forms_b: &[RunForm],
) -> Result<Form, Error> {
    let mut seen: Option<Form> = None;
    let mut several = false;
    for (file, forms) in [(a, forms_a), (b, forms_b)] {
        for f in forms {
            let form = match f {
                RunForm::Unrecorded => Form::ANY,
                RunForm::Recorded(form) => *form,
                RunForm::Missing => return Err(error(file, ErrorKind::MissingForm)),
            };
            several |= seen.is_some_and(|s| s != form);
            seen = Some(form);
        }
    }
    Ok(if several {
        Form::EACH
    } else {
        seen.unwrap_or(Form::ANY)
    })
}

/// A connection: the number of its source, then that of its sink or absorption, as
/// [`Taken::right`] reads it, each `None` where the form drops it.
type Connection = (Option<u32>, Option<u32>);

/// The atoms of the rules and kinds of the results that give connections.
struct Rules {
    path: u32,
    fail: u32,
    absorbing: u32,
    review: u32,
}

/// Which file an end comes from.
#[derive(Clone, Copy)]
enum Side {
    A,
    B,
}

/// Where a kept end goes: the file, the result's index among the results of that file that
/// give connections, and whether it is the source.
struct Slot {
    side: Side,
    path: usize,
    source: bool,
}

/// The kept ends of both files, each beside where it goes: the sources and sinks, made
/// canonical with their physical locations as a set, and the absorptions, each the callee and
/// argument of an `absorbed` end.
#[derive(Default)]
struct Kept {
    ends: Vec<(End<u32>, Slot)>,
    absorptions: Vec<((u32, u32), Slot)>,
}

/// Takes the path results, those of `rules.path` and kind `fail`, and the absorbing results,
/// those of `rules.absorbing` and kind `review`, out of `runs`, leaving the other results in
/// order, and returns how many there were. Each gives up its ends by move; the ends `form`
/// keeps are pushed onto `kept`, and the rest of the result is dropped at once. A path result
/// without `source` or `sink`, or an absorbing result without `source` or `absorbed`, is an
/// error.
fn take_paths(
    runs: &mut [RawRun<u32>],
    rules: &Rules,
    form: Form,
    side: Side,
    kept: &mut Kept,
) -> Result<usize, ErrorKind> {
    let mut path = 0;
    for run in runs {
        for r in run.results.extract_if(.., |r| {
            (r.rule == Some(rules.path) && r.kind == rules.fail)
                || (r.rule == Some(rules.absorbing) && r.kind == rules.review)
        }) {
            let slot = |source| Slot { side, path, source };
            let p = r.props;
            let source = p.source.ok_or(ErrorKind::MissingEnd)?;
            if r.rule == Some(rules.path) {
                let sink = p.sink.ok_or(ErrorKind::MissingEnd)?;
                if form.each_sink {
                    kept.ends.push((canon_end(sink), slot(false)));
                }
            } else {
                // The parser reads `callee` and `argument` whenever it reads `absorbed`.
                let (Some(_), Some(callee), Some(argument)) =
                    (p.absorbed, p.absorbed_callee, p.absorbed_argument)
                else {
                    return Err(ErrorKind::MissingEnd);
                };
                if form.each_sink {
                    kept.absorptions.push(((callee, argument), slot(false)));
                }
            }
            if form.each_source {
                kept.ends.push((canon_end(source), slot(true)));
            }
            path += 1;
        }
    }
    Ok(path)
}

/// `end` made canonical, with its physical locations as a set.
fn canon_end(end: End<u32>) -> End<u32> {
    let mut end = canon_end_u32(end);
    end.physical.dedup();
    end
}

/// The connections of each file, each once and sorted by [`cmp_pair_u32`], and what each
/// number stands for: the ends are numbered first, then the absorptions.
struct Taken {
    a: Vec<Connection>,
    b: Vec<Connection>,
    ends: Vec<End<u32>>,
    absorptions: Vec<(u32, u32)>,
}

impl Taken {
    /// What the number `n` of a connection's right side stands for.
    fn right(&self, n: u32) -> render::Right<'_> {
        let n = n as usize;
        match self.ends.get(n) {
            Some(end) => render::Right::Sink(end),
            None => {
                let (callee, argument) = self.absorptions[n - self.ends.len()];
                render::Right::Absorbed { callee, argument }
            }
        }
    }
}

/// Numbers the `kept` ends of both files, equal ends alike, then their absorptions, equal
/// absorptions alike, and forms each file's connections from those numbers: `paths_a` and
/// `paths_b` results, each with the ends `kept` holds for it.
fn connections(paths_a: usize, paths_b: usize, kept: Kept, rule: u32, fail: u32) -> Taken {
    let Kept {
        mut ends,
        mut absorptions,
    } = kept;
    let mut conns_a: Vec<Connection> = vec![(None, None); paths_a];
    let mut conns_b: Vec<Connection> = vec![(None, None); paths_b];
    let mut place = |n: usize, slot: Slot| {
        let n = u32::try_from(n).expect("fewer than 2^32 distinct ends");
        let c = match slot.side {
            Side::A => &mut conns_a[slot.path],
            Side::B => &mut conns_b[slot.path],
        };
        if slot.source {
            c.0 = Some(n);
        } else {
            c.1 = Some(n);
        }
    };
    ends.sort_unstable_by(|x, y| cmp_end_u32(&x.0, &y.0));
    let mut distinct_ends: Vec<End<u32>> = Vec::new();
    for (end, slot) in ends {
        let same = distinct_ends
            .last()
            .is_some_and(|k| cmp_end_u32(k, &end) == Ordering::Equal);
        if !same {
            distinct_ends.push(end);
        }
        place(distinct_ends.len() - 1, slot);
    }
    absorptions.sort_unstable_by_key(|x| x.0);
    let mut distinct_absorptions: Vec<(u32, u32)> = Vec::new();
    for (absorption, slot) in absorptions {
        if distinct_absorptions.last() != Some(&absorption) {
            distinct_absorptions.push(absorption);
        }
        place(distinct_ends.len() + distinct_absorptions.len() - 1, slot);
    }
    // Each distinct connection is one row, whose two sides are its two numbers.
    let set = |conns: Vec<Connection>| {
        let distinct: FxHashSet<Connection> = conns.into_iter().collect();
        let rows: Vec<LabelRow<u32>> = distinct
            .into_iter()
            .map(|(source, sink)| LabelRow {
                rule: Some(rule),
                kind: fail,
                labels: vec![source],
                sink_labels: vec![sink],
            })
            .collect();
        label_pairs_u32(&rows, rule, fail)
    };
    Taken {
        a: set(conns_a),
        b: set(conns_b),
        ends: distinct_ends,
        absorptions: distinct_absorptions,
    }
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
