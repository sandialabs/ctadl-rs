//! S parity: fed the simple design's own programs, the port's rules derive
//! what the simple design's rules derive, relation for relation and row for
//! row.
//!
//! Each input is a directory the simple design dumped (its `src/dump.rs`):
//! `edb/` holds the program and `path_set.tsv`, the path set its analysis
//! ran with, and `relations/` every relation after its run. The test reads
//! `edb/` with [`Program::read_edb`] (which applies the simple design's CHA,
//! [`Program::apply_cha_k1`]) and the path set with [`read_path_set`], runs
//! the port's analysis with that path set as it is, writes every relation
//! with [`HybridAnalysis::write_relations`], and compares the files with
//! `relations/` as text.
//!
//! # Which file each relation is compared with
//!
//! The simple design devirtualizes in its rules (its stratum A); the port's
//! reader does it before the rules run. So:
//!
//! | the port's file | the simple design's file |
//! | --- | --- |
//! | `direct_call` | `eff_direct`: its direct calls and the virtual calls with one CHA target |
//! | `virtual_call` | `virtual_call`, only the rows whose statement is in `critical` (a call with no CHA target, or one, is not there) |
//! | `sig_target`, `sig_size`, `mono_target` | none: the port has no stratum A, and these are left out |
//! | every other relation, `eff_direct`, `critical` and `path_set` included | the file of the same name |
//!
//! # Dispatch guards
//!
//! The simple design's dispatch guard names the call's callee, `p ⇝ Y.poly`;
//! the port's names the receiver's classes that dispatch the call there,
//! `p : Y`, so that every call on one receiver shares a key. The same
//! requirement prints differently, so before comparing, each `p ⇝ f` of the
//! simple design's dump is rewritten as `p : <the classes whose lookup is
//! f>`, from its `lookup`, and each condition, set of conditions and file
//! is sorted again, duplicates dropped ([`translate_guards`]). Where two of
//! its guards on one receiver become one, it kept two alternatives or two
//! rows where the port keeps one: those rows still differ, and are the
//! sharing the port's guards are for.
//!
//! # Guarded writes into globals
//!
//! The simple design publishes a guarded value at a global path, or a
//! guarded flow into one, under its guard, and pools it in the frame only
//! where a caller discharges the guard. The port's frame is
//! context-insensitive on the write side (see the analysis module doc's
//! *Globals*): it pools such a value under `{true}` where it arises and
//! publishes a flow from a parameter into a global under `{true}`. On an
//! input that writes into a global under a guard the two differ by design,
//! in the published rows, in the staging of their guards (`raw`,
//! `open_guard`, `guard_alt`), and in what the callers then hold. The
//! fixtures that do are listed in [`GLOBAL_WRITES_DIFFER`]: each must differ
//! (so the list stays exact), and no other may. A corpus input that writes
//! into a global under a guard differs too.
//!
//! A relation file missing on either side is a failure. The deep-read
//! relations are the port's own, outside the simple design: they are left out
//! of the comparison, and each must be empty.
//!
//! # The two tests
//!
//! `s_parity_on_the_fixtures` runs every directory under `tests/parity/`.
//! `s_parity_on_the_corpus` runs, when `SIMPLE_PARITY_CORPUS=<dir>` is set,
//! every input `<dir>/<name>` listed in `<dir>/CONVERGED.txt` (one name a
//! line), and otherwise does nothing.
//!
//! Two more variables are for measuring the corpus and change no result:
//! `SIMPLE_PARITY_ONLY=<name>` runs that input alone (so a process's peak
//! memory is one input's), and `SIMPLE_PARITY_STATS=<file>` appends one
//! tab-separated line per input to `<file>`: the name, the seconds the
//! port's analysis took, and `relation=rows` for every relation it wrote.
//!
//! On a mismatch the test prints, per input and relation, how many rows only
//! one side has and the first of them from each side, and keeps the port's
//! dump (its directory is printed) for debugging.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use ctadl_index_simple::analysis::HybridAnalysis;
use ctadl_index_simple::cond::{CondMode, set_mode};
use ctadl_index_simple::dump::{EDB_RELATIONS, EXTENSION, read_path_set};
use ctadl_index_simple::ir::Program;
use ctadl_index_simple::names;
use ctadl_index_simple::path_set::PathSet;

