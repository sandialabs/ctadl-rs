//! The Python oracle: runs a case under the same interpreter the import used, with `source` and
//! `sink` defined as builtins that mark and look for tainted values. `python-oracle/oracle.py`
//! says how.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Result, bail};

use super::Report;
use crate::exec;

const ORACLE: &str = include_str!("../../python-oracle/oracle.py");

/// Runs `case` under `python` in `work`, with `drivers` after the module body, and reads back
/// its report.
pub fn run(python: &Path, case: &Path, drivers: &[String], work: &Path) -> Result<Report> {
    let script = work.join("oracle.py");
    std::fs::write(&script, ORACLE)?;
    let out = work.join("oracle.json");
    let _ = std::fs::remove_file(&out);
    let mut cmd = Command::new(python);
    // `-I` keeps the case's directory and the user's site-packages off `sys.path`.
    cmd.current_dir(work)
        .env("CTADL_ORACLE_OUT", &out)
        .arg("-I")
        .arg(&script)
        .arg(case)
        .args(drivers);
    let status = exec::run_with_timeout(cmd, "python oracle", Duration::from_secs(60))?;
    if !out.is_file() {
        bail!(
            "the Python oracle wrote no report (exit {:?}): {}",
            status.status.code(),
            String::from_utf8_lossy(&status.stderr).trim()
        );
    }
    Report::read(&out)
}
