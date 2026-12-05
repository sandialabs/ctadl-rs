//! The PHP oracle: runs a case under a real PHP and records which sinks its superglobal input
//! reaches. `docs/php.md` says why, and `php-oracle/prepend.php` how.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::Report;

/// The oracle's prepend file, written beside each case run so no source tree is needed.
const PREPEND: &str = include_str!("../../php-oracle/prepend.php");

/// Functions the oracle replaces with recording stubs. Every one that runs a command is here,
/// whether or not a case's models name it, so a case never runs one for real.
const STUBBED_SINKS: &str =
    "echo,print,exec,passthru,system,shell_exec,popen,proc_open,pcntl_exec,mail";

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

/// Runs `case` under `php` in `work` and reads back its report, which holds only the flows into
/// `sinks` (the ones the case's models name).
pub fn run(php: &Path, case: &Path, sinks: &[&str], work: &Path) -> Result<Report> {
    let prepend = work.join("oracle-prepend.php");
    std::fs::write(&prepend, PREPEND)?;
    let out = work.join("oracle.json");
    let _ = std::fs::remove_file(&out);
    let status = Command::new(php)
        .current_dir(work)
        .env("CTADL_ORACLE_SINKS", STUBBED_SINKS)
        .env("CTADL_ORACLE_RECORD", sinks.join(","))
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
    Report::read(&out)
}