/// The simple design's stratum A relations, which the port does not have.
const STRATUM_A: &[&str] = &["sig_target", "sig_size", "mono_target"];

/// The fixtures with a guarded write into a global, where the port differs
/// from the simple design by design (see the module docs).
const GLOBAL_WRITES_DIFFER: &[&str] = &[
    "intent_component_string",
    "intent_filter_conjunction",
    "tnt-global_callback_under_decision",
];

/// The deep-read relations, the port's own additions outside the simple
/// design: it has no deep reads, so its dumps have no such files. The port's must be
/// empty, since a program with no deep summary derives no deep-read row.
const DEEP_RELATIONS: &[&str] = &[
    "deep_on",
    "deep_summary",
    "deep_assign",
    "deep_str_at",
    "deep_under",
    "deep_above",
    "deep_out",
    "site_out",
    "site_nest",
    "site_dst",
];

/// How many differing rows of each side a mismatch prints, per relation.
const SHOWN: usize = 10;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/parity")
}

/// A fresh directory for the port's dumps.
fn scratch(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("simple-parity-{}-{test}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Every `<relation>.tsv` of `dir`, by relation name.
fn read_dump(dir: &Path) -> io::Result<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == EXTENSION)
            && let Some(name) = path.file_stem().and_then(|s| s.to_str())
        {
            files.insert(name.to_string(), fs::read_to_string(&path)?);
        }
    }
    Ok(files)
}

/// The simple design's dump `relations`, as the port must write it: stratum
/// A left out, `direct_call` from `eff_direct`, `virtual_call` cut to
/// the critical calls, and dispatch guards written as the port writes them
/// (see the module docs).
fn expected(mut relations: BTreeMap<String, String>) -> BTreeMap<String, String> {
    for name in STRATUM_A {
        relations.remove(*name);
    }
    let classes = classes_by_callee(relations.get("lookup").map_or("", String::as_str));
    for text in relations.values_mut() {
        if text.contains(" ⇝ ") {
            *text = translate_guards(text, &classes);
        }
    }
    if let Some(eff_direct) = relations.get("eff_direct").cloned() {
        relations.insert("direct_call".into(), eff_direct);
    }
    if let (Some(critical), Some(virtual_call)) =
        (relations.get("critical"), relations.get("virtual_call"))
    {
        let critical: std::collections::HashSet<&str> = critical.lines().collect();
        let kept: String = virtual_call
            .lines()
            .filter(|l| critical.contains(l.split('\t').next().unwrap_or("")))
            .flat_map(|l| [l, "\n"])
            .collect();
        relations.insert("virtual_call".into(), kept);
    }
    relations
}

/// For each callee in the simple design's `lookup` (`class, sig, callee`
/// rows), the classes whose lookup is that callee. A callee here is looked
/// up by one signature only, so the callee alone names the classes.
fn classes_by_callee(lookup: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut sig_of: BTreeMap<String, String> = BTreeMap::new();
    for l in lookup.lines() {
        let [class, sig, callee] = l.split('\t').collect::<Vec<_>>()[..] else {
            panic!("a lookup row has three columns: {l:?}");
        };
        let first = sig_of
            .entry(callee.to_string())
            .or_insert_with(|| sig.to_string());
        assert_eq!(first, sig, "{callee} is looked up by two signatures");
        out.entry(callee.to_string())
            .or_default()
            .insert(class.to_string());
    }
    out
}

/// `text`, a dump file, with every `p ⇝ f` written `p : <classes of f>` and
/// then each condition's guards, each set's conditions and the file's rows
/// sorted again, without duplicates.
fn translate_guards(text: &str, classes: &BTreeMap<String, BTreeSet<String>>) -> String {
    let mut rows: BTreeSet<String> = BTreeSet::new();
    for line in text.lines() {
        let cols: Vec<String> = line
            .split('\t')
            .map(|col| {
                if !col.contains(" ⇝ ") {
                    return col.to_string();
                }
                let col = rewrite_dispatch(col, classes);
                if let Some(inner) = col.strip_prefix('{').and_then(|c| c.strip_suffix('}')) {
                    let conds: BTreeSet<String> = inner.split(" | ").map(sort_cond).collect();
                    format!("{{{}}}", conds.into_iter().collect::<Vec<_>>().join(" | "))
                } else if col.starts_with("Some(") {
                    col
                } else {
                    sort_cond(&col)
                }
            })
            .collect();
        rows.insert(cols.join("\t"));
    }
    rows.into_iter()
        .flat_map(|r| [r, "\n".to_string()])
        .collect()
}

