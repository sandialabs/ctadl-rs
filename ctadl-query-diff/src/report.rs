//! The result of a diff, and its two printers. Both print only what the [`Report`] holds, so the
//! text and the JSON cannot disagree.

use std::io::{self, Write};

use diff_report::{Samples, write_samples};
use serde::Serialize;

/// What two SARIF files differ in: results, label pairs when compared, execution notifications,
/// invocation statuses and run queries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    /// The two files, as given.
    pub a: String,
    pub b: String,
    /// Whether results of the endpoints rule were compared by their endpoints only.
    pub endpoints_only: bool,
    /// The most rows printed per side, for each of results, label pairs, notifications,
    /// invocations and queries.
    pub limit: usize,
    /// The results of every run of each file; when label pairs are compared, all but the path
    /// results.
    pub results_a: usize,
    pub results_b: usize,
    /// Results A has more of than B, the first by their printed form.
    pub more_in_a: Samples,
    /// Results B has more of than A, the first by their printed form.
    pub more_in_b: Samples,
    /// The execution notifications of every invocation of each file.
    pub notifications_a: usize,
    pub notifications_b: usize,
    /// Notifications A has more of than B, the first by their printed form.
    pub notifications_more_in_a: Samples,
    /// Notifications B has more of than A, the first by their printed form.
    pub notifications_more_in_b: Samples,
    /// The invocations of every run of each file.
    pub invocations_a: usize,
    pub invocations_b: usize,
    /// Invocation statuses A has more of than B, the first by their printed form.
    pub invocations_more_in_a: Samples,
    /// Invocation statuses B has more of than A, the first by their printed form.
    pub invocations_more_in_b: Samples,
    /// The runs of each file that record the query they answered.
    pub queries_a: usize,
    pub queries_b: usize,
    /// Queries A has more of than B, the first by their printed form.
    pub queries_more_in_a: Samples,
    /// Queries B has more of than A, the first by their printed form.
    pub queries_more_in_b: Samples,
    /// The label pairs the path results witness, when they are compared by those; absent
    /// otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_pairs: Option<LabelPairs>,
}

/// The label pairs each file's path results witness, compared as sets. A pair is printed as
/// `{"taintLabel":"a","sinkLabel":"b"}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LabelPairs {
    /// How many distinct pairs each file witnesses.
    pub pairs_a: usize,
    pub pairs_b: usize,
    /// Pairs A witnesses and B does not, the first by their two labels, taint label first.
    pub only_in_a: Samples,
    /// Pairs B witnesses and A does not, the first by their two labels, taint label first.
    pub only_in_b: Samples,
}

impl Report {
    /// Whether the two files' canonical results, notifications, statuses and queries are each
    /// equal as multisets, and their label pairs, when compared, as sets. Independent of
    /// `limit`, since a side's total counts the rows not shown.
    pub fn identical(&self) -> bool {
        self.results_differ() == 0
            && self.label_pairs_differ() == 0
            && self.notifications_differ() == 0
            && self.invocations_differ() == 0
            && self.queries_differ() == 0
    }

    /// How many distinct canonical results the two files hold a different number of times.
    pub fn results_differ(&self) -> usize {
        self.more_in_a.total() + self.more_in_b.total()
    }

    /// How many label pairs one file witnesses and the other does not; 0 when label pairs are
    /// not compared.
    pub fn label_pairs_differ(&self) -> usize {
        self.label_pairs
            .as_ref()
            .map_or(0, |l| l.only_in_a.total() + l.only_in_b.total())
    }

    /// How many distinct notifications the two files hold a different number of times.
    pub fn notifications_differ(&self) -> usize {
        self.notifications_more_in_a.total() + self.notifications_more_in_b.total()
    }

    /// How many distinct invocation statuses the two files hold a different number of times.
    pub fn invocations_differ(&self) -> usize {
        self.invocations_more_in_a.total() + self.invocations_more_in_b.total()
    }

    /// How many distinct run queries the two files hold a different number of times.
    pub fn queries_differ(&self) -> usize {
        self.queries_more_in_a.total() + self.queries_more_in_b.total()
    }

