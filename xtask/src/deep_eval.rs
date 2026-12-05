//! `cargo xtask deep-eval` -- measure deep models against a control on real apps.
//!
//! Each app is imported once. Two `ctadl index` runs then index that one import into two
//! projects of the same store: `control`, with `--control-ctadl` and the app's query model,
//! and `deep`, with `--ctadl`, the same model and any `--deep-models`. Each project is
//! queried with the app's model. The harness reads only what `ctadl` writes (`profile.json`,
//! the SARIF, `/usr/bin/time -l` output), so a counter a binary does not write reads `n/a`.
//!
//! Every `ctadl` step runs the way ct-bench's runner runs it: a clean environment,
//! `RAYON_NUM_THREADS=4`, `GHIDRA_HOME`, ct-bench's timeouts, `import -j 1`, and, given
//! `--memguard`, under that script with `/usr/bin/time -l` inside it. A run the guard kills is
//! recorded as `oom`, one over its timeout as `timeout`; neither stops the sweep.
//!
//! Under `--out` it keeps, per app, the store (import and both indexes, with their
//! `profile.json`), each step's stdout, stderr and time output, both SARIF files, and a
//! `record.json`; at the top, `deep-eval.json` and the table `deep-eval.md`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::exec;
use crate::regression::{build_ctadl, prebuilt_ctadl};
use crate::report_eval::{peak_bytes, slug};

/// ct-bench's `[defaults]` timeouts, in seconds.
const IMPORT_TIMEOUT: Duration = Duration::from_secs(21600);
const INDEX_TIMEOUT: Duration = Duration::from_secs(7200);
const QUERY_TIMEOUT: Duration = Duration::from_secs(3600);
const DIFF_TIMEOUT: Duration = Duration::from_secs(3600);

/// The import every project indexes.
const IMPORT_NAME: &str = "app";

#[derive(Clone)]
pub struct Options {
    /// ct-bench suite lists (`bench/suites/fdroid.json`, `apps.json`), each queried with
    /// `suite_model`. The suite is named by the file's stem.
    pub suites: Vec<PathBuf>,
    pub suite_model: Option<PathBuf>,
    /// ct-bench's `taintbench/apps` directory, and the directory of its pinned APKs.
    pub taintbench: Option<PathBuf>,
    pub taintbench_apks: Option<PathBuf>,
    /// Single APKs, each queried with `query_model`.
    pub apks: Vec<PathBuf>,
    pub query_model: Option<PathBuf>,
    /// Only the apps named here, by app name or `<suite>/<app>`. Empty means all.
    pub only: Vec<String>,
    /// The deep run's binary; the current release build when absent.
    pub ctadl: Option<PathBuf>,
    /// The control run's binary; `ctadl` when absent.
    pub control_ctadl: Option<PathBuf>,
    /// Extra model files for the deep run's index only.
    pub deep_models: Vec<PathBuf>,
    pub memguard: Option<PathBuf>,
    pub mem_cap_gib: u32,
    /// `GHIDRA_HOME` for the runs; without it, import skips native libraries.
    pub ghidra_home: Option<PathBuf>,
    /// Import only an APK's Dex, not its native libraries.
    pub no_native_libs: bool,
    /// `ctadl index -j` for both runs; the serial engine when absent.
    pub index_jobs: Option<usize>,
    pub out: PathBuf,
    /// An earlier output directory (this harness's, or the throwaway baseline script's) to
    /// check the control run against.
    pub compare_to: Option<PathBuf>,
    /// Keep an app's earlier `record.json` instead of measuring it again.
    pub resume: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            suites: Vec::new(),
            suite_model: None,
            taintbench: None,
            taintbench_apks: None,
            apks: Vec::new(),
            query_model: None,
            only: Vec::new(),
            ctadl: None,
            control_ctadl: None,
            deep_models: Vec::new(),
            memguard: None,
            mem_cap_gib: 16,
            ghidra_home: None,
            no_native_libs: false,
            index_jobs: None,
            out: PathBuf::new(),
            compare_to: None,
            resume: false,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Inputs

/// What the input's hash must be, as the list states it.
#[derive(Debug, Clone, PartialEq)]
enum Expected {
    None,
    /// Lowercase hex, as ct-bench's suite lists give it.
    Hex(String),
    /// `sha256-<base64>`, as TaintBench's `app.json` gives it.
    Sri(String),
}

#[derive(Debug, Clone)]
struct App {
    suite: String,
    name: String,
    input: PathBuf,
    model: PathBuf,
    import_flags: Vec<String>,
    expected: Expected,
}

#[derive(Deserialize)]
struct SuiteEntry {
    bench: String,
    path: PathBuf,
    sha256: String,
}

/// The apps of one ct-bench suite list. ct-bench imports these without `-l`.
fn parse_suite_list(text: &str, suite: &str, model: &Path) -> Result<Vec<App>> {
    let entries: Vec<SuiteEntry> = serde_json::from_str(text).context("parsing a suite list")?;
    Ok(entries
        .into_iter()
        .map(|e| App {
            suite: suite.to_string(),
            name: e.bench,
            input: e.path,
            model: model.to_path_buf(),
            import_flags: Vec::new(),
            expected: Expected::Hex(e.sha256.to_ascii_lowercase()),
        })
        .collect())
}

/// TaintBench's apps as ct-bench selects them: every directory with an `app.json` that has
/// no `excluded` key, its APK at `<apks>/<app>.apk`, queried with its own `model.json`.
fn taintbench_apps(apps_dir: &Path, apks: &Path) -> Result<Vec<App>> {
    let mut names: Vec<String> = std::fs::read_dir(apps_dir)
        .with_context(|| format!("reading {}", apps_dir.display()))?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("app.json").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let mut out = Vec::new();
    for name in names {
        let dir = apps_dir.join(&name);
        let meta: Value = serde_json::from_slice(&std::fs::read(dir.join("app.json"))?)
            .with_context(|| format!("parsing {}/app.json", dir.display()))?;
        if meta.get("excluded").is_some() {
            continue;
        }
        let expected = meta["apk"]["sha256"]
            .as_str()
            .map_or(Expected::None, |s| Expected::Sri(s.to_string()));
        out.push(App {
            suite: "taintbench".to_string(),
            input: apks.join(format!("{name}.apk")),
            model: dir.join("model.json"),
            name,
            import_flags: vec!["-l".into(), "apk".into()],
            expected,
        });
    }
    Ok(out)
}

fn single_apk(apk: &Path, model: &Path) -> App {
    let name = apk
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let is_apk = apk
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("apk"));
    App {
        suite: "apk".to_string(),
        name,
        input: apk.to_path_buf(),
        model: model.to_path_buf(),
        import_flags: if is_apk {
            vec!["-l".into(), "apk".into()]
        } else {
            Vec::new()
        },
        expected: Expected::None,
    }
}

fn collect_apps(opts: &Options) -> Result<Vec<App>> {
    let mut apps = Vec::new();
    if !opts.suites.is_empty() {
        let model = opts
            .suite_model
            .as_deref()
            .context("--suite requires --suite-model <file>")?;
        for list in &opts.suites {
            let suite = list
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let text = std::fs::read_to_string(list)
                .with_context(|| format!("reading {}", list.display()))?;
            apps.extend(
                parse_suite_list(&text, &suite, model)
                    .with_context(|| format!("in {}", list.display()))?,
            );
        }
    }
    match (&opts.taintbench, &opts.taintbench_apks) {
        (Some(dir), Some(apks)) => apps.extend(taintbench_apps(dir, apks)?),
        (None, None) => {}
        _ => bail!("--taintbench and --taintbench-apks go together"),
    }
    if !opts.apks.is_empty() {
        let model = opts
            .query_model
            .as_deref()
            .context("--apk requires --query-model <file>")?;
        apps.extend(opts.apks.iter().map(|apk| single_apk(apk, model)));
    }
    if apps.is_empty() {
        bail!("no apps: pass --suite, --taintbench or --apk");
    }
    if !opts.only.is_empty() {
        let selected = |a: &App| {
            opts.only
                .iter()
                .any(|o| *o == a.name || *o == format!("{}/{}", a.suite, a.name))
        };
        for o in &opts.only {
            if !apps
                .iter()
                .any(|a| *o == a.name || *o == format!("{}/{}", a.suite, a.name))
            {
                bail!("--only {o} names no app of the selected suites");
            }
        }
        apps.retain(selected);
    }
    Ok(apps)
}

fn sha256_of(path: &Path) -> Result<[u8; 32]> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher).with_context(|| format!("reading {}", path.display()))?;
    Ok(hasher.finalize().into())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Why `input` cannot be measured: it is missing or its hash is not the one listed.
fn check_input(input: &Path, expected: &Expected) -> Result<Option<String>> {
    if !input.is_file() {
        return Ok(Some(format!("missing input {}", input.display())));
    }
    let actual = match expected {
        Expected::None => return Ok(None),
        // A list that names a hash but leaves it empty must not pass the check vacuously.
        Expected::Hex(want) | Expected::Sri(want) if want.trim().is_empty() => {
            return Ok(Some("the list gives an empty sha256".into()));
        }
        Expected::Hex(_) => hex(&sha256_of(input)?),
        Expected::Sri(_) => format!("sha256-{}", base64(&sha256_of(input)?)),
    };
    let (Expected::Hex(want) | Expected::Sri(want)) = expected else {
        unreachable!()
    };
    Ok((actual != *want).then(|| format!("sha256 mismatch: listed {want}, file has {actual}")))
}

// ---------------------------------------------------------------------------------------------
// Running ctadl

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "snake_case", tag = "status")]
pub(crate) enum Status {
    Ok,
    /// The index exited cleanly without reaching its fixpoint.
    Partial,
    /// The memory guard killed it over the cap.
    Oom,
    Timeout,
    Failed {
        exit: Option<i32>,
    },
}

