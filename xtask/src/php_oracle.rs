//! The PHP dynamic oracle: runs a PHP regression case under a real PHP and records which sinks
//! its superglobal input reaches. `docs/php.md` says why, and `php-oracle/prepend.php` how.
//!
//! The report has the shape the Python oracle's does: a status, the flows seen (each with its
//! source, sink, sink line and argument), and the lines executed (from Xdebug's code coverage,
//! when Xdebug is loaded). A PHP superglobal source has no line of its own, so a flow's
//! `source_line` is always null and flows compare on the sink line and argument.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// The oracle's prepend file, written beside each case run so no source tree is needed.
const PREPEND: &str = include_str!("../php-oracle/prepend.php");

/// Functions the oracle replaces with recording stubs. Every one that runs a command is here,
/// whether or not a case's models name it, so a case never runs one for real.
const STUBBED_SINKS: &str =
    "echo,print,exec,passthru,system,shell_exec,popen,proc_open,pcntl_exec,mail";

/// One flow the oracle saw.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Flow {
    /// The superglobal element, e.g. `_GET.id`.
    pub source: String,
    pub sink: String,
    pub sink_line: i64,
    pub arg: i64,
}

#[derive(Debug, Default)]
pub struct Report {
    /// `ok`, or `error: <uncaught exception>`.
    pub status: String,
    pub flows: BTreeSet<Flow>,
    pub executed: BTreeSet<i64>,
}

impl Report {
    /// The lines at which a flow reached one of `sinks`.
    pub fn sink_lines(&self, sinks: &[&str]) -> BTreeSet<i64> {
        self.flows
            .iter()
            .filter(|f| sinks.contains(&f.sink.as_str()))
            .map(|f| f.sink_line)
            .collect()
    }
}

/// The PHP to run the oracle with: `$CTADL_PHP`, else `php` on `PATH`. `None` when neither
/// exists, and the oracle is skipped.
pub fn find_php() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CTADL_PHP") {
        return Some(PathBuf::from(p));
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join("php"))
        .find(|p| p.is_file())
}

/// Runs `case` under `php` in `work` and reads back its report.
pub fn run(php: &Path, case: &Path, work: &Path) -> Result<Report> {
    let prepend = work.join("oracle-prepend.php");
    std::fs::write(&prepend, PREPEND)?;
    let out = work.join("oracle.json");
    let _ = std::fs::remove_file(&out);
    let status = Command::new(php)
        .current_dir(work)
        .env("CTADL_ORACLE_SINKS", STUBBED_SINKS)
        .env("CTADL_ORACLE_OUT", &out)
        .arg("-d")
        .arg(format!("disable_functions={STUBBED_SINKS}"))
        .arg("-d")
        .arg(format!("auto_prepend_file={}", prepend.display()))
        // Only read by Xdebug, when it is loaded: it then records the lines that ran.
        .arg("-d")
        .arg("xdebug.mode=coverage")
        .arg("-d")
        .arg("display_errors=stderr")
        .arg(case)
        .output()
        .with_context(|| format!("running {}", php.display()))?;
    if !out.is_file() {
        bail!(
            "the PHP oracle wrote no report (exit {:?}): {}",
            status.status.code(),
            String::from_utf8_lossy(&status.stderr).trim()
        );
    }
    parse(&std::fs::read_to_string(&out)?)
}

fn parse(text: &str) -> Result<Report> {
    let v: Value = serde_json::from_str(text).context("parsing the PHP oracle's report")?;
    let mut report = Report {
        status: v["status"].as_str().unwrap_or("").to_string(),
        ..Default::default()
    };
    for f in v["flows"].as_array().into_iter().flatten() {
        report.flows.insert(Flow {
            source: f["source"].as_str().unwrap_or("").to_string(),
            sink: f["sink"].as_str().unwrap_or("").to_string(),
            sink_line: f["sink_line"].as_i64().unwrap_or(0),
            arg: f["arg"].as_i64().unwrap_or(0),
        });
    }
    report.executed = v["executed"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
        .collect();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_report() {
        let r = parse(
            r#"{"status":"ok","flows":[{"source":"_GET.id","source_line":null,"sink":"echo",
                "sink_line":5,"arg":0,"path":null}],"executed":[3,4,5]}"#,
        )
        .unwrap();
        assert_eq!(r.status, "ok");
        assert_eq!(r.sink_lines(&["echo"]), BTreeSet::from([5]));
        assert!(r.sink_lines(&["exec"]).is_empty());
        assert_eq!(r.executed, BTreeSet::from([3, 4, 5]));
    }
}