    fn first_line(&self) -> &'static str {
        if self.identical() {
            "IDENTICAL"
        } else {
            "DIFFERENT"
        }
    }

    /// The report as text: the first line, the sides, the flag in force and the result
    /// counts, then the results each side has more of; then, when compared, the label pair
    /// counts and the pairs only in each side; then the same as for results for notifications,
    /// for invocation statuses and for run queries.
    pub fn write_text(&self, w: &mut impl Write) -> io::Result<()> {
        writeln!(w, "{}", self.first_line())?;
        writeln!(w, "A: {}", self.a)?;
        writeln!(w, "B: {}", self.b)?;
        if self.endpoints_only {
            writeln!(w, "flag: --endpoints-only")?;
        }
        if self.label_pairs.is_some() {
            writeln!(w, "flag: --label-pairs-only")?;
        }
        writeln!(w, "results: A {}, B {}", self.results_a, self.results_b)?;
        write_samples(w, "A", &self.more_in_a, "results", "")?;
        write_samples(w, "B", &self.more_in_b, "results", "")?;
        if let Some(l) = &self.label_pairs {
            writeln!(w, "label pairs: A {}, B {}", l.pairs_a, l.pairs_b)?;
            write_only_in(w, "A", &l.only_in_a)?;
            write_only_in(w, "B", &l.only_in_b)?;
        }
        writeln!(
            w,
            "notifications: A {}, B {}",
            self.notifications_a, self.notifications_b
        )?;
        write_samples(w, "A", &self.notifications_more_in_a, "notifications", "")?;
        write_samples(w, "B", &self.notifications_more_in_b, "notifications", "")?;
        writeln!(
            w,
            "invocations: A {}, B {}",
            self.invocations_a, self.invocations_b
        )?;
        write_samples(w, "A", &self.invocations_more_in_a, "invocations", "")?;
        write_samples(w, "B", &self.invocations_more_in_b, "invocations", "")?;
        writeln!(w, "queries: A {}, B {}", self.queries_a, self.queries_b)?;
        write_samples(w, "A", &self.queries_more_in_a, "queries", "")?;
        write_samples(w, "B", &self.queries_more_in_b, "queries", "")
    }

    /// The report as one JSON document: its fields, after `result` (`IDENTICAL` or
    /// `DIFFERENT`), `results_differ`, `notifications_differ`, `invocations_differ`,
    /// `queries_differ` and, when label pairs are compared, `label_pairs_differ`.
    pub fn write_json(&self, w: &mut impl Write) -> serde_json::Result<()> {
        #[derive(Serialize)]
        struct Json<'a> {
            result: &'a str,
            results_differ: usize,
            notifications_differ: usize,
            invocations_differ: usize,
            queries_differ: usize,
            #[serde(skip_serializing_if = "Option::is_none")]
            label_pairs_differ: Option<usize>,
            #[serde(flatten)]
            report: &'a Report,
        }
        serde_json::to_writer(
            &mut *w,
            &Json {
                result: self.first_line(),
                results_differ: self.results_differ(),
                notifications_differ: self.notifications_differ(),
                invocations_differ: self.invocations_differ(),
                queries_differ: self.queries_differ(),
                label_pairs_differ: self.label_pairs.as_ref().map(|_| self.label_pairs_differ()),
                report: self,
            },
        )?;
        writeln!(w).map_err(serde_json::Error::io)
    }

    /// [`Report::write_text`] into a string.
    pub fn to_text(&self) -> String {
        let mut out = Vec::new();
        self.write_text(&mut out).expect("writing to a Vec");
        String::from_utf8(out).expect("the report is UTF-8")
    }

    /// [`Report::write_json`] into a string.
    pub fn to_json(&self) -> String {
        let mut out = Vec::new();
        self.write_json(&mut out).expect("writing to a Vec");
        String::from_utf8(out).expect("the report is UTF-8")
    }
}

/// Writes the label pairs only `side` witnesses: a line `only in <side>: <total> label pairs,
/// <n> not shown`, then one line per sample, two spaces in. Writes nothing when there are
/// none.
fn write_only_in(w: &mut impl Write, side: &str, samples: &Samples) -> io::Result<()> {
    if samples.total() == 0 {
        return Ok(());
    }
    writeln!(
        w,
        "only in {side}: {} label pairs, {} not shown",
        samples.total(),
        samples.not_shown
    )?;
    for s in &samples.rows {
        writeln!(w, "  {}", s.row)?;
    }
    Ok(())
}