impl Status {
    fn label(&self) -> String {
        match self {
            Status::Ok => "ok".into(),
            Status::Partial => "partial".into(),
            Status::Oom => "oom".into(),
            Status::Timeout => "timeout".into(),
            Status::Failed { exit: Some(c) } => format!("failed (exit {c})"),
            Status::Failed { exit: None } => "failed (signal)".into(),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct Step {
    #[serde(flatten)]
    pub status: Status,
    pub wall_secs: Option<f64>,
    pub peak_bytes: Option<u64>,
}

/// How the memory guard reports that it killed a run over its cap.
fn killed_over_cap(err: &str) -> bool {
    err.lines()
        .any(|l| l.starts_with("memguard: pid ") && l.contains("killing"))
}

/// How this harness, and the baseline script, record a run killed over its timeout.
fn killed_over_time(err: &str, step: &str) -> bool {
    err.lines().any(|l| {
        (l.starts_with("deep-eval: ") || l.starts_with("run-corpus: "))
            && l.contains(&format!("{step} over "))
    })
}

/// The `real` seconds of `/usr/bin/time` output.
fn real_secs(time: &str) -> Option<f64> {
    time.lines().find_map(|l| {
        let mut words = l.split_whitespace();
        let secs = words.next()?.parse().ok()?;
        (words.next()? == "real").then_some(secs)
    })
}

/// The guard's own peak line, `memguard: peak 2.21 GiB over ...`, in bytes.
fn memguard_peak(err: &str) -> Option<u64> {
    err.lines().find_map(|l| {
        let gib: f64 = l
            .strip_prefix("memguard: peak ")?
            .split_whitespace()
            .next()?
            .parse()
            .ok()?;
        Some((gib * 1024.0 * 1024.0 * 1024.0) as u64)
    })
}

struct Runner {
    env: Vec<(OsString, OsString)>,
    memguard: Option<PathBuf>,
    mem_cap_gib: u32,
}

impl Runner {
    fn new(opts: &Options) -> Result<Self> {
        let home = std::env::var_os("HOME").unwrap_or_default();
        let scratch = opts.out.join("scratch");
        let run_home = opts.out.join("home");
        for d in [&scratch, &run_home] {
            std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
        }
        // The environment ct-bench's runner gives every phase, with its scratch moved here.
        let mut path = OsString::from(&home);
        path.push(
            "/.nix-profile/bin:/nix/var/nix/profiles/default/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        );
        let mut java = OsString::from("-Djava.io.tmpdir=");
        java.push(&scratch);
        let mut env: Vec<(OsString, OsString)> = vec![
            ("PATH".into(), path),
            ("HOME".into(), run_home.into()),
            ("TMPDIR".into(), scratch.into()),
            ("JAVA_TOOL_OPTIONS".into(), java),
            ("LANG".into(), "en_US.UTF-8".into()),
            ("RAYON_NUM_THREADS".into(), "4".into()),
        ];
        if let Some(g) = &opts.ghidra_home {
            env.push(("GHIDRA_HOME".into(), g.into()));
        }
        Ok(Runner {
            env,
            memguard: opts.memguard.clone(),
            mem_cap_gib: opts.mem_cap_gib,
        })
    }

    /// Runs `ctadl args` in `dir`, writing `<name>.out`, `<name>.err` and `<name>.time` there.
    fn run(
        &self,
        dir: &Path,
        name: &str,
        timeout: Duration,
        ctadl: &Path,
        args: &[OsString],
    ) -> Result<Step> {
        std::fs::create_dir_all(dir)?;
        let out_file = dir.join(format!("{name}.out"));
        let err_file = dir.join(format!("{name}.err"));
        let time_file = dir.join(format!("{name}.time"));
        let _ = std::fs::remove_file(&time_file);
        let mut argv = format!("# argv: {}", ctadl.display());
        for a in args {
            argv.push(' ');
            argv.push_str(&a.to_string_lossy());
        }
        std::fs::write(&err_file, format!("{argv}\n"))?;

        let time = Path::new("/usr/bin/time");
        let timed = cfg!(target_os = "macos") && time.is_file();
        let mut inner: Vec<OsString> = Vec::new();
        if timed {
            inner.extend([
                time.into(),
                "-l".into(),
                "-o".into(),
                time_file.clone().into(),
            ]);
        }
        inner.push(ctadl.into());
        inner.extend(args.iter().cloned());
        let mut cmd = match &self.memguard {
            Some(guard) => {
                let mut c = Command::new(guard);
                c.arg(self.mem_cap_gib.to_string()).args(&inner);
                c
            }
            None => {
                let mut c = Command::new(&inner[0]);
                c.args(&inner[1..]);
                c
            }
        };
        cmd.current_dir(dir)
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(File::create(&out_file)?)
            .stderr(OpenOptions::new().append(true).open(&err_file)?);
        let start = Instant::now();
        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawning `ctadl {name}`"))?;
        let status: Option<ExitStatus> = loop {
            if let Some(s) = child.try_wait()? {
                break Some(s);
            }
            if start.elapsed() > timeout {
                kill_tree(child.id(), &err_file, name, timeout)?;
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(500));
        };
        let elapsed = start.elapsed().as_secs_f64();
        let err = std::fs::read_to_string(&err_file).unwrap_or_default();
        let time_text = std::fs::read_to_string(&time_file).unwrap_or_default();
        let status = match status {
            None => Status::Timeout,
            Some(_) if killed_over_cap(&err) => Status::Oom,
            Some(s) if s.success() => Status::Ok,
            Some(s) => Status::Failed { exit: s.code() },
        };
        Ok(Step {
            status,
            wall_secs: real_secs(&time_text).or(Some(elapsed)),
            peak_bytes: peak_bytes(&time_text).or_else(|| memguard_peak(&err)),
        })
    }
}

/// Every descendant of `root`, by parent, then `root`.
fn tree_pids(root: u32) -> Vec<u32> {
    let mut pids = Vec::new();
    let mut frontier = vec![root];
    while let Some(p) = frontier.pop() {
        let children = Command::new("/usr/bin/pgrep")
            .args(["-P", &p.to_string()])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        for c in children.split_whitespace().filter_map(|c| c.parse().ok()) {
            pids.push(c);
            frontier.push(c);
        }
    }
    pids.push(root);
    pids
}

/// Kills the process tree this harness started for one step, logging what it kills.
fn kill_tree(root: u32, err_file: &Path, name: &str, timeout: Duration) -> Result<()> {
    let pids: Vec<String> = tree_pids(root).iter().map(u32::to_string).collect();
    let mut log = OpenOptions::new().append(true).open(err_file)?;
    writeln!(
        log,
        "deep-eval: {name} over {}s; killing {}",
        timeout.as_secs(),
        pids.join(" ")
    )?;
    if let Ok(ps) = Command::new("/bin/ps")
        .args(["-o", "pid,ppid,etime,command", "-p", &pids.join(",")])
        .output()
    {
        log.write_all(&ps.stdout)?;
    }
    let _ = Command::new("/bin/kill").arg("-9").args(&pids).status();
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Reading the outputs

/// `profile.json` relations reported per run.
pub(crate) const RELATIONS: [&str; 9] = [
    "locals",
    "summary",
    "assign_like",
    "paths",
    "deep_out",
    "deep_summary",
    "deep_assign",
    "site_out",
    "deep_under",
];

/// Counts of `locals` rows with a site source, and the most sites in one function. The
/// profile writes them only when `deep_assign` is non-empty.
pub(crate) const SITE_COUNTS: [&str; 3] = [
    "site_source_locals_always",
    "site_source_locals_conditional",
    "max_sites_per_function",
];

/// Conditional inputs skipped, and redundant deep rows.
pub(crate) const SKIP_COUNTS: [&str; 4] = [
    "deep_skip_calls",
    "deep_skip_matches",
    "deep_out_subsumed",
    "deep_summary_subsumed",
];

/// Whether the profile reached its fixpoint, and every count above, `None` when absent.
fn read_counts(profile: &Value) -> (Option<bool>, BTreeMap<String, Option<u64>>) {
    let relations = &profile["relations"];
    let mut counts = BTreeMap::new();
    for key in RELATIONS {
        counts.insert(key.to_string(), relations[key].as_u64());
    }
    // A counter is a top-level key of the profile; a relation of that name serves as well.
    let counter = |key: &str| profile[key].as_u64().or_else(|| relations[key].as_u64());
    let no_sites = relations["deep_assign"].as_u64() == Some(0);
    for key in SITE_COUNTS {
        // Written only when there are sites, so with none they are zero, not unknown.
        let v = counter(key).or(no_sites.then_some(0));
        counts.insert(key.to_string(), v);
    }
    for key in SKIP_COUNTS {
        counts.insert(key.to_string(), counter(key));
    }
    (profile["reached_fixpoint"].as_bool(), counts)
}

/// The relations whose rows the profile checks per function against a bound, under
/// `deep_bounds`.
pub(crate) const BOUNDS: [&str; 3] = ["deep_assign", "site_out", "deep_out"];

/// One check of `deep_bounds`: how many functions have a row, and how many exceed their bound.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct Bound {
    pub functions: u64,
    pub violations: u64,
    /// The function with the largest rows-to-bound ratio.
    pub worst: Option<Worst>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct Worst {
    pub function: String,
    pub rows: u64,
    pub bound: u64,
}

/// Every check of [`BOUNDS`] the profile has; none for a run without deep reads.
fn read_bounds(profile: &Value) -> BTreeMap<String, Bound> {
    let mut out = BTreeMap::new();
    for key in BOUNDS {
        let b = &profile["deep_bounds"][key];
        let (Some(functions), Some(violations)) =
            (b["functions"].as_u64(), b["violations"].as_u64())
        else {
            continue;
        };
        let w = &b["worst"];
        let worst = match (
            w["function"].as_str(),
            w["rows"].as_u64(),
            w["bound"].as_u64(),
        ) {
            (Some(function), Some(rows), Some(bound)) => Some(Worst {
                function: function.to_string(),
                rows,
                bound,
            }),
            _ => None,
        };
        out.insert(
            key.to_string(),
            Bound {
                functions,
                violations,
                worst,
            },
        );
    }
    out
}

/// A relation's rows in the two runs.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct Growth {
    pub relation: String,
    pub control: u64,
    pub deep: u64,
}

/// How many relations [`relation_growth`] keeps.
const GROWTH_KEPT: usize = 5;

/// The relations of the two profiles that gained the most rows from `control` to `deep`, most
/// first, at most [`GROWTH_KEPT`].
fn relation_growth(control: &Value, deep: &Value) -> Vec<Growth> {
    let rows = |p: &Value, k: &str| p["relations"][k].as_u64().unwrap_or(0);
    let mut grew: Vec<Growth> = deep["relations"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| Growth {
            relation: k.clone(),
            control: rows(control, k),
            deep: rows(deep, k),
        })
        .filter(|g| g.deep > g.control)
        .collect();
    grew.sort_by(|a, b| {
        (b.deep - b.control)
            .cmp(&(a.deep - a.control))
            .then_with(|| a.relation.cmp(&b.relation))
    });
    grew.truncate(GROWTH_KEPT);
    grew
}

fn read_json(path: &Path) -> Result<Value> {
    serde_json::from_slice(
        &std::fs::read(path).with_context(|| format!("reading {}", path.display()))?,
    )
    .with_context(|| format!("parsing {}", path.display()))
}

/// Result count by rule id.
fn findings_by_rule(sarif: &Value) -> BTreeMap<String, usize> {
    let mut by_rule = BTreeMap::new();
    for run in sarif["runs"].as_array().into_iter().flatten() {
        for r in run["results"].as_array().into_iter().flatten() {
            let rule = r["ruleId"].as_str().unwrap_or("?").to_string();
            *by_rule.entry(rule).or_insert(0) += 1;
        }
    }
    by_rule
}

/// The SARIF's results as a multiset, each in a canonical form that two runs over different
/// stores agree on: logical locations by name rather than by index, object keys sorted, and
/// the store and input directories replaced by placeholders. Invocation metadata and result
/// order do not enter.
fn normalized_findings(sarif: &Value) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for run in sarif["runs"].as_array().into_iter().flatten() {
        let mut prefixes: Vec<String> = Vec::new();
        for inv in run["invocations"].as_array().into_iter().flatten() {
            let args: Vec<&str> = inv["arguments"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if let Some(i) = args.iter().position(|a| *a == "--store")
                && let Some(store) = args.get(i + 1)
            {
                prefixes.push(store.to_string());
            }
        }
        if let Some(bases) = run["originalUriBaseIds"].as_object() {
            for base in bases.values() {
                if let Some(uri) = base["uri"].as_str() {
                    prefixes.push(uri.to_string());
                    if let Some(p) = uri.strip_prefix("file://") {
                        prefixes.push(p.to_string());
                    }
                }
            }
        }
        prefixes.retain(|p| !p.is_empty());
        prefixes.sort_by_key(|p| std::cmp::Reverse(p.len()));
        let locs = run["logicalLocations"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for r in run["results"].as_array().into_iter().flatten() {
            let canon = canonical(r, &locs, &prefixes, false);
            *out.entry(canon.to_string()).or_insert(0) += 1;
        }
    }
    out
}

fn canonical(v: &Value, locs: &[Value], prefixes: &[String], in_logical: bool) -> Value {
    match v {
        Value::Object(map) => {
            // A reference into the run's logical locations: replace it by what it names.
            if in_logical
                && let Some(target) = map
                    .get("index")
                    .and_then(Value::as_u64)
                    .and_then(|i| locs.get(i as usize))
            {
                let mut named = target.clone();
                if let Value::Object(m) = &mut named {
                    m.remove("index");
                    m.remove("parentIndex");
                }
                return canonical(&named, locs, prefixes, false);
            }
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut sorted = serde_json::Map::new();
            for k in keys {
                let child = canonical(&map[k], locs, prefixes, k == "logicalLocations");
                sorted.insert(k.clone(), child);
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|i| canonical(i, locs, prefixes, in_logical))
                .collect(),
        ),
        Value::String(s) => {
            let mut s = s.clone();
            for p in prefixes {
                s = s.replace(p.as_str(), "<store>");
            }
            Value::String(s)
        }
        other => other.clone(),
    }
}

/// Whether two outputs agree.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "snake_case", tag = "result")]
pub(crate) enum Same {
    Identical,
    Different { detail: String },
    NotCompared { why: String },
}

impl Same {
    fn label(&self) -> String {
        match self {
            Same::Identical => "IDENTICAL".into(),
            Same::Different { detail } if detail.is_empty() => "DIFFERENT".into(),
            Same::Different { detail } => format!("DIFFERENT ({detail})"),
            Same::NotCompared { why } => format!("n/a ({why})"),
        }
    }
}

/// The findings of `x` that `y` lacks, each with how many more times `x` has it.
fn only_in(x: &BTreeMap<String, usize>, y: &BTreeMap<String, usize>) -> Vec<(String, usize)> {
    x.iter()
        .filter_map(|(k, n)| {
            let m = y.get(k).copied().unwrap_or(0);
            (*n > m).then(|| (k.clone(), n - m))
        })
        .collect()
}

fn total(v: &[(String, usize)]) -> usize {
    v.iter().map(|(_, n)| n).sum()
}

/// How the findings of a later run differ from an earlier one's, as multisets, over every
/// rule and per rule.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub(crate) struct Delta {
    /// Findings only the later run has.
    pub gained: usize,
    /// Findings only the earlier run has.
    pub lost: usize,
    /// `[gained, lost]` by rule id, for the rules that differ.
    #[serde(default)]
    pub by_rule: BTreeMap<String, [usize; 2]>,
}

/// The rule whose tainted paths are the findings proper; the other rules list sources, sinks
/// and the like.
pub(crate) const TAINTED_PATH_RULE: &str = "C0001.tainted-path";

impl Delta {
    /// `[gained, lost]` of one rule.
    pub(crate) fn of_rule(&self, rule: &str) -> [usize; 2] {
        self.by_rule.get(rule).copied().unwrap_or_default()
    }
}

fn findings_delta(earlier: &BTreeMap<String, usize>, later: &BTreeMap<String, usize>) -> Delta {
    let gained = only_in(later, earlier);
    let lost = only_in(earlier, later);
    let mut by_rule: BTreeMap<String, [usize; 2]> = BTreeMap::new();
    for (side, rows) in [(0, &gained), (1, &lost)] {
        for (row, n) in rows {
            // Each key is a canonical SARIF result.
            let rule = serde_json::from_str::<Value>(row)
                .ok()
                .and_then(|v| v["ruleId"].as_str().map(str::to_string))
                .unwrap_or_else(|| "?".into());
            by_rule.entry(rule).or_default()[side] += n;
        }
    }
    Delta {
        gained: total(&gained),
        lost: total(&lost),
        by_rule,
    }
}

/// Compares two findings multisets, writing what differs (a sample per side) to `report`.
fn compare_findings(
    a: &BTreeMap<String, usize>,
    b: &BTreeMap<String, usize>,
    names: (&str, &str),
    report: Option<&Path>,
) -> Same {
    let only_a = only_in(a, b);
    let only_b = only_in(b, a);
    if only_a.is_empty() && only_b.is_empty() {
        return Same::Identical;
    }
    if let Some(report) = report {
        let mut text = String::new();
        for (side, rows) in [(names.0, &only_a), (names.1, &only_b)] {
            text.push_str(&format!("only in {side}: {}\n", total(rows)));
            for (row, n) in rows.iter().take(20) {
                text.push_str(&format!("  {n}x {row}\n"));
            }
        }
        let _ = std::fs::write(report, text);
    }
    Same::Different {
        detail: format!(
            "{} only in {}, {} only in {}",
            total(&only_a),
            names.0,
            total(&only_b),
            names.1
        ),
    }
}

/// The apparent bytes of every file under `dir`.
fn dir_bytes(dir: &Path) -> Result<u64> {
    let mut total = 0;
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.is_dir() {
            total += dir_bytes(&entry.path())?;
        } else {
            total += meta.len();
        }
    }
    Ok(total)
}

// ---------------------------------------------------------------------------------------------
// The cost budget

/// The deep run's peak footprint may be at most this many times the import's bytes.
pub(crate) const PEAK_PER_IMPORT_BYTE: f64 = 100.0;
/// ... and at most this multiple of the control's peak,
pub(crate) const PEAK_RATIO: f64 = 1.25;
/// ... and its index wall time at most this multiple of the control's.
pub(crate) const WALL_RATIO: f64 = 1.5;
/// Differences from the control smaller than these pass the two relative limits, so a small
/// app is not judged on noise.
pub(crate) const PEAK_NOISE_BYTES: u64 = 200_000_000;
pub(crate) const WALL_NOISE_SECS: f64 = 10.0;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Cost {
    pub peak_bytes: u64,
    pub index_secs: f64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Limit {
    Pass,
    Fail,
    /// The control is already over the absolute limit, so it does not judge the deep run.
    NotJudged,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct CostVerdict {
    /// Deep over control; `None` when the control's is zero.
    pub peak_ratio: Option<f64>,
    pub wall_ratio: Option<f64>,
    pub control_over_absolute: bool,
    pub absolute: Limit,
    pub peak: Limit,
    pub wall: Limit,
}

impl CostVerdict {
    pub(crate) fn pass(&self) -> bool {
        [self.absolute, self.peak, self.wall]
            .iter()
            .all(|l| *l != Limit::Fail)
    }
}

/// Judges the deep run's index against the control's and the import's size.
pub(crate) fn judge_cost(import_bytes: u64, control: Cost, deep: Cost) -> CostVerdict {
    let absolute_limit = PEAK_PER_IMPORT_BYTE * import_bytes as f64;
    let control_over_absolute = control.peak_bytes as f64 > absolute_limit;
    let absolute = if control_over_absolute {
        Limit::NotJudged
    } else if deep.peak_bytes as f64 <= absolute_limit {
        Limit::Pass
    } else {
        Limit::Fail
    };
    let peak_ok = deep.peak_bytes as f64 <= PEAK_RATIO * control.peak_bytes as f64
        || deep.peak_bytes.saturating_sub(control.peak_bytes) < PEAK_NOISE_BYTES;
    let wall_ok = deep.index_secs <= WALL_RATIO * control.index_secs
        || deep.index_secs - control.index_secs < WALL_NOISE_SECS;
    let verdict = |ok: bool| if ok { Limit::Pass } else { Limit::Fail };
    CostVerdict {
        peak_ratio: (control.peak_bytes > 0)
            .then(|| deep.peak_bytes as f64 / control.peak_bytes as f64),
        wall_ratio: (control.index_secs > 0.0).then(|| deep.index_secs / control.index_secs),
        control_over_absolute,
        absolute,
        peak: verdict(peak_ok),
        wall: verdict(wall_ok),
    }
}

// ---------------------------------------------------------------------------------------------
// One app

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct RunRecord {
    pub binary: PathBuf,
    pub index: Step,
    pub reached_fixpoint: Option<bool>,
    pub query: Option<Step>,
    /// Every count of [`RELATIONS`], [`SITE_COUNTS`] and [`SKIP_COUNTS`], `None` when absent.
    pub counts: BTreeMap<String, Option<u64>>,
    /// The profile's per-function bound checks, by relation; empty without deep reads.
    #[serde(default)]
    pub bounds: BTreeMap<String, Bound>,
    pub findings_by_rule: BTreeMap<String, usize>,
}

impl RunRecord {
    /// Indexed to a fixpoint, so its index can be compared and its cost judged.
    fn complete(&self) -> bool {
        self.index.status == Status::Ok && self.reached_fixpoint != Some(false)
    }
}

/// The control run checked against an earlier output directory.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct CompareRecord {
    pub baseline: Option<PathBuf>,
    /// `ok`, `missing`, `oom`, `timeout`, `error` or `partial`.
    pub baseline_status: String,
    pub index: Same,
    /// The control's findings against the baseline's.
    pub findings: Same,
    #[serde(default)]
    pub findings_delta: Option<Delta>,
    /// The deep run's findings against the baseline's.
    #[serde(default)]
    pub deep_findings: Option<Same>,
    #[serde(default)]
    pub deep_findings_delta: Option<Delta>,
}

impl CompareRecord {
    /// Whether the control reproduces the baseline: the same index and the same findings.
    fn verdict(&self) -> Reproduced {
        match (&self.index, &self.findings) {
            (Same::Identical, Same::Identical) => Reproduced::Yes,
            (Same::Different { .. }, _) | (_, Same::Different { .. }) => Reproduced::No,
            _ => Reproduced::Unverified,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Reproduced {
    Yes,
    No,
    /// A side is missing, or did not complete.
    Unverified,
}

impl Reproduced {
    fn label(self) -> &'static str {
        match self {
            Reproduced::Yes => "IDENTICAL",
            Reproduced::No => "FAIL",
            Reproduced::Unverified => "unverified",
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub(crate) struct AppRecord {
    pub suite: String,
    pub app: String,
    pub input: PathBuf,
    pub model: PathBuf,
    /// Why the app was not measured: a missing input or a hash mismatch.
    pub skipped: Option<String>,
    /// An error of the harness itself.
    pub error: Option<String>,
    pub import: Option<Step>,
    pub import_bytes: Option<u64>,
    pub control: Option<RunRecord>,
    pub deep: Option<RunRecord>,
    pub index_diff: Option<Same>,
    pub findings_diff: Option<Same>,
    pub cost: Option<CostVerdict>,
    /// The relations that gained the most rows from the control's index to the deep one's.
    #[serde(default)]
    pub grew: Vec<Growth>,
    pub compare: Option<CompareRecord>,
}

struct Ctx<'a> {
    opts: &'a Options,
    runner: Runner,
    ctadl: PathBuf,
    control_ctadl: PathBuf,
}

fn app_dir(out: &Path, app: &App) -> PathBuf {
    out.join("apps")
        .join(&app.suite)
        .join(slug(Path::new(&app.name)))
}

fn measure_app(ctx: &Ctx<'_>, app: &App, dir: &Path) -> AppRecord {
    let mut rec = AppRecord {
        suite: app.suite.clone(),
        app: app.name.clone(),
        input: app.input.clone(),
        model: app.model.clone(),
        ..Default::default()
    };
    if let Err(err) = measure_into(ctx, app, dir, &mut rec) {
        rec.error = Some(format!("{err:#}"));
    }
    rec
}

fn measure_into(ctx: &Ctx<'_>, app: &App, dir: &Path, rec: &mut AppRecord) -> Result<()> {
    if let Some(why) = check_input(&app.input, &app.expected)? {
        rec.skipped = Some(why);
        return Ok(());
    }
    let store = dir.join("store");
    let os = |s: &str| OsString::from(s);
    let mut import_args = vec![
        os("--store"),
        store.clone().into(),
        os("import"),
        os("-j"),
        os("1"),
    ];
    import_args.extend(app.import_flags.iter().map(OsString::from));
    if ctx.opts.no_native_libs {
        import_args.push(os("--no-native-libs"));
    }
    import_args.extend([os("-n"), os(IMPORT_NAME), app.input.clone().into()]);
    let import = ctx.runner.run(
        dir,
        "import",
        IMPORT_TIMEOUT,
        &ctx.control_ctadl,
        &import_args,
    )?;
    let imported = import.status == Status::Ok;
    rec.import = Some(import);
    if !imported {
        return Ok(());
    }
    rec.import_bytes = Some(dir_bytes(&store.join("imports"))?);

    let mut control = measure_run(ctx, app, dir, "control", &ctx.control_ctadl, &[])?;
    let mut deep = measure_run(ctx, app, dir, "deep", &ctx.ctadl, &ctx.opts.deep_models)?;

    let index_of = |run: &str| store.join("projects").join(run).join("index");
    rec.index_diff = Some(if control.complete() && deep.complete() {
        diff_index(
            ctx,
            dir,
            "diff-index",
            &index_of("control"),
            &index_of("deep"),
        )?
    } else {
        Same::NotCompared {
            why: "an index did not complete".into(),
        }
    });
    let sarif = |run: &str| dir.join(run).join("results.sarif");
    let findings = |run: &RunRecord, name: &str| -> Result<Option<BTreeMap<String, usize>>> {
        match &run.query {
            Some(q) if q.status == Status::Ok => {
                Ok(Some(normalized_findings(&read_json(&sarif(name))?)))
            }
            _ => Ok(None),
        }
    };
    let control_findings = findings(&control, "control")?;
    let deep_findings = findings(&deep, "deep")?;
    rec.findings_diff = Some(match (&control_findings, &deep_findings) {
        (Some(a), Some(b)) => compare_findings(
            a,
            b,
            ("control", "deep"),
            Some(&dir.join("findings-diff.txt")),
        ),
        _ => Same::NotCompared {
            why: "a query did not complete".into(),
        },
    });

    let profile_of = |run: &str| index_of(run).join("profile.json");
    if profile_of("control").is_file() && profile_of("deep").is_file() {
        rec.grew = relation_growth(
            &read_json(&profile_of("control"))?,
            &read_json(&profile_of("deep"))?,
        );
    }

    if control.complete() && deep.complete() {
        let cost = |r: &RunRecord| -> Option<Cost> {
            Some(Cost {
                peak_bytes: r.index.peak_bytes?,
                index_secs: r.index.wall_secs?,
            })
        };
        if let (Some(c), Some(d), Some(bytes)) = (cost(&control), cost(&deep), rec.import_bytes) {
            rec.cost = Some(judge_cost(bytes, c, d));
        }
    }

    if let Some(root) = &ctx.opts.compare_to {
        rec.compare = Some(compare_to_baseline(
            ctx,
            root,
            app,
            dir,
            &control,
            &index_of("control"),
            control_findings.as_ref(),
            deep_findings.as_ref(),
        )?);
    }
    // The paths recorded are the copies the runs used.
    control.binary = ctx.control_ctadl.clone();
    deep.binary = ctx.ctadl.clone();
    rec.control = Some(control);
    rec.deep = Some(deep);
    Ok(())
}

fn measure_run(
    ctx: &Ctx<'_>,
    app: &App,
    dir: &Path,
    run: &str,
    ctadl: &Path,
    extra_models: &[PathBuf],
) -> Result<RunRecord> {
    let store = dir.join("store");
    let run_dir = dir.join(run);
    let os = |s: &str| OsString::from(s);
    let mut index_args = vec![
        os("--store"),
        store.clone().into(),
        os("index"),
        os(run),
        os(IMPORT_NAME),
        os("-m"),
        app.model.clone().into(),
    ];
    for m in extra_models {
        index_args.extend([os("-m"), m.clone().into()]);
    }
    if let Some(j) = ctx.opts.index_jobs {
        index_args.extend([os("-j"), os(&j.to_string())]);
    }
    let mut index = ctx
        .runner
        .run(&run_dir, "index", INDEX_TIMEOUT, ctadl, &index_args)?;
    let profile = store
        .join("projects")
        .join(run)
        .join("index")
        .join("profile.json");
    let profile = if profile.is_file() {
        read_json(&profile)?
    } else {
        Value::Null
    };
    let (reached_fixpoint, counts) = read_counts(&profile);
    if index.status == Status::Ok && reached_fixpoint == Some(false) {
        index.status = Status::Partial;
    }
    let mut rec = RunRecord {
        binary: ctadl.to_path_buf(),
        index,
        reached_fixpoint,
        query: None,
        counts,
        bounds: read_bounds(&profile),
        findings_by_rule: BTreeMap::new(),
    };
    if !matches!(rec.index.status, Status::Ok | Status::Partial) {
        return Ok(rec);
    }
    let sarif = run_dir.join("results.sarif");
    let query_args = vec![
        os("--store"),
        store.into(),
        os("query"),
        os(run),
        os("-m"),
        app.model.clone().into(),
        os("-o"),
        sarif.clone().into(),
    ];
    let query = ctx
        .runner
        .run(&run_dir, "query", QUERY_TIMEOUT, ctadl, &query_args)?;
    if query.status == Status::Ok {
        rec.findings_by_rule = findings_by_rule(&read_json(&sarif)?);
    }
    rec.query = Some(query);
    Ok(rec)
}

/// `ctadl diff-index a b` with the deep run's binary, which exits 0 when they are the same
/// and 1 when not.
fn diff_index(ctx: &Ctx<'_>, dir: &Path, name: &str, a: &Path, b: &Path) -> Result<Same> {
    let args = vec![OsString::from("diff-index"), a.into(), b.into()];
    let step = ctx.runner.run(dir, name, DIFF_TIMEOUT, &ctx.ctadl, &args)?;
    let out = std::fs::read_to_string(dir.join(format!("{name}.out"))).unwrap_or_default();
    let first = out.lines().next().unwrap_or_default();
    Ok(match step.status {
        Status::Ok if first.starts_with("IDENTICAL") => Same::Identical,
        Status::Failed { exit: Some(1) } if first.starts_with("DIFFERENT") => Same::Different {
            detail: first
                .trim_start_matches("DIFFERENT")
                .trim_start_matches(':')
                .trim()
                .to_string(),
        },
        other => Same::NotCompared {
            why: format!("diff-index {}; see {name}.err", other.label()),
        },
    })
}

/// Where an earlier output directory keeps an app's no-deep index and SARIF: this harness's
/// layout (`store/projects/control/index`, `control/`) or the baseline script's
/// (`store/projects/app/index`, files at the app's top level).
struct Baseline {
    dir: PathBuf,
    index: PathBuf,
    sarif: PathBuf,
    index_err: PathBuf,
}

fn find_baseline(root: &Path, suite: &str, app: &str) -> Option<Baseline> {
    let apps = root.join("apps");
    let names = [app.to_string(), slug(Path::new(app))];
    let direct = names
        .iter()
        .map(|n| apps.join(suite).join(n))
        .find(|d| d.is_dir());
    // The same app under another suite name, e.g. a single APK the baseline filed by hand.
    let dir = direct.or_else(|| {
        let mut found: Vec<PathBuf> = std::fs::read_dir(&apps)
            .ok()?
            .filter_map(|e| e.ok())
            .flat_map(|e| names.iter().map(move |n| e.path().join(n)))
            .filter(|d| d.is_dir())
            .collect();
        found.dedup();
        (found.len() == 1).then(|| found.remove(0))
    })?;
    let ours = dir.join("control");
    Some(if ours.is_dir() {
        Baseline {
            index: dir.join("store/projects/control/index"),
            sarif: ours.join("results.sarif"),
            index_err: ours.join("index.err"),
            dir,
        }
    } else {
        Baseline {
            index: dir.join("store/projects/app/index"),
            sarif: dir.join("results.sarif"),
            index_err: dir.join("index.err"),
            dir,
        }
    })
}

fn baseline_status(b: &Baseline) -> String {
    let profile = b.index.join("profile.json");
    if profile.is_file() {
        return match read_json(&profile).map(|p| p["reached_fixpoint"].as_bool()) {
            Ok(Some(false)) => "partial",
            _ => "ok",
        }
        .into();
    }
    match std::fs::read_to_string(&b.index_err) {
        Ok(err) if killed_over_cap(&err) => "oom",
        Ok(err) if killed_over_time(&err, "index") => "timeout",
        Ok(_) => "error",
        Err(_) => "missing",
    }
    .into()
}

fn compare_to_baseline(
    ctx: &Ctx<'_>,
    root: &Path,
    app: &App,
    dir: &Path,
    control: &RunRecord,
    control_index: &Path,
    control_findings: Option<&BTreeMap<String, usize>>,
    deep_findings: Option<&BTreeMap<String, usize>>,
) -> Result<CompareRecord> {
    let not = |why: &str| Same::NotCompared { why: why.into() };
    let Some(base) = find_baseline(root, &app.suite, &app.name) else {
        return Ok(CompareRecord {
            baseline: None,
            baseline_status: "missing".into(),
            index: not("no baseline"),
            findings: not("no baseline"),
            findings_delta: None,
            deep_findings: None,
            deep_findings_delta: None,
        });
    };
    let status = baseline_status(&base);
    let index = if status != "ok" {
        not(&format!("baseline {status}"))
    } else if !control.complete() {
        not(&format!("control {}", control.index.status.label()))
    } else {
        diff_index(ctx, dir, "compare-diff-index", &base.index, control_index)?
    };
    let mut rec = CompareRecord {
        baseline: Some(base.dir.clone()),
        baseline_status: status,
        index,
        findings: not("not compared"),
        findings_delta: None,
        deep_findings: None,
        deep_findings_delta: None,
    };
    compare_baseline_findings(&base, dir, control_findings, deep_findings, &mut rec)?;
    Ok(rec)
}

/// Each run's findings against the baseline's: whether they are the same, and how many each
/// gained and lost.
fn compare_baseline_findings(
    base: &Baseline,
    dir: &Path,
    control_findings: Option<&BTreeMap<String, usize>>,
    deep_findings: Option<&BTreeMap<String, usize>>,
    rec: &mut CompareRecord,
) -> Result<()> {
    let not = |why: &str| Same::NotCompared { why: why.into() };
    let base_findings = if base.sarif.is_file() {
        Some(normalized_findings(&read_json(&base.sarif)?))
    } else {
        None
    };
    let against = |run: &str, ours: Option<&BTreeMap<String, usize>>, report: &str| match (
        &base_findings,
        ours,
    ) {
        (None, _) => (not("no baseline SARIF"), None),
        (_, None) => (not(&format!("no {run} SARIF")), None),
        (Some(base), Some(ours)) => (
            compare_findings(base, ours, ("baseline", run), Some(&dir.join(report))),
            Some(findings_delta(base, ours)),
        ),
    };
    (rec.findings, rec.findings_delta) =
        against("control", control_findings, "compare-findings-diff.txt");
    let (deep, deep_delta) = against("deep", deep_findings, "compare-deep-findings-diff.txt");
    rec.deep_findings = Some(deep);
    rec.deep_findings_delta = deep_delta;
    Ok(())
}

/// Redoes a kept record's findings comparisons from the SARIF files its runs left, so a record
/// written by an earlier version of this harness is reported in full.
fn refresh_findings(opts: &Options, app: &App, dir: &Path, rec: &mut AppRecord) -> Result<()> {
    let findings =
        |run: &Option<RunRecord>, name: &str| -> Result<Option<BTreeMap<String, usize>>> {
            match run.as_ref().and_then(|r| r.query.as_ref()) {
                Some(q) if q.status == Status::Ok => Ok(Some(normalized_findings(&read_json(
                    &dir.join(name).join("results.sarif"),
                )?))),
                _ => Ok(None),
            }
        };
    let control = findings(&rec.control, "control")?;
    let deep = findings(&rec.deep, "deep")?;
    if let (Some(root), Some(compare)) = (&opts.compare_to, rec.compare.as_mut())
        && let Some(base) = find_baseline(root, &app.suite, &app.name)
    {
        compare_baseline_findings(&base, dir, control.as_ref(), deep.as_ref(), compare)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The table

fn count(v: Option<u64>) -> String {
    v.map_or_else(|| "n/a".to_string(), |n| n.to_string())
}

fn ratio(v: Option<f64>) -> String {
    v.map_or_else(|| "n/a".to_string(), |r| format!("{r:.2}x"))
}

fn secs(v: Option<f64>) -> String {
    v.map_or_else(|| "n/a".to_string(), |s| format!("{s:.1}"))
}

fn mb(v: Option<u64>) -> String {
    v.map_or_else(|| "n/a".to_string(), |b| format!("{:.0}", b as f64 / 1e6))
}

/// `part / whole (p%)`.
fn share(part: Option<u64>, whole: Option<u64>) -> String {
    match (part, whole) {
        (Some(p), Some(w)) if w > 0 => format!("{p} / {w} ({:.1}%)", 100.0 * p as f64 / w as f64),
        (Some(p), Some(w)) => format!("{p} / {w}"),
        _ => "n/a".into(),
    }
}

/// `before → after (+p%)`.
fn growth(before: Option<u64>, after: Option<u64>) -> String {
    match (before, after) {
        (Some(b), Some(a)) if b > 0 => {
            format!(
                "{b} → {a} ({:+.2}%)",
                100.0 * (a as f64 - b as f64) / b as f64
            )
        }
        (Some(b), Some(a)) => format!("{b} → {a}"),
        _ => "n/a".into(),
    }
}

fn delta(d: &Delta) -> String {
    format!("+{} / -{}", d.gained, d.lost)
}

fn tainted_paths(d: &Delta) -> String {
    let [g, l] = d.of_rule(TAINTED_PATH_RULE);
    format!("+{g} / -{l}")
}

fn limit(l: Option<Limit>) -> &'static str {
    match l {
        Some(Limit::Pass) => "pass",
        Some(Limit::Fail) => "FAIL",
        Some(Limit::NotJudged) => "n/j (control over)",
        None => "n/a",
    }
}

/// A table cell's text, with what would end the cell escaped.
fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

/// A Markdown table; the columns marked `true` are numbers, aligned right.
fn md_table(header: &[(&str, bool)], rows: &[Vec<String>]) -> String {
    let mut out = format!(
        "| {} |\n|{}\n",
        header
            .iter()
            .map(|(h, _)| *h)
            .collect::<Vec<_>>()
            .join(" | "),
        header
            .iter()
            .map(|(_, num)| if *num { " ---: |" } else { " --- |" })
            .collect::<String>()
    );
    for row in rows {
        out.push_str(&format!("| {} |\n", row.join(" | ")));
    }
    out
}

fn name(r: &AppRecord) -> String {
    format!("{}/{}", r.suite, r.app)
}

fn runs(r: &AppRecord) -> impl Iterator<Item = (&'static str, &RunRecord)> {
    [("control", &r.control), ("deep", &r.deep)]
        .into_iter()
        .filter_map(|(n, run)| run.as_ref().map(|run| (n, run)))
}

/// Steps, times and peaks: one row per run, or one saying why an app has none.
fn runs_table(records: &[AppRecord]) -> String {
    let header = [
        ("app", false),
        ("run", false),
        ("index", false),
        ("fixpoint", false),
        ("index s", true),
        ("index peak MB", true),
        ("peak/import", true),
        ("query", false),
        ("query s", true),
        ("query peak MB", true),
        ("findings by rule", false),
    ];
    let mut rows = Vec::new();
    for r in records {
        if let Some(why) = &r.skipped {
            rows.push(vec![name(r), "-".into(), cell(&format!("skipped: {why}"))]);
            continue;
        }
        if let Some(import) = r.import.as_ref().filter(|i| i.status != Status::Ok) {
            rows.push(vec![name(r), "import".into(), import.status.label()]);
        }
        for (run_name, run) in runs(r) {
            rows.push(vec![
                name(r),
                run_name.into(),
                run.index.status.label(),
                match run.reached_fixpoint {
                    Some(true) => "yes".into(),
                    Some(false) => "no".into(),
                    None => "n/a".into(),
                },
                secs(run.index.wall_secs),
                mb(run.index.peak_bytes),
                ratio(
                    run.index
                        .peak_bytes
                        .zip(r.import_bytes.filter(|b| *b > 0))
                        .map(|(p, i)| p as f64 / i as f64),
                ),
                run.query
                    .as_ref()
                    .map_or("not run".into(), |q| q.status.label()),
                secs(run.query.as_ref().and_then(|q| q.wall_secs)),
                mb(run.query.as_ref().and_then(|q| q.peak_bytes)),
                if run.findings_by_rule.is_empty() {
                    "-".into()
                } else {
                    run.findings_by_rule
                        .iter()
                        .map(|(rule, n)| format!("{rule}={n}"))
                        .collect::<Vec<_>>()
                        .join(" ")
                },
            ]);
        }
        if let Some(err) = &r.error {
            rows.push(vec![name(r), "-".into(), cell(&format!("error: {err}"))]);
        }
    }
    md_table(&header, &rows)
}

/// Relation sizes and deep-read counters, one row per run; redundant rows against their
/// relation's total.
fn counts_table(records: &[AppRecord]) -> String {
    let mut header: Vec<(&str, bool)> = vec![("app", false), ("run", false)];
    header.extend(RELATIONS.iter().map(|k| (*k, true)));
    header.extend(SITE_COUNTS.iter().map(|k| (*k, true)));
    header.extend([
        ("deep_skip_calls", true),
        ("deep_skip_matches", true),
        ("deep_out_subsumed / deep_out", true),
        ("deep_summary_subsumed / deep_summary", true),
    ]);
    let mut rows = Vec::new();
    for r in records {
        for (run_name, run) in runs(r) {
            let get = |k: &str| run.counts.get(k).copied().flatten();
            let mut row = vec![name(r), run_name.to_string()];
            row.extend(RELATIONS.iter().chain(&SITE_COUNTS).map(|k| count(get(k))));
            row.extend([
                count(get("deep_skip_calls")),
                count(get("deep_skip_matches")),
                share(get("deep_out_subsumed"), get("deep_out")),
                share(get("deep_summary_subsumed"), get("deep_summary")),
            ]);
            rows.push(row);
        }
    }
    md_table(&header, &rows)
}

/// The per-function bound checks of every run that has them.
fn bounds_table(records: &[AppRecord]) -> String {
    let mut header: Vec<(&str, bool)> = vec![("app", false), ("run", false)];
    for key in BOUNDS {
        header.push((key, true));
        header.push(("worst rows / bound", false));
    }
    let mut rows = Vec::new();
    for r in records {
        for (run_name, run) in runs(r).filter(|(_, run)| !run.bounds.is_empty()) {
            let mut row = vec![name(r), run_name.to_string()];
            for key in BOUNDS {
                match run.bounds.get(key) {
                    Some(b) => {
                        row.push(format!(
                            "{} violations / {} functions",
                            b.violations, b.functions
                        ));
                        row.push(b.worst.as_ref().map_or("-".into(), |w| {
                            cell(&format!("{} / {} in {}", w.rows, w.bound, w.function))
                        }));
                    }
                    None => row.extend(["n/a".to_string(), "-".to_string()]),
                }
            }
            rows.push(row);
        }
    }
    md_table(&header, &rows)
}

/// Per app: deep against control (paths, cost budget per limit, diffs), and both runs against
/// the baseline.
fn apps_table(records: &[AppRecord]) -> String {
    let header = [
        ("app", false),
        ("import MB", true),
        ("paths control → deep", true),
        ("peak deep/control", true),
        ("wall deep/control", true),
        ("peak ≤ 100x import", false),
        ("peak ≤ 1.25x control", false),
        ("wall ≤ 1.5x control", false),
        ("grew most (rows, control → deep)", false),
        ("index diff", false),
        ("findings diff", false),
        ("baseline", false),
        ("baseline index", false),
        ("baseline findings", false),
        ("deep vs baseline findings, all rules", false),
        ("deep vs baseline tainted paths", false),
        ("control reproduces baseline", false),
    ];
    let na = || "n/a".to_string();
    let mut rows = Vec::new();
    for r in records
        .iter()
        .filter(|r| r.skipped.is_none() && r.import_bytes.is_some())
    {
        let paths = |run: &Option<RunRecord>| {
            run.as_ref()
                .and_then(|run| run.counts.get("paths").copied().flatten())
        };
        // The relations that grew are what explains a missed limit.
        let grew = match &r.cost {
            Some(c) if !c.pass() && !r.grew.is_empty() => r
                .grew
                .iter()
                .map(|g| {
                    format!(
                        "{} +{} ({} → {})",
                        g.relation,
                        g.deep - g.control,
                        g.control,
                        g.deep
                    )
                })
                .collect::<Vec<_>>()
                .join(", "),
            _ => "-".into(),
        };
        let (base, base_index, base_findings, deep_vs_base, deep_paths, reproduced) =
            match &r.compare {
                None => (
                    "-".into(),
                    "-".into(),
                    "-".into(),
                    "-".into(),
                    "-".into(),
                    "-".into(),
                ),
                Some(c) => {
                    let (all, paths) = match (&c.deep_findings, &c.deep_findings_delta) {
                        (_, Some(d)) => (delta(d), tainted_paths(d)),
                        (Some(s), None) => (s.label(), "n/a".into()),
                        (None, None) => (na(), na()),
                    };
                    (
                        c.baseline_status.clone(),
                        c.index.label(),
                        c.findings.label(),
                        all,
                        paths,
                        c.verdict().label().to_string(),
                    )
                }
            };
        let cost = r.cost.as_ref();
        rows.push(vec![
            name(r),
            r.import_bytes
                .map_or_else(na, |b| format!("{:.1}", b as f64 / 1e6)),
            growth(paths(&r.control), paths(&r.deep)),
            cost.map_or_else(na, |c| ratio(c.peak_ratio)),
            cost.map_or_else(na, |c| ratio(c.wall_ratio)),
            limit(cost.map(|c| c.absolute)).into(),
            limit(cost.map(|c| c.peak)).into(),
            limit(cost.map(|c| c.wall)).into(),
            grew,
            r.index_diff.as_ref().map_or_else(na, Same::label),
            r.findings_diff.as_ref().map_or_else(na, Same::label),
            base,
            cell(&base_index),
            cell(&base_findings),
            deep_vs_base,
            deep_paths,
            reproduced,
        ]);
    }
    md_table(&header, &rows)
}

/// The report: the totals, then every table.
pub(crate) fn render_report(records: &[AppRecord]) -> String {
    format!(
        "# deep-eval\n\n## Summary\n\n{}\n## Tables\n\n{}",
        render_summary(records),
        render_table(records)
    )
}

/// Every table, per run and per app.
pub(crate) fn render_table(records: &[AppRecord]) -> String {
    [
        ("Runs", runs_table(records)),
        ("Rows and deep-read counts", counts_table(records)),
        ("Deep-read bounds, per function", bounds_table(records)),
        (
            "Per app: deep against control, both against the baseline",
            apps_table(records),
        ),
    ]
    .iter()
    .map(|(title, table)| format!("### {title}\n\n{table}"))
    .collect::<Vec<_>>()
    .join("\n")
}

/// Totals over the apps: what was measured, the baseline check, the cost budget per limit,
/// the bound checks, redundancy and findings.
pub(crate) fn render_summary(records: &[AppRecord]) -> String {
    let mut out = String::new();
    let names = |rs: &[&AppRecord]| {
        if rs.is_empty() {
            String::new()
        } else {
            format!(
                ": {}",
                rs.iter().map(|r| name(r)).collect::<Vec<_>>().join(", ")
            )
        }
    };
    let measured: Vec<&AppRecord> = records
        .iter()
        .filter(|r| r.skipped.is_none() && r.error.is_none())
        .collect();
    let skipped: Vec<&AppRecord> = records.iter().filter(|r| r.skipped.is_some()).collect();
    let errors: Vec<&AppRecord> = records.iter().filter(|r| r.error.is_some()).collect();
    out.push_str(&format!(
        "- apps: {} measured, {} skipped{}, {} harness errors{}\n",
        measured.len(),
        skipped.len(),
        names(&skipped),
        errors.len(),
        names(&errors)
    ));
    let incomplete: Vec<&AppRecord> = measured
        .iter()
        .copied()
        .filter(|r| {
            !(r.control.as_ref().is_some_and(RunRecord::complete)
                && r.deep.as_ref().is_some_and(RunRecord::complete))
        })
        .collect();
    out.push_str(&format!(
        "- both indexes reached their fixpoint: {} of {}{}\n",
        measured.len() - incomplete.len(),
        measured.len(),
        if incomplete.is_empty() {
            String::new()
        } else {
            format!("; not{}", names(&incomplete))
        }
    ));

    let with = |v: Reproduced| -> Vec<&AppRecord> {
        measured
            .iter()
            .copied()
            .filter(|r| r.compare.as_ref().map(CompareRecord::verdict) == Some(v))
            .collect()
    };
    let unverified: Vec<&AppRecord> = measured
        .iter()
        .copied()
        .filter(|r| {
            r.compare
                .as_ref()
                .is_none_or(|c| c.verdict() == Reproduced::Unverified)
        })
        .collect();
    out.push_str(&format!(
        "- control reproduces the baseline (index IDENTICAL and findings equal): {} yes, {} no{}, {} unverified{}\n",
        with(Reproduced::Yes).len(),
        with(Reproduced::No).len(),
        names(&with(Reproduced::No)),
        unverified.len(),
        names(&unverified)
    ));

    let judged: Vec<(&AppRecord, &CostVerdict)> = measured
        .iter()
        .filter_map(|r| r.cost.as_ref().map(|c| (*r, c)))
        .collect();
    for (label, which) in [
        ("peak ≤ 100x import", 0),
        ("peak ≤ 1.25x control", 1),
        ("wall ≤ 1.5x control", 2),
    ] {
        let of = |c: &CostVerdict| [c.absolute, c.peak, c.wall][which];
        let failed: Vec<&AppRecord> = judged
            .iter()
            .filter(|(_, c)| of(c) == Limit::Fail)
            .map(|(r, _)| *r)
            .collect();
        let not_judged = judged
            .iter()
            .filter(|(_, c)| of(c) == Limit::NotJudged)
            .count();
        out.push_str(&format!(
            "- cost, {label}: {} pass, {} fail{}{} (of {} judged)\n",
            judged.iter().filter(|(_, c)| of(c) == Limit::Pass).count(),
            failed.len(),
            names(&failed),
            if not_judged > 0 {
                format!(", {not_judged} not judged (control already over)")
            } else {
                String::new()
            },
            judged.len()
        ));
    }

    let deep_runs: Vec<&RunRecord> = measured.iter().filter_map(|r| r.deep.as_ref()).collect();
    for key in BOUNDS {
        let checks: Vec<&Bound> = deep_runs.iter().filter_map(|d| d.bounds.get(key)).collect();
        out.push_str(&format!(
            "- bound on {key}: {} violations over {} functions, in {} deep runs that report it\n",
            checks.iter().map(|b| b.violations).sum::<u64>(),
            checks.iter().map(|b| b.functions).sum::<u64>(),
            checks.len()
        ));
    }

    // Each total is over the runs (or pairs of runs) that have both numbers.
    let totals = |pairs: Vec<(Option<u64>, Option<u64>)>| -> (Option<u64>, Option<u64>) {
        let both: Vec<(u64, u64)> = pairs.into_iter().filter_map(|(a, b)| a.zip(b)).collect();
        if both.is_empty() {
            return (None, None);
        }
        (
            Some(both.iter().map(|(a, _)| a).sum()),
            Some(both.iter().map(|(_, b)| b).sum()),
        )
    };
    let get = |run: &RunRecord, key: &str| run.counts.get(key).copied().flatten();
    let redundancy = |part: &str, whole: &str| {
        let (p, w) = totals(
            deep_runs
                .iter()
                .map(|r| (get(r, part), get(r, whole)))
                .collect(),
        );
        share(p, w)
    };
    out.push_str(&format!(
        "- redundancy over the deep runs: deep_out_subsumed {}; deep_summary_subsumed {}\n",
        redundancy("deep_out_subsumed", "deep_out"),
        redundancy("deep_summary_subsumed", "deep_summary"),
    ));
    let (c, d) = totals(
        measured
            .iter()
            .filter_map(|r| r.control.as_ref().zip(r.deep.as_ref()))
            .map(|(c, d)| (get(c, "paths"), get(d, "paths")))
            .collect(),
    );
    out.push_str(&format!(
        "- paths, control → deep, summed over the apps with both: {}\n",
        growth(c, d)
    ));

    for (run, of) in [
        (
            "deep",
            (|c: &CompareRecord| c.deep_findings_delta.as_ref())
                as fn(&CompareRecord) -> Option<&Delta>,
        ),
        ("control", |c: &CompareRecord| c.findings_delta.as_ref()),
    ] {
        let ds: Vec<&Delta> = measured
            .iter()
            .filter_map(|r| r.compare.as_ref().and_then(of))
            .collect();
        let sum = |f: &dyn Fn(&Delta) -> usize| ds.iter().map(|d| f(d)).sum::<usize>();
        out.push_str(&format!(
            "- {run} findings against the baseline's, over {} apps: tainted paths ({TAINTED_PATH_RULE}) +{} gained, -{} lost; all rules +{} gained, -{} lost\n",
            ds.len(),
            sum(&|d| d.of_rule(TAINTED_PATH_RULE)[0]),
            sum(&|d| d.of_rule(TAINTED_PATH_RULE)[1]),
            sum(&|d| d.gained),
            sum(&|d| d.lost),
        ));
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Driver

#[derive(Serialize)]
struct Report<'a> {
    ctadl: Binary,
    control_ctadl: Binary,
    deep_models: &'a [PathBuf],
    memguard: Option<&'a Path>,
    mem_cap_gib: u32,
    ghidra_home: Option<&'a Path>,
    no_native_libs: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    index_jobs: Option<usize>,
    compare_to: Option<&'a Path>,
    apps: &'a [AppRecord],
}

#[derive(Serialize, Clone)]
struct Binary {
    source: PathBuf,
    copy: PathBuf,
    sha256: String,
}

/// Copies `src` to `dst` through a new file, so a rebuild of `src` during the sweep cannot
/// replace the binary a run executes, and a run of an earlier sweep is not overwritten.
fn snapshot(src: &Path, dst: &Path) -> Result<Binary> {
    let tmp = dst.with_extension("tmp");
    std::fs::copy(src, &tmp)
        .with_context(|| format!("copying {} to {}", src.display(), tmp.display()))?;
    std::fs::rename(&tmp, dst)?;
    Ok(Binary {
        source: src.to_path_buf(),
        copy: dst.to_path_buf(),
        sha256: hex(&sha256_of(dst)?),
    })
}

fn check_out_dir(out: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    let out = out.canonicalize()?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("xtask has no parent directory")?
        .canonicalize()?;
    if out.starts_with(&root) {
        bail!(
            "--out {} is inside the repository; pass a directory outside it",
            out.display()
        );
    }
    Ok(out)
}

/// Returns `Ok(true)` when the harness measured every app without an error of its own. An
/// out-of-memory, timeout or failed `ctadl` run is a measurement, not an error.
pub fn run(opts: &Options) -> Result<bool> {
    let out = check_out_dir(&opts.out)?;
    // Every run executes in its app's directory, so relative paths would not resolve there.
    let abs = |p: &PathBuf| std::path::absolute(p).unwrap_or_else(|_| p.clone());
    let all_abs = |ps: &[PathBuf]| ps.iter().map(abs).collect::<Vec<_>>();
    let opts = &Options {
        out: out.clone(),
        suites: all_abs(&opts.suites),
        suite_model: opts.suite_model.as_ref().map(abs),
        taintbench: opts.taintbench.as_ref().map(abs),
        taintbench_apks: opts.taintbench_apks.as_ref().map(abs),
        apks: all_abs(&opts.apks),
        query_model: opts.query_model.as_ref().map(abs),
        ctadl: opts.ctadl.as_ref().map(abs),
        control_ctadl: opts.control_ctadl.as_ref().map(abs),
        deep_models: all_abs(&opts.deep_models),
        memguard: opts.memguard.as_ref().map(abs),
        ghidra_home: opts.ghidra_home.as_ref().map(abs),
        compare_to: opts.compare_to.as_ref().map(abs),
        ..opts.clone()
    };
    let apps = collect_apps(opts)?;
    if opts.ghidra_home.is_none() && !opts.no_native_libs {
        eprintln!("warning: no GHIDRA_HOME; import skips native libraries");
    }
    if opts.memguard.is_none() {
        eprintln!("warning: no --memguard; runs are not capped and cannot be recorded as oom");
    }

    let source = match &opts.ctadl {
        Some(p) => p.clone(),
        None => prebuilt_ctadl()?.map_or_else(|| build_ctadl(true), Ok)?,
    };
    let control_source = opts.control_ctadl.clone().unwrap_or_else(|| source.clone());
    let bin_dir = out.join("bin");
    std::fs::create_dir_all(&bin_dir)?;
    let deep_bin = snapshot(&source, &bin_dir.join("ctadl"))?;
    let control_bin = if control_source.canonicalize()? == source.canonicalize()? {
        deep_bin.clone()
    } else {
        snapshot(&control_source, &bin_dir.join("ctadl-control"))?
    };

    let ctx = Ctx {
        opts,
        runner: Runner::new(opts)?,
        ctadl: deep_bin.copy.clone(),
        control_ctadl: control_bin.copy.clone(),
    };
    println!(
        "deep-eval: {} app(s)\n  ctadl          {} (sha256 {})\n  control-ctadl  {} (sha256 {})\n  out            {}",
        apps.len(),
        deep_bin.source.display(),
        deep_bin.sha256,
        control_bin.source.display(),
        control_bin.sha256,
        out.display()
    );

    // Rewritten after every app, so an interrupted sweep leaves a report of what it measured.
    let write_report = |records: &[AppRecord]| -> Result<String> {
        let report = Report {
            ctadl: deep_bin.clone(),
            control_ctadl: control_bin.clone(),
            deep_models: &opts.deep_models,
            memguard: opts.memguard.as_deref(),
            mem_cap_gib: opts.mem_cap_gib,
            ghidra_home: opts.ghidra_home.as_deref(),
            no_native_libs: opts.no_native_libs,
            index_jobs: opts.index_jobs,
            compare_to: opts.compare_to.as_deref(),
            apps: records,
        };
        std::fs::write(
            out.join("deep-eval.json"),
            serde_json::to_string_pretty(&report)?,
        )?;
        let md = render_report(records);
        std::fs::write(out.join("deep-eval.md"), &md)?;
        Ok(md)
    };
    let mut records = Vec::new();
    for app in &apps {
        let dir = app_dir(&out, app);
        let record_file = dir.join("record.json");
        if opts.resume
            && record_file.is_file()
            && let Ok(rec) = serde_json::from_slice::<AppRecord>(&std::fs::read(&record_file)?)
        {
            println!(
                "\n=== {}/{} (kept from an earlier run)",
                app.suite, app.name
            );
            let mut rec = rec;
            refresh_findings(opts, app, &dir, &mut rec)?;
            std::fs::write(&record_file, serde_json::to_string_pretty(&rec)?)?;
            records.push(rec);
            continue;
        }
        println!("\n=== {}/{}", app.suite, app.name);
        exec::fresh_dir(&dir)?;
        let rec = measure_app(&ctx, app, &dir);
        std::fs::write(&record_file, serde_json::to_string_pretty(&rec)?)?;
        print!("{}", render_table(std::slice::from_ref(&rec)));
        records.push(rec);
        write_report(&records)?;
    }
    let report = write_report(&records)?;
    println!("\n{report}\nwrote {}", out.join("deep-eval.md").display());
    let errors: Vec<String> = records
        .iter()
        .filter(|r| r.error.is_some())
        .map(|r| format!("{}/{}", r.suite, r.app))
        .collect();
    if !errors.is_empty() {
        eprintln!("deep-eval: harness errors in {}", errors.join(", "));
    }
    Ok(errors.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn counts_are_read_from_a_profile() {
        // An engine that knows nothing of deep reads.
        let old = json!({
            "reached_fixpoint": true,
            "relations": {"locals": 10, "summary": 2, "assign_like": 7, "paths": 4}
        });
        let (fix, counts) = read_counts(&old);
        assert_eq!(fix, Some(true));
        assert_eq!(counts["locals"], Some(10));
        assert_eq!(counts["paths"], Some(4));
        for key in [
            "deep_out",
            "deep_assign",
            "deep_skip_calls",
            "site_source_locals_always",
        ] {
            assert_eq!(counts[key], None, "{key}");
        }

        // One with the deep relations, the site counts and the skip counts.
        let new = json!({
            "reached_fixpoint": false,
            "relations": {"locals": 10, "deep_out": 3, "deep_assign": 5, "site_out": 1,
                          "deep_under": 2, "deep_summary": 6},
            "site_source_locals_always": 8,
            "site_source_locals_conditional": 1,
            "max_sites_per_function": 4,
            "deep_skip_calls": 1,
            "deep_skip_matches": 0,
            "deep_out_subsumed": 2,
            "deep_summary_subsumed": 3
        });
        let (fix, counts) = read_counts(&new);
        assert_eq!(fix, Some(false));
        assert_eq!(counts["deep_assign"], Some(5));
        assert_eq!(counts["site_source_locals_conditional"], Some(1));
        assert_eq!(counts["deep_skip_matches"], Some(0));
        assert_eq!(counts["deep_summary_subsumed"], Some(3));
        assert_eq!(counts["summary"], None);

        // No sites: the site counts the profile leaves out are zero.
        let none = json!({"relations": {"deep_assign": 0}});
        let (_, counts) = read_counts(&none);
        assert_eq!(counts["site_source_locals_always"], Some(0));
        assert_eq!(counts["deep_skip_calls"], None);
    }

    fn run_record(locals: u64, deep_assign: Option<u64>, peak: u64, secs: f64) -> RunRecord {
        let mut counts: BTreeMap<String, Option<u64>> = RELATIONS
            .iter()
            .chain(&SITE_COUNTS)
            .chain(&SKIP_COUNTS)
            .map(|k| (k.to_string(), None))
            .collect();
        counts.insert("locals".into(), Some(locals));
        counts.insert("deep_assign".into(), deep_assign);
        RunRecord {
            binary: PathBuf::from("/bin/ctadl"),
            index: Step {
                status: Status::Ok,
                wall_secs: Some(secs),
                peak_bytes: Some(peak),
            },
            reached_fixpoint: Some(true),
            query: Some(Step {
                status: Status::Ok,
                wall_secs: Some(1.0),
                peak_bytes: None,
            }),
            counts,
            bounds: BTreeMap::new(),
            findings_by_rule: BTreeMap::from([("C0001.tainted-path".into(), 3)]),
        }
    }

    #[test]
    fn table_renders_both_runs() {
        let mut control = run_record(100, None, 1_000_000_000, 10.0);
        control.counts.insert("paths".into(), Some(400));
        let mut deep = run_record(120, Some(7), 1_100_000_000, 12.0);
        for (k, v) in [("paths", 410), ("deep_out", 8), ("deep_out_subsumed", 2)] {
            deep.counts.insert(k.into(), Some(v));
        }
        deep.query.as_mut().unwrap().peak_bytes = Some(300_000_000);
        deep.bounds.insert(
            "deep_out".into(),
            Bound {
                functions: 3,
                violations: 0,
                worst: Some(Worst {
                    function: "a|b".into(),
                    rows: 4,
                    bound: 6,
                }),
            },
        );
        let rec = AppRecord {
            suite: "apk".into(),
            app: "noto".into(),
            import_bytes: Some(50_000_000),
            control: Some(control),
            deep: Some(deep),
            index_diff: Some(Same::Identical),
            findings_diff: Some(Same::Identical),
            compare: Some(CompareRecord {
                baseline: None,
                baseline_status: "ok".into(),
                index: Same::Identical,
                findings: Same::Identical,
                findings_delta: Some(Delta::default()),
                deep_findings: None,
                deep_findings_delta: Some(Delta {
                    gained: 3,
                    lost: 1,
                    by_rule: BTreeMap::from([
                        (TAINTED_PATH_RULE.into(), [2, 1]),
                        ("C0004.taint-sink".into(), [1, 0]),
                    ]),
                }),
            }),
            cost: Some(judge_cost(
                50_000_000,
                Cost {
                    peak_bytes: 1_000_000_000,
                    index_secs: 10.0,
                },
                Cost {
                    peak_bytes: 1_100_000_000,
                    index_secs: 12.0,
                },
            )),
            ..Default::default()
        };
        let expected = "\
### Runs

| app | run | index | fixpoint | index s | index peak MB | peak/import | query | query s | query peak MB | findings by rule |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | ---: | ---: | --- |
| apk/noto | control | ok | yes | 10.0 | 1000 | 20.00x | ok | 1.0 | n/a | C0001.tainted-path=3 |
| apk/noto | deep | ok | yes | 12.0 | 1100 | 22.00x | ok | 1.0 | 300 | C0001.tainted-path=3 |

### Rows and deep-read counts

| app | run | locals | summary | assign_like | paths | deep_out | deep_summary | deep_assign | site_out | deep_under | site_source_locals_always | site_source_locals_conditional | max_sites_per_function | deep_skip_calls | deep_skip_matches | deep_out_subsumed / deep_out | deep_summary_subsumed / deep_summary |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| apk/noto | control | 100 | n/a | n/a | 400 | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a |
| apk/noto | deep | 120 | n/a | n/a | 410 | 8 | n/a | 7 | n/a | n/a | n/a | n/a | n/a | n/a | n/a | 2 / 8 (25.0%) | n/a |

### Deep-read bounds, per function

| app | run | deep_assign | worst rows / bound | site_out | worst rows / bound | deep_out | worst rows / bound |
| --- | --- | ---: | --- | ---: | --- | ---: | --- |
| apk/noto | deep | n/a | - | n/a | - | 0 violations / 3 functions | 4 / 6 in a\\|b |

### Per app: deep against control, both against the baseline

| app | import MB | paths control → deep | peak deep/control | wall deep/control | peak ≤ 100x import | peak ≤ 1.25x control | wall ≤ 1.5x control | grew most (rows, control → deep) | index diff | findings diff | baseline | baseline index | baseline findings | deep vs baseline findings, all rules | deep vs baseline tainted paths | control reproduces baseline |
| --- | ---: | ---: | ---: | ---: | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| apk/noto | 50.0 | 400 → 410 (+2.50%) | 1.10x | 1.20x | pass | pass | pass | - | IDENTICAL | IDENTICAL | ok | IDENTICAL | IDENTICAL | +3 / -1 | +2 / -1 | IDENTICAL |
";
        assert_eq!(render_table(&[rec]), expected);
    }

    #[test]
    fn bounds_are_read_from_a_profile() {
        let profile = json!({
            "deep_bounds": {
                "deep_assign": {"functions": 4, "violations": 0,
                              "worst": {"function": "f", "function_id": 1, "rows": 2, "bound": 3}},
                "site_out": {"functions": 0, "violations": 0},
                "deep_out": {"functions": 2, "violations": 1,
                             "worst": {"function": "g", "function_id": 2, "rows": 9, "bound": 6,
                                       "sites": 2, "pairs": 3}}
            }
        });
        let bounds = read_bounds(&profile);
        assert_eq!(bounds.len(), 3);
        assert_eq!(
            bounds["deep_assign"],
            Bound {
                functions: 4,
                violations: 0,
                worst: Some(Worst {
                    function: "f".into(),
                    rows: 2,
                    bound: 3
                })
            }
        );
        assert_eq!(bounds["site_out"].worst, None);
        assert_eq!(bounds["deep_out"].violations, 1);
        assert_eq!(bounds["deep_out"].worst.as_ref().unwrap().rows, 9);
        // A run without deep reads has none.
        assert!(read_bounds(&json!({"relations": {"locals": 1}})).is_empty());
        assert!(read_bounds(&Value::Null).is_empty());
    }

    #[test]
    fn relations_are_ranked_by_rows_gained() {
        let control = json!({"relations": {"a": 10, "b": 5, "c": 7, "gone": 3}});
        let deep = json!({"relations": {"a": 12, "b": 50, "c": 7, "d": 4,
                                        "e": 1, "f": 1, "g": 1, "h": 1}});
        let grew = relation_growth(&control, &deep);
        let names: Vec<&str> = grew.iter().map(|g| g.relation.as_str()).collect();
        // Most rows first, ties by name, nothing that shrank or stayed, at most five.
        assert_eq!(names, ["b", "d", "a", "e", "f"]);
        assert_eq!(
            grew[1],
            Growth {
                relation: "d".into(),
                control: 0,
                deep: 4
            }
        );
    }

    #[test]
    fn baseline_verdict_needs_both_identical() {
        let identical = CompareRecord {
            baseline: None,
            baseline_status: "ok".into(),
            index: Same::Identical,
            findings: Same::Identical,
            findings_delta: Some(Delta::default()),
            deep_findings: None,
            deep_findings_delta: None,
        };
        assert_eq!(identical.verdict(), Reproduced::Yes);
        let changed = CompareRecord {
            findings: Same::Different {
                detail: String::new(),
            },
            ..identical.clone()
        };
        assert_eq!(changed.verdict(), Reproduced::No);
        // A baseline that ran out of memory leaves the app unverified, not failed.
        let oom = CompareRecord {
            baseline_status: "oom".into(),
            index: Same::NotCompared {
                why: "baseline oom".into(),
            },
            findings: Same::NotCompared {
                why: "no baseline SARIF".into(),
            },
            ..identical.clone()
        };
        assert_eq!(oom.verdict(), Reproduced::Unverified);
        let half = CompareRecord {
            index: Same::Different {
                detail: String::new(),
            },
            ..oom
        };
        assert_eq!(half.verdict(), Reproduced::No);
    }

    #[test]
    fn summary_judges_each_limit_and_totals_redundancy() {
        let mut ok = AppRecord {
            suite: "s".into(),
            app: "ok".into(),
            import_bytes: Some(50_000_000),
            control: Some(run_record(100, Some(0), 1_000_000_000, 10.0)),
            deep: Some(run_record(120, Some(7), 1_100_000_000, 12.0)),
            cost: Some(judge_cost(50_000_000, cost(1000, 10.0), cost(1100, 12.0))),
            ..Default::default()
        };
        let deep = ok.deep.as_mut().unwrap();
        for (k, v) in [
            ("deep_out", 10),
            ("deep_out_subsumed", 4),
            ("deep_summary", 20),
            ("deep_summary_subsumed", 5),
        ] {
            deep.counts.insert(k.into(), Some(v));
        }
        deep.bounds.insert(
            "deep_out".into(),
            Bound {
                functions: 3,
                violations: 0,
                worst: None,
            },
        );
        let mut slow = ok.clone();
        slow.app = "slow".into();
        slow.cost = Some(judge_cost(50_000_000, cost(1000, 100.0), cost(1100, 200.0)));
        slow.grew = vec![Growth {
            relation: "deep_out".into(),
            control: 0,
            deep: 10,
        }];
        let summary = render_summary(&[ok.clone(), slow.clone()]);
        assert!(
            summary.contains("- cost, peak ≤ 100x import: 2 pass, 0 fail (of 2 judged)"),
            "{summary}"
        );
        assert!(
            summary.contains("- cost, wall ≤ 1.5x control: 1 pass, 1 fail: s/slow (of 2 judged)"),
            "{summary}"
        );
        assert!(
            summary.contains(
                "deep_out_subsumed 8 / 20 (40.0%); deep_summary_subsumed 10 / 40 (25.0%)"
            ),
            "{summary}"
        );
        assert!(
            summary.contains("- bound on deep_out: 0 violations over 6 functions, in 2 deep runs"),
            "{summary}"
        );
        // No baseline was compared, so neither app is verified.
        assert!(
            summary.contains("0 yes, 0 no, 2 unverified: s/ok, s/slow"),
            "{summary}"
        );
        // The relation that grew is named only where a limit is missed.
        let table = apps_table(&[ok, slow]);
        let rows: Vec<&str> = table.lines().skip(2).collect();
        assert!(!rows[0].contains("deep_out +10"), "{table}");
        assert!(rows[1].contains("deep_out +10 (0 → 10)"), "{table}");
        assert!(rows[1].contains("| pass | pass | FAIL |"), "{table}");
    }

    fn cost(peak_mb: u64, secs: f64) -> Cost {
        Cost {
            peak_bytes: peak_mb * 1_000_000,
            index_secs: secs,
        }
    }

    #[test]
    fn cost_budget_is_judged() {
        const MB: u64 = 1_000_000;
        // Within every limit.
        let v = judge_cost(100 * MB, cost(2000, 100.0), cost(2200, 120.0));
        assert!(v.pass());
        assert_eq!(
            (v.absolute, v.peak, v.wall),
            (Limit::Pass, Limit::Pass, Limit::Pass)
        );

        // Peak over 1.25x the control's, by more than the noise floor.
        let v = judge_cost(100 * MB, cost(2000, 100.0), cost(3000, 100.0));
        assert_eq!(v.peak, Limit::Fail);
        assert!(!v.pass());

        // Wall time over 1.5x the control's.
        let v = judge_cost(100 * MB, cost(2000, 100.0), cost(2000, 200.0));
        assert_eq!((v.peak, v.wall), (Limit::Pass, Limit::Fail));
        assert!(!v.pass());

        // Peak over 100x the import, while within 1.25x the control's.
        let v = judge_cost(10 * MB, cost(900, 10.0), cost(1100, 10.0));
        assert_eq!((v.absolute, v.peak), (Limit::Fail, Limit::Pass));
        assert!(!v.control_over_absolute);
        assert!(!v.pass());

        // Small differences pass the relative limits whatever their ratio.
        let v = judge_cost(100 * MB, cost(100, 2.0), cost(250, 9.0));
        assert_eq!((v.peak, v.wall), (Limit::Pass, Limit::Pass));
        assert!(v.pass());
        // ... but not just over the floor.
        let v = judge_cost(100 * MB, cost(100, 2.0), cost(301, 13.0));
        assert_eq!((v.peak, v.wall), (Limit::Fail, Limit::Fail));

        // A control already over the absolute limit is reported, and the deep run is judged on
        // the relative limits alone.
        let v = judge_cost(MB, cost(500, 10.0), cost(550, 10.0));
        assert!(v.control_over_absolute);
        assert_eq!(v.absolute, Limit::NotJudged);
        assert!(v.pass());
        let v = judge_cost(MB, cost(500, 10.0), cost(1000, 10.0));
        assert_eq!((v.absolute, v.peak), (Limit::NotJudged, Limit::Fail));
        assert!(!v.pass());
    }

    #[test]
    fn suite_list_parses() {
        let text = r#"[
          {"bench": "app-a", "app": "a", "version": "1", "path": "/x/a.apk", "size": 1,
           "sha256": "AB01"},
          {"bench": "app-b", "app": "b", "version": "2", "path": "/x/b.xapk", "size": 2,
           "sha256": "cd02"}
        ]"#;
        let apps = parse_suite_list(text, "fdroid", Path::new("/m.json")).unwrap();
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].name, "app-a");
        assert_eq!(apps[0].suite, "fdroid");
        assert_eq!(apps[0].input, PathBuf::from("/x/a.apk"));
        assert_eq!(apps[0].model, PathBuf::from("/m.json"));
        assert_eq!(apps[0].expected, Expected::Hex("ab01".into()));
        assert!(apps[1].import_flags.is_empty());
        assert_eq!(apps[1].expected, Expected::Hex("cd02".into()));
    }

    #[test]
    fn hash_mismatch_is_reported() {
        let dir = std::env::temp_dir().join(format!("deep-eval-hash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.apk");
        std::fs::write(&file, b"abc").unwrap();
        // sha256("abc").
        let good = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(
            check_input(&file, &Expected::Hex(good.into())).unwrap(),
            None
        );
        let sri = "sha256-ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=";
        assert_eq!(
            check_input(&file, &Expected::Sri(sri.into())).unwrap(),
            None
        );
        let bad = check_input(&file, &Expected::Hex("00".into()))
            .unwrap()
            .unwrap();
        assert!(bad.contains("sha256 mismatch"), "{bad}");
        let bad = check_input(&file, &Expected::Sri("sha256-AAAA".into()))
            .unwrap()
            .unwrap();
        assert!(bad.contains("sha256 mismatch"), "{bad}");
        let empty = check_input(&file, &Expected::Hex(String::new()))
            .unwrap()
            .unwrap();
        assert!(empty.contains("empty sha256"), "{empty}");
        let missing = check_input(&dir.join("none.apk"), &Expected::None)
            .unwrap()
            .unwrap();
        assert!(missing.starts_with("missing input"), "{missing}");
        std::fs::remove_dir_all(&dir).ok();
    }

    fn sarif(store: &str, results: Value) -> Value {
        json!({"runs": [{
            "invocations": [{"arguments": ["--store", store, "query", "app"]}],
            "originalUriBaseIds": {"IMPORT_app": {"uri": format!("file://{store}/in/")}},
            "logicalLocations": [
                {"fullyQualifiedName": "f@1", "name": "f"},
                {"fullyQualifiedName": "g@2", "name": "g"},
                {"fullyQualifiedName": "h@3", "name": "h"}
            ],
            "results": results
        }]})
    }

    fn path(store: &str, source: u64, mid: u64, sink: u64) -> Value {
        let loc = |i: u64| {
            json!({"location": {"logicalLocations": [{"index": i}],
                                              "message": {"text": format!("at {store}/x")}}})
        };
        json!({
            "ruleId": "C0001.tainted-path",
            "locations": [{"logicalLocations": [{"index": sink}]}],
            "codeFlows": [{"threadFlows": [{"locations": [loc(source), loc(mid), loc(sink)]}]}]
        })
    }

    #[test]
    fn findings_compare_flows_not_counts() {
        // Two stores, the logical locations listed in another order, the results in another
        // order: the same findings.
        let a = sarif("/s1", json!([path("/s1", 0, 1, 2), path("/s1", 1, 1, 2)]));
        let b = sarif("/s2", json!([path("/s2", 1, 1, 2), path("/s2", 0, 1, 2)]));
        assert_eq!(findings_by_rule(&a), findings_by_rule(&b));
        let na = normalized_findings(&a);
        assert_eq!(
            compare_findings(&na, &normalized_findings(&b), ("a", "b"), None),
            Same::Identical
        );
        let mut b = sarif("/s2", json!([path("/s2", 1, 1, 0), path("/s2", 2, 1, 0)]));
        b["runs"][0]["logicalLocations"]
            .as_array_mut()
            .unwrap()
            .swap(0, 2);
        assert_eq!(
            compare_findings(&na, &normalized_findings(&b), ("a", "b"), None),
            Same::Identical
        );

        // Equal counts by rule, a changed sink.
        let c = sarif("/s1", json!([path("/s1", 0, 1, 2), path("/s1", 1, 1, 1)]));
        assert_eq!(
            findings_delta(&na, &normalized_findings(&c)),
            Delta {
                gained: 1,
                lost: 1,
                by_rule: BTreeMap::from([(TAINTED_PATH_RULE.into(), [1, 1])]),
            }
        );
        assert_eq!(findings_by_rule(&a), findings_by_rule(&c));
        assert_eq!(
            compare_findings(&na, &normalized_findings(&c), ("a", "c"), None),
            Same::Different {
                detail: "1 only in a, 1 only in c".into()
            }
        );
        // Equal counts by rule, a changed intermediate location.
        let d = sarif("/s1", json!([path("/s1", 0, 2, 2), path("/s1", 1, 1, 2)]));
        assert!(matches!(
            compare_findings(&na, &normalized_findings(&d), ("a", "d"), None),
            Same::Different { .. }
        ));
        // A duplicated finding is a difference too.
        let e = sarif("/s1", json!([path("/s1", 0, 1, 2), path("/s1", 0, 1, 2)]));
        assert_eq!(
            findings_delta(&na, &normalized_findings(&e)),
            Delta {
                gained: 1,
                lost: 1,
                by_rule: BTreeMap::from([(TAINTED_PATH_RULE.into(), [1, 1])]),
            }
        );
        // Only gained.
        let f = sarif(
            "/s1",
            json!([
                path("/s1", 0, 1, 2),
                path("/s1", 1, 1, 2),
                path("/s1", 2, 2, 2)
            ]),
        );
        assert_eq!(
            findings_delta(&na, &normalized_findings(&f)),
            Delta {
                gained: 1,
                lost: 0,
                by_rule: BTreeMap::from([(TAINTED_PATH_RULE.into(), [1, 0])]),
            }
        );
        assert!(matches!(
            compare_findings(&na, &normalized_findings(&e), ("a", "e"), None),
            Same::Different { .. }
        ));
    }

    #[test]
    fn step_outcomes_are_told_apart() {
        assert!(killed_over_cap(
            "x\nmemguard: pid 12 at 16.10 GiB > 16 GiB cap — killing\n"
        ));
        assert!(!killed_over_cap(
            "memguard: no footprint for the tree under pid 12 ('') — killing"
        ));
        assert!(killed_over_time(
            "run-corpus: index over 7200s; killing 1 2",
            "index"
        ));
        assert!(killed_over_time(
            "deep-eval: index over 7200s; killing 1",
            "index"
        ));
        assert!(!killed_over_time(
            "deep-eval: query over 3600s; killing 1",
            "index"
        ));
        assert_eq!(
            real_secs("       18.11 real        17.90 user         0.30 sys\n"),
            Some(18.11)
        );
        assert_eq!(
            memguard_peak("memguard: peak 2.00 GiB over 8 samples, wall 19s"),
            Some(2 * 1024 * 1024 * 1024)
        );
    }

    #[test]
    fn baseline_layouts_are_found() {
        let root = std::env::temp_dir().join(format!("deep-eval-base-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // The baseline script's layout, filed under another suite name.
        let old = root.join("apps/noto/com.noto_54");
        std::fs::create_dir_all(old.join("store/projects/app/index")).unwrap();
        std::fs::write(
            old.join("store/projects/app/index/profile.json"),
            r#"{"reached_fixpoint": true}"#,
        )
        .unwrap();
        let b = find_baseline(&root, "apk", "com.noto_54").unwrap();
        assert_eq!(b.index, old.join("store/projects/app/index"));
        assert_eq!(b.sarif, old.join("results.sarif"));
        assert_eq!(baseline_status(&b), "ok");

        // This harness's layout, with an index killed over the cap.
        let ours = root.join("apps/fdroid/big");
        std::fs::create_dir_all(ours.join("control")).unwrap();
        std::fs::write(
            ours.join("control/index.err"),
            "memguard: pid 1 at 17.00 GiB > 16 GiB cap — killing\n",
        )
        .unwrap();
        let b = find_baseline(&root, "fdroid", "big").unwrap();
        assert_eq!(b.sarif, ours.join("control/results.sarif"));
        assert_eq!(baseline_status(&b), "oom");
        assert!(find_baseline(&root, "fdroid", "nothing").is_none());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn only_selects_apps() {
        let opts = Options {
            apks: vec![PathBuf::from("/x/a.apk"), PathBuf::from("/x/b.xapk")],
            query_model: Some(PathBuf::from("/m.json")),
            only: vec!["apk/b".into()],
            ..Default::default()
        };
        let apps = collect_apps(&opts).unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "b");
        assert!(apps[0].import_flags.is_empty());
        let opts = Options {
            only: vec!["c".into()],
            ..opts
        };
        assert!(collect_apps(&opts).is_err());
    }
}