/// A condition's guards sorted, without duplicates.
fn sort_cond(c: &str) -> String {
    let gs: BTreeSet<&str> = c.split(" ∧ ").collect();
    gs.into_iter().collect::<Vec<_>>().join(" ∧ ")
}

/// `col` with each `⇝ f` (one callee; the simple design's dumps hold no
/// other) replaced by `: C` or `: {C, D}`.
fn rewrite_dispatch(col: &str, classes: &BTreeMap<String, BTreeSet<String>>) -> String {
    let mut out = String::new();
    let mut rest = col;
    while let Some(i) = rest.find(" ⇝ ") {
        out.push_str(&rest[..i]);
        out.push_str(" : ");
        rest = &rest[i + " ⇝ ".len()..];
        let end = rest.find([' ', '}', ')']).unwrap_or(rest.len());
        let callee = &rest[..end];
        assert!(
            !callee.starts_with('{'),
            "a guard with several callees: {col:?}"
        );
        let cs = classes
            .get(callee)
            .unwrap_or_else(|| panic!("{callee} is no callee in lookup"));
        let names: Vec<&str> = cs.iter().map(String::as_str).collect();
        match &names[..] {
            [one] => out.push_str(one),
            many => out.push_str(&format!("{{{}}}", many.join(", "))),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// The rows of `a` and of `b` (each sorted) that the other lacks, counted
/// with multiplicity.
fn only_in<'a>(a: &'a str, b: &'a str) -> (Vec<&'a str>, Vec<&'a str>) {
    let (mut a, mut b) = (a.lines().peekable(), b.lines().peekable());
    let (mut only_a, mut only_b) = (Vec::new(), Vec::new());
    loop {
        match (a.peek(), b.peek()) {
            (None, None) => break,
            (Some(_), None) => only_a.push(a.next().unwrap()),
            (None, Some(_)) => only_b.push(b.next().unwrap()),
            (Some(x), Some(y)) => match x.cmp(y) {
                std::cmp::Ordering::Less => only_a.push(a.next().unwrap()),
                std::cmp::Ordering::Greater => only_b.push(b.next().unwrap()),
                std::cmp::Ordering::Equal => {
                    a.next();
                    b.next();
                }
            },
        }
    }
    (only_a, only_b)
}

/// One line per difference between `s` (expected) and `port`, by relation.
fn compare(s: &BTreeMap<String, String>, port: &BTreeMap<String, String>) -> Vec<String> {
    let mut report = Vec::new();
    let names: BTreeSet<&String> = s.keys().chain(port.keys()).collect();
    for name in names {
        let (s_text, port_text) = match (s.get(name), port.get(name)) {
            (Some(a), Some(b)) => (a, b),
            (None, _) => {
                report.push(format!("  {name}: no file in the simple design's dump"));
                continue;
            }
            (_, None) => {
                report.push(format!("  {name}: no file in the port's dump"));
                continue;
            }
        };
        if s_text == port_text {
            continue;
        }
        let (only_s, only_port) = only_in(s_text, port_text);
        report.push(format!(
            "  {name}: {} rows only in S, {} only in the port",
            only_s.len(),
            only_port.len()
        ));
        for l in only_s.iter().take(SHOWN) {
            report.push(format!("    S:    {l}"));
        }
        for l in only_port.iter().take(SHOWN) {
            report.push(format!("    port: {l}"));
        }
        if only_s.is_empty() && only_port.is_empty() {
            report.push("    (same rows, different text: a missing final newline?)".into());
        }
    }
    report
}

/// Runs the port on the dumped input `input`, writing its relations under
/// `out`, and returns the differences from the simple design's.
fn parity(input: &Path, out: &Path) -> io::Result<Vec<String>> {
    names::reset_names();
    set_mode(CondMode::Dnf);
    let edb = input.join("edb");
    let prog = Program::read_edb(&edb)?;
    let paths = PathSet::from_suffixes(read_path_set(&edb)?);
    let mut h = HybridAnalysis::for_program_with_paths(&prog, paths);
    let start = Instant::now();
    h.run();
    h.collect_lat_rows();
    let secs = start.elapsed().as_secs_f64();
    h.write_relations(out)?;
    let mut port = read_dump(out)?;
    let mut deep = Vec::new();
    for name in DEEP_RELATIONS {
        match port.remove(*name) {
            None => deep.push(format!("  {name}: no file in the port's dump")),
            Some(text) if !text.is_empty() => deep.push(format!(
                "  {name}: {} rows, with no deep summary",
                text.lines().count()
            )),
            Some(_) => {}
        }
    }
    if let Some(stats) = std::env::var_os("SIMPLE_PARITY_STATS") {
        write_stats(Path::new(&stats), input, secs, &port)?;
    }
    let s = expected(read_dump(&input.join("relations"))?);
    deep.extend(compare(&s, &port));
    Ok(deep)
}

/// Appends `input`'s line to the `SIMPLE_PARITY_STATS` file (see the module
/// docs).
fn write_stats(
    stats: &Path,
    input: &Path,
    secs: f64,
    port: &BTreeMap<String, String>,
) -> io::Result<()> {
    use std::io::Write;
    let name = input.file_name().unwrap_or_default().to_string_lossy();
    let mut line = format!("{name}\t{secs:.3}");
    for (relation, text) in port {
        line.push_str(&format!("\t{relation}={}", text.lines().count()));
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(stats)?;
    writeln!(file, "{line}")
}

/// Runs [`parity`] on each of `inputs`, by name under `root`, and fails
/// with every difference, except on an input in `differ`, which fails if it
/// is equal instead.
fn run_all(test: &str, root: &Path, inputs: &[String], differ: &[&str]) {
    let out = scratch(test);
    let mut failed = Vec::new();
    for name in inputs {
        let report = parity(&root.join(name), &out.join(name))
            .unwrap_or_else(|e| vec![format!("  error: {e}")]);
        match (report.is_empty(), differ.contains(&name.as_str())) {
            (true, false) => eprintln!("parity: {name}: equal"),
            (false, true) => eprintln!("parity: {name}: differs, as listed"),
            (true, true) => failed.push(format!("{name}: equal, but listed as differing")),
            (false, false) => failed.push(format!("{name}:\n{}", report.join("\n"))),
        }
    }
    if failed.is_empty() {
        fs::remove_dir_all(&out).unwrap();
    } else {
        panic!(
            "{} of {} inputs differ from the simple design (the port's dumps are in {}):\n{}",
            failed.len(),
            inputs.len(),
            out.display(),
            failed.join("\n")
        );
    }
}

/// The input directories under `tests/parity/`.
fn fixture_names() -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(fixtures())
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn s_parity_on_the_fixtures() {
    run_all(
        "fixtures",
        &fixtures(),
        &fixture_names(),
        GLOBAL_WRITES_DIFFER,
    );
}

#[test]
fn s_parity_on_the_corpus() {
    let Some(root) = std::env::var_os("SIMPLE_PARITY_CORPUS").map(PathBuf::from) else {
        return;
    };
    let only = std::env::var("SIMPLE_PARITY_ONLY").ok();
    let list = root.join("CONVERGED.txt");
    let inputs: Vec<String> = fs::read_to_string(&list)
        .unwrap_or_else(|e| panic!("{}: {e}", list.display()))
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .filter(|l| only.as_ref().is_none_or(|only| only == l))
        .collect();
    assert!(!inputs.is_empty(), "{} lists no input", list.display());
    run_all("corpus", &root, &inputs, &[]);
}

/// The mapping above, checked on the EDB relations alone, which need no
/// rules: the program the reader builds (CHA applied) writes back as the
/// simple design's dump of those relations, mapped as the parity test maps
/// them.
#[test]
fn the_reader_s_cha_matches_the_mapped_dump() {
    let out = scratch("edb");
    for name in fixture_names() {
        names::reset_names();
        let input = fixtures().join(&name);
        let prog = Program::read_edb(input.join("edb")).unwrap();
        let dir = out.join(&name);
        prog.write_edb(&dir).unwrap();
        let s: BTreeMap<String, String> = expected(read_dump(&input.join("relations")).unwrap())
            .into_iter()
            .filter(|(k, _)| EDB_RELATIONS.contains(&k.as_str()))
            .collect();
        let report = compare(&s, &read_dump(&dir).unwrap());
        assert!(report.is_empty(), "{name}:\n{}", report.join("\n"));
    }
    fs::remove_dir_all(&out).unwrap();
}
