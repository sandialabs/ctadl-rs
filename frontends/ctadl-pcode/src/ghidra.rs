use ctadl_import::error::{Error, ErrorContext};
use flate2::Compression;
use flate2::write::GzEncoder;
use rayon::prelude::*;
use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

/// The JVM heap cap, in MiB, of a Ghidra run that [`GhidraLimits`] does not cap further.
pub const DEFAULT_MAX_HEAP_MIB: u64 = 40 * 1024;
const LAUNCH_MODE: &str = "fg";
/// Upper bound on the JVM's garbage-collector and JIT compiler threads.
const MAX_JVM_HELPER_THREADS: usize = 4;
/// Keeps the JVM from starting a GUI toolkit; see `jvm_args`.
const HEADLESS: &str = "-Djava.awt.headless=true";

/// Name of the file, inside the import directory, that captures everything Ghidra
/// writes to its stdout/stderr. See [`run_and_log`].
const GHIDRA_LOG_NAME: &str = "ghidra.log";

/// How many trailing log lines to quote when Ghidra fails, so the error is
/// actionable without the user having to go open the log.
const GHIDRA_LOG_TAIL_LINES: usize = 20;

/// The Ghidra program source that [`ExportPcode.java`](../../../../readers/pcode-reader/ExportPcode.java)
/// runs against.
///
/// Ghidra's `analyzeHeadless` can either *import* a fresh binary into a throwaway
/// project or *process* program(s) that already live in a project. Both drive the
/// exact same post-script, so the facts are identical regardless of how the program
/// got into Ghidra.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GhidraSource {
    /// Import a binary from disk into a throwaway project, analyze it, then export
    /// (the default when the artifact is an ordinary file).
    Binary(PathBuf),
    /// Export from program(s) already present in an existing *local* Ghidra project.
    /// `location` is the directory holding `<name>.gpr`/`<name>.rep`. `program`
    /// optionally restricts processing to a single project file (an exact name or a
    /// `*`/`?` wildcard); `None` processes every program in the project's root folder.
    Project {
        location: PathBuf,
        name: String,
        program: Option<String>,
    },
    /// Export from program(s) in a Ghidra Server repository, addressed by a
    /// `ghidra://<host>[:<port>]/<repository>[/<folder>]` URL. `program` behaves as
    /// for [`Self::Project`].
    Server {
        url: String,
        program: Option<String>,
    },
}

impl GhidraSource {
    /// Classify an import artifact into a Ghidra source:
    ///
    /// * a `ghidra://…` URL → [`Self::Server`],
    /// * a `*.gpr` project file, or a directory containing exactly one, → [`Self::Project`],
    /// * anything else (an ordinary executable) → [`Self::Binary`].
    pub fn detect(artifact: &Path) -> Result<Self, Error> {
        let s = artifact.to_string_lossy();
        if s.starts_with("ghidra://") {
            return Ok(GhidraSource::Server {
                url: s.into_owned(),
                program: None,
            });
        }
        if let Some(project) = detect_local_project(artifact)? {
            return Ok(project);
        }
        Ok(GhidraSource::Binary(artifact.to_path_buf()))
    }
}

/// Returns `Some(GhidraSource::Project { .. })` when `artifact` names an existing
/// local Ghidra project: either a `*.gpr` file directly, or a directory that
/// contains exactly one `*.gpr` file. Returns `None` otherwise.
fn detect_local_project(artifact: &Path) -> Result<Option<GhidraSource>, Error> {
    // A `.gpr` file names the project directly.
    if artifact.extension().and_then(|e| e.to_str()) == Some("gpr") {
        return Ok(Some(project_from_gpr(artifact)?));
    }
    // A directory that holds exactly one `<name>.gpr` is a project too.
    if artifact.is_dir() {
        let mut gprs = fs::read_dir(artifact)
            .err_context(|| format!("listing directory: {}", artifact.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("gpr"));
        if let Some(first) = gprs.next()
            && gprs.next().is_none()
        {
            return Ok(Some(project_from_gpr(&first)?));
        }
    }
    Ok(None)
}

/// Splits a `<location>/<name>.gpr` path into the project location and name that
/// `analyzeHeadless` expects.
fn project_from_gpr(gpr: &Path) -> Result<GhidraSource, Error> {
    let location = gpr
        .parent()
        .ok_or_else(|| {
            Error::PcodeConversion(format!(
                "Ghidra project file has no parent directory: {}",
                gpr.display()
            ))
        })?
        .to_path_buf();
    let name = gpr
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| {
            Error::PcodeConversion(format!(
                "Ghidra project file has no usable name: {}",
                gpr.display()
            ))
        })?
        .to_string();
    Ok(GhidraSource::Project {
        location,
        name,
        program: None,
    })
}

/// How much of the machine one Ghidra run may use.
///
/// [`Default`] is one run that has the machine to itself: every core and a
/// [`DEFAULT_MAX_HEAP_MIB`] heap. A caller running several at once gives each a share.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GhidraLimits {
    /// Caps the threads Ghidra analyzes and decompiles with. `0` leaves the count to Ghidra,
    /// which sizes its pools from the cores the OS reports.
    pub jobs: usize,
    /// Caps the JVM heap, in MiB. `None` means [`DEFAULT_MAX_HEAP_MIB`].
    pub max_heap_mib: Option<u64>,
}

impl GhidraLimits {
    /// The cap on threads alone, with the default heap.
    pub fn jobs(jobs: usize) -> Self {
        Self {
            jobs,
            max_heap_mib: None,
        }
    }

    /// The heap cap this run gets, in MiB.
    pub fn heap_mib(&self) -> u64 {
        self.max_heap_mib.unwrap_or(DEFAULT_MAX_HEAP_MIB)
    }
}

/// Runs the pcode exporter against `artifact_path`, auto-detecting whether it is a
/// binary to import, an existing local Ghidra project, or a Ghidra Server URL. See
/// [`GhidraSource::detect`].
pub fn run_ghidra_export(
    artifact_path: &Path,
    output_dir: &Path,
    limits: GhidraLimits,
) -> Result<(), Error> {
    let source = GhidraSource::detect(artifact_path)?;
    run_ghidra_export_source(&source, output_dir, limits)
}

/// Runs the pcode exporter against an explicit [`GhidraSource`]. Binaries are
/// imported into a throwaway project (which is deleted afterwards) and have their prototypes
/// fixed by `PrepareExport.java` before the export; existing
/// projects and server repositories are opened read-only via `-process`, so the
/// user's data is never modified.
///
/// # Errors
///
/// When Ghidra fails, produces no facts, or ran out of heap at any point -- even if it went on
/// to exit cleanly, since an analysis that lost a task to the heap exports a partial program.
/// [`ran_out_of_memory`] tells that last case apart, for a caller that can retry with a larger
/// heap.
pub fn run_ghidra_export_source(
    source: &GhidraSource,
    output_dir: &Path,
    limits: GhidraLimits,
) -> Result<(), Error> {
    let jobs = limits.jobs;
    let facts_dir = output_dir.join("facts");
    // Benchmark/dev escape hatch: reuse already-exported pcode facts and skip the (slow) Ghidra
    // run, so re-import only re-runs the facts→IR conversion (which is what changes when the
    // frontend lowering changes). Enabled by `CTADL_REUSE_FACTS` when the facts dir is non-empty.
    // Facts another version of the script exported are exported again.
    if std::env::var_os("CTADL_REUSE_FACTS").is_some()
        && std::fs::read_dir(&facts_dir)
            .map(|mut d| d.next().is_some())
            .unwrap_or(false)
        && pcode_reader::PcodeFactsReader::new(&facts_dir)
            .check_version()
            .is_ok()
    {
        log::info!(
            "CTADL_REUSE_FACTS set: reusing cached pcode facts in {}",
            facts_dir.display()
        );
        return Ok(());
    }

    let ghidra_base = find_ghidra_base()?;
    let analyze_headless = find_analyze_headless(&ghidra_base)?;
    let script_dir = analyze_headless.parent().ok_or_else(|| {
        Error::PcodeConversion("Could not find script directory for Ghidra".to_string())
    })?;
    let launch_script = script_dir.join("launch.sh");

    fs::create_dir_all(&facts_dir)
        .err_context(|| format!("creating pcode facts dir: {}", facts_dir.display()))?;

    // Write the scripts to a temporary directory.
    let script_temp_dir = tempfile::Builder::new().prefix("ctadl-ghidra").tempdir()?;
    let script_path = script_temp_dir.path().to_path_buf();
    for (name, text) in [
        ("ExportPcode.java", EXPORT_SCRIPT),
        ("PrepareExport.java", PREPARE_SCRIPT),
    ] {
        let path = script_path.join(name);
        fs::write(&path, text)
            .err_context(|| format!("writing Ghidra script: {}", path.display()))?;
    }

    // A throwaway project directory is only needed to `-import` a binary; bind it
    // here so it outlives the command invocation below. Use a dot-free temp-dir
    // prefix: Ghidra 12 rejects project-path elements that start with '.', and
    // tempfile's default prefix is ".tmp".
    let temp_project_dir = match source {
        GhidraSource::Binary(_) => Some(tempfile::Builder::new().prefix("ctadl-ghidra").tempdir()?),
        _ => None,
    };

    let mut command = Command::new(&launch_script);
    command.args([
        LAUNCH_MODE,
        "jdk",
        "Ghidra-Headless",
        &format!("{}M", limits.heap_mib()),
        &jvm_args(jobs),
        "ghidra.app.util.headless.AnalyzeHeadless",
    ]);

    // Project addressing plus import-vs-process differs per source. A binary, which ctadl
    // imported, also has its prototypes fixed before the export; a project or server program
    // belongs to the user and is exported as it is.
    match source {
        GhidraSource::Binary(artifact) => {
            let project_dir = temp_project_dir.as_ref().unwrap();
            command
                .arg(project_dir.path())
                .arg("headless")
                .arg("-import")
                .arg(artifact)
                .arg("-deleteProject")
                .arg("-postScript")
                .arg("PrepareExport.java")
                .arg(jni_signatures_arg(artifact, &script_path)?);
        }
        GhidraSource::Project {
            location,
            name,
            program,
        } => {
            command.arg(location).arg(name).arg("-process");
            if let Some(program) = program {
                command.arg(program);
            }
            // Never mutate the user's project.
            command.arg("-readOnly");
        }
        GhidraSource::Server { url, program } => {
            command.arg(url).arg("-process");
            if let Some(program) = program {
                command.arg(program);
            }
            // Never mutate the server repository.
            command.arg("-readOnly");
        }
    }

    // Ghidra's shared pools, among them the parallel decompiler's, run one thread more than
    // `-max-cpu`.
    if jobs > 0 {
        command.arg("-max-cpu").arg((jobs - 1).to_string());
    }

    command
        .arg("-postScript")
        .arg("ExportPcode.java")
        .arg(&facts_dir)
        .arg("-scriptPath")
        .arg(&script_path);

    let log_path = output_dir.join(GHIDRA_LOG_NAME);

    log::info!(
        "running Ghidra to disassemble; console output -> {}",
        log_path.display()
    );
    log::debug!("Ghidra command: {:?}", command);

    let status = run_and_log(&mut command, &log_path)?;

    if log_reports_out_of_memory(&log_path) {
        return Err(Error::PcodeConversion(format!(
            "Ghidra ran out of memory with a {} MiB heap (status: {status}); its output is in {}\n{}",
            limits.heap_mib(),
            log_path.display(),
            log_tail(&log_path)
        )));
    }

    if !status.success() {
        return Err(Error::PcodeConversion(format!(
            "Ghidra analyzeHeadless failed with status: {}\nGhidra output is in {}\n{}",
            status,
            log_path.display(),
            log_tail(&log_path)
        )));
    }

    if let Some(error) = log_export_error(&log_path).or_else(|| log_script_error(&log_path)) {
        return Err(Error::PcodeConversion(format!(
            "a ctadl Ghidra script failed: {error}\nGhidra output is in {}",
            log_path.display()
        )));
    }

    // Ghidra's analyzeHeadless exits 0 even when the import itself fails (e.g. no
    // load spec for the artifact), leaving the facts directory empty. Detect that
    // here and propagate it, otherwise the failure only surfaces later as a
    // confusing "missing fact file" error while reading the (absent) facts.
    if fs::read_dir(&facts_dir)
        .err_context(|| format!("listing pcode facts dir: {}", facts_dir.display()))?
        .next()
        .is_none()
    {
        return Err(Error::PcodeConversion(format!(
            "Ghidra produced no pcode facts in {} — check {} for an import error\n{}",
            facts_dir.display(),
            log_path.display(),
            log_tail(&log_path)
        )));
    }

    Ok(())
}

/// The JVM options `launch.sh` takes as one space-separated argument.
///
/// `-Djava.awt.headless=true` is what Ghidra's own `analyzeHeadless` passes. Without it,
/// `ghidra.Ghidra` starts AppKit on macOS, which registers the app with launchservicesd; a
/// sandbox that denies that lookup makes macOS abort the JVM (exit 134) before Ghidra starts.
///
/// Under a `jobs` limit, `ActiveProcessorCount` makes the JVM report that many cores, which
/// bounds every pool sized from `availableProcessors()`: the JVM's own, Ghidra's, and the
/// export script's.
fn jvm_args(jobs: usize) -> String {
    if jobs == 0 {
        return format!(
            "{HEADLESS} -XX:ParallelGCThreads={MAX_JVM_HELPER_THREADS} \
             -XX:CICompilerCount={MAX_JVM_HELPER_THREADS}"
        );
    }
    let helpers = jobs.min(MAX_JVM_HELPER_THREADS);
    // The tiered JIT refuses fewer than two compiler threads.
    let compilers = helpers.max(2);
    format!(
        "{HEADLESS} -XX:ActiveProcessorCount={jobs} -XX:ParallelGCThreads={helpers} \
         -XX:CICompilerCount={compilers}"
    )
}

/// Runs `command` to completion with its stdout and stderr redirected into
/// `log_path` instead of the terminal.
fn run_and_log(command: &mut Command, log_path: &Path) -> Result<ExitStatus, Error> {
    let log_file = File::create(log_path)
        .err_context(|| format!("creating Ghidra log file: {}", log_path.display()))?;
    let status = command
        .stdout(Stdio::from(log_file.try_clone()?))
        .stderr(Stdio::from(log_file))
        .status()?;
    Ok(status)
}

/// Whether the last Ghidra run into `output_dir` (an import directory, as given to
/// [`run_ghidra_export`]) ran out of JVM heap.
pub fn ran_out_of_memory(output_dir: &Path) -> bool {
    log_reports_out_of_memory(&output_dir.join(GHIDRA_LOG_NAME))
}

/// Whether the Ghidra log at `log_path` reports a `java.lang.OutOfMemoryError`. Ghidra catches
/// the error in an analysis task and carries on, so the exit status alone does not show it.
fn log_reports_out_of_memory(log_path: &Path) -> bool {
    use std::io::BufRead;
    let Ok(file) = File::open(log_path) else {
        return false;
    };
    std::io::BufReader::new(file)
        .split(b'\n')
        .map_while(Result::ok)
        .any(|line| {
            line.windows(OUT_OF_MEMORY.len())
                .any(|w| w == OUT_OF_MEMORY.as_bytes())
        })
}

/// What the JVM prints when a heap (or metaspace) allocation fails.
const OUT_OF_MEMORY: &str = "java.lang.OutOfMemoryError";

/// The error that ended `ExportPcode.java`'s export, from the first line of the Ghidra log at
/// `log_path` that has one: what follows [`EXPORT_ERROR`] there.
fn log_export_error(log_path: &Path) -> Option<String> {
    let contents = fs::read(log_path).ok()?;
    let text = String::from_utf8_lossy(&contents);
    text.lines()
        .find_map(|line| line.split_once(EXPORT_ERROR))
        .map(|(_, error)| error.trim().to_string())
}

/// The exception a script threw, from the first line of the Ghidra log at `log_path` that
/// reports one. This catches what the script throws without [`EXPORT_ERROR`]; it relies on the
/// wording of Ghidra's log, which ctadl does not control.
fn log_script_error(log_path: &Path) -> Option<String> {
    let contents = fs::read(log_path).ok()?;
    let text = String::from_utf8_lossy(&contents);
    let line = text.lines().find(|line| line.contains(SCRIPT_ERROR))?;
    // `ERROR REPORT SCRIPT ERROR:  (HeadlessAnalyzer) <exception>`: keep the exception.
    let error = line
        .split_once(SCRIPT_ERROR_SOURCE)
        .map_or(line, |(_, e)| e);
    Some(error.trim().to_string())
}

/// What analyzeHeadless (Ghidra 12) logs when a script throws, and the logger name after it.
const SCRIPT_ERROR: &str = "REPORT SCRIPT ERROR";
const SCRIPT_ERROR_SOURCE: &str = "(HeadlessAnalyzer)";

/// The export script, which ctadl writes out for Ghidra to run.
const EXPORT_SCRIPT: &str = include_str!("../../../readers/pcode-reader/ExportPcode.java");

/// The script that fixes the prototypes of a binary ctadl imported before the export script
/// decompiles it; its header says how.
const PREPARE_SCRIPT: &str = include_str!("../../../readers/pcode-reader/PrepareExport.java");

/// `PrepareExport.java`'s argument for the binary `artifact`: a file in `dir` holding the JNI
/// prototypes its `RegisterNatives` tables imply ([`crate::jni_registry::ghidra_signatures`]),
/// or `-` when it has none, including when it cannot be read: the import reports that itself.
fn jni_signatures_arg(artifact: &Path, dir: &Path) -> Result<std::ffi::OsString, Error> {
    let Some(lines) = fs::read(artifact)
        .ok()
        .and_then(|data| crate::jni_registry::ghidra_signatures(&data))
    else {
        return Ok("-".into());
    };
    log::info!(
        "jni registry: giving Ghidra the JNI prototypes of {} RegisterNatives function(s)",
        lines.lines().count()
    );
    let path = dir.join("jni-signatures.tsv");
    fs::write(&path, lines).err_context(|| format!("writing {}", path.display()))?;
    Ok(path.into_os_string())
}

/// Begins the message of an error that ends `ExportPcode.java`'s export: its `EXPORT_ERROR`.
/// analyzeHeadless only logs what a script throws and exits 0, so the log is where it is found.
const EXPORT_ERROR: &str = "CTADL export error: ";

/// The last [`GHIDRA_LOG_TAIL_LINES`] lines of `log_path`, formatted for
/// inclusion in an error message. Best-effort: an unreadable or empty log yields
/// an empty string rather than masking the failure being reported.
fn log_tail(log_path: &Path) -> String {
    let Ok(contents) = fs::read(log_path) else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&contents);
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let start = lines.len().saturating_sub(GHIDRA_LOG_TAIL_LINES);
    let mut out = format!("last {} line(s) of Ghidra output:\n", lines.len() - start);
    for line in &lines[start..] {
        out.push_str("  ");
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Gzip every `*.facts` file in `facts_dir` in place, replacing it with a
/// `*.facts.gz` sibling and removing the original.
///
/// Ghidra emits ~100 tab-separated fact tables; compressing them keeps the
/// store small. Files already ending in `.facts.gz` are skipped, which makes this
/// idempotent and safe to re-run on the `CTADL_REUSE_FACTS` reuse path. Each file
/// is written to a `.tmp` sibling and renamed over the final `.gz`, so an
/// interrupted run never leaves a truncated `.gz` behind.
pub fn compress_facts_dir(facts_dir: &Path) -> Result<(), Error> {
    let compressed = compress_facts_keeping_originals(facts_dir)?;
    remove_compressed_originals(&compressed)
}

/// [`compress_facts_dir`] without removing the originals: returns the `*.facts` files it
/// compressed, still in place beside their `.gz`, for [`remove_compressed_originals`].
///
/// This is what lets the tables be read while they are being compressed: the reader prefers a
/// plain table, which is never removed from under it, and it does not inflate it.
pub fn compress_facts_keeping_originals(facts_dir: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut entries: Vec<(u64, PathBuf)> = fs::read_dir(facts_dir)
        .err_context(|| format!("listing pcode facts dir: {}", facts_dir.display()))?
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_str();
            matches!(name, Some(name) if name.ends_with(".facts"))
        })
        .map(|entry| (entry.metadata().map_or(0, |m| m.len()), entry.path()))
        .collect();
    // Largest first, so the biggest table, which takes longest, does not start last.
    entries.sort_by(|a, b| b.0.cmp(&a.0));

    entries
        .par_iter()
        .try_for_each(|(_, path)| compress_one_fact_file(path))?;
    Ok(entries.into_iter().map(|(_, path)| path).collect())
}

/// Removes the `*.facts` files that [`compress_facts_keeping_originals`] compressed.
pub fn remove_compressed_originals(paths: &[PathBuf]) -> Result<(), Error> {
    for path in paths {
        fs::remove_file(path).err_context(|| format!("removing fact file: {}", path.display()))?;
    }
    Ok(())
}

/// The deflate level fact tables are compressed at. Below the default of 6 because compressing
/// is the largest cost of an import after Ghidra: a level lower saves much more time than it
/// costs in size, and reading is no slower.
const FACTS_COMPRESSION: u32 = 5;

/// Gzip a single `*.facts` file into a `*.facts.gz` sibling, via a `.tmp` and a
/// rename.
///
/// A large table is compressed a piece at a time on the rayon pool, so that one table does
/// not take a thread for seconds while the others are done: each piece is deflated on its
/// own and ended with a sync flush, and the pieces are joined into one gzip member, whose
/// checksum is combined from theirs. This is how `pigz` does it, and any gzip reader reads
/// it. Pieces do not share a dictionary, which costs a fraction of a percent of the size.
fn compress_one_fact_file(path: &Path) -> Result<(), Error> {
    use std::io::{Read, Write};

    /// The size of a piece.
    const PIECE: usize = 1 << 20;
    /// How many pieces of one table are read and compressed at a time, which bounds the
    /// memory a table takes.
    const WINDOW: usize = 8;

    let gz_path = {
        let mut name = path.as_os_str().to_owned();
        name.push(".gz");
        PathBuf::from(name)
    };
    let tmp_path = {
        let mut name = gz_path.as_os_str().to_owned();
        name.push(".tmp");
        PathBuf::from(name)
    };
    let opening = || format!("opening fact file: {}", path.display());
    let compressing = || format!("compressing fact file: {}", path.display());

    let mut input = fs::File::open(path).err_context(opening)?;
    let len = input.metadata().err_context(opening)?.len();
    let output = fs::File::create(&tmp_path)
        .err_context(|| format!("creating compressed fact file: {}", tmp_path.display()))?;

    if len <= PIECE as u64 {
        let mut encoder = GzEncoder::new(output, Compression::new(FACTS_COMPRESSION));
        std::io::copy(&mut input, &mut encoder).err_context(compressing)?;
        encoder.finish().err_context(compressing)?;
    } else {
        let mut output = std::io::BufWriter::new(output);
        // A gzip header with no name, no time and an unknown OS.
        output
            .write_all(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff])
            .err_context(compressing)?;
        let mut crc = crc32fast::Hasher::new();
        let mut total: u64 = 0;
        let mut pieces: Vec<Vec<u8>> = Vec::with_capacity(WINDOW);
        loop {
            pieces.clear();
            for _ in 0..WINDOW {
                let mut piece = Vec::with_capacity(PIECE);
                (&mut input)
                    .take(PIECE as u64)
                    .read_to_end(&mut piece)
                    .err_context(compressing)?;
                if piece.is_empty() {
                    break;
                }
                pieces.push(piece);
            }
            total += pieces.iter().map(|p| p.len() as u64).sum::<u64>();
            // Only the end of the file makes a piece short. A window that ends exactly at the
            // end is not known to be the last, and the next, empty, one ends the stream.
            let last = pieces.len() < WINDOW || pieces.last().is_some_and(|p| p.len() < PIECE);
            let n = pieces.len();
            let deflated: Vec<(Vec<u8>, crc32fast::Hasher)> = pieces
                .par_iter()
                .enumerate()
                .map(|(i, piece)| {
                    let finish = last && i + 1 == n;
                    let mut piece_crc = crc32fast::Hasher::new();
                    piece_crc.update(piece);
                    deflate_piece(piece, finish).map(|d| (d, piece_crc))
                })
                .collect::<Result<_, _>>()
                .err_context(compressing)?;
            for (bytes, piece_crc) in &deflated {
                crc.combine(piece_crc);
                output.write_all(bytes).err_context(compressing)?;
            }
            if last {
                if n == 0 {
                    // Every piece so far ended with a sync flush; end the stream.
                    output
                        .write_all(&deflate_piece(&[], true).err_context(compressing)?)
                        .err_context(compressing)?;
                }
                break;
            }
        }
        output
            .write_all(&crc.finalize().to_le_bytes())
            .err_context(compressing)?;
        output
            .write_all(&(total as u32).to_le_bytes())
            .err_context(compressing)?;
        output
            .into_inner()
            .map_err(|e| e.into_error())
            .err_context(compressing)?;
    }

    fs::rename(&tmp_path, &gz_path)
        .err_context(|| format!("renaming compressed fact file to: {}", gz_path.display()))?;

    Ok(())
}

/// `piece` as raw deflate data: ended with a sync flush, so that the next piece's data can
/// follow it, or, for the last piece, ending the stream.
fn deflate_piece(piece: &[u8], finish: bool) -> std::io::Result<Vec<u8>> {
    use flate2::{Compress, FlushCompress, Status};
    let flush = if finish {
        FlushCompress::Finish
    } else {
        FlushCompress::Sync
    };
    let mut compress = Compress::new(Compression::new(FACTS_COMPRESSION), false);
    let mut out = Vec::with_capacity(piece.len() / 4 + 64);
    let mut input = piece;
    loop {
        if out.capacity() - out.len() < 64 {
            out.reserve(out.capacity().max(4096));
        }
        let before = compress.total_in();
        let status = compress
            .compress_vec(input, &mut out, flush)
            .map_err(std::io::Error::other)?;
        input = &input[(compress.total_in() - before) as usize..];
        let done = match status {
            Status::StreamEnd => true,
            // A flush is complete once all the input is taken and the output did not fill up.
            Status::Ok | Status::BufError => {
                !finish && input.is_empty() && out.len() < out.capacity()
            }
        };
        if done {
            return Ok(out);
        }
    }
}

/// True when a Ghidra install can be located and it has an `analyzeHeadless`.
///
/// Purely a probe: it touches nothing and starts nothing. A caller that would
/// otherwise do expensive setup (extracting native libraries out of an APK, say)
/// asks first, so a machine without Ghidra degrades to a warning instead of doing
/// the work and then failing.
pub(crate) fn available() -> bool {
    find_ghidra_base()
        .and_then(|base| find_analyze_headless(&base))
        .is_ok()
}

fn find_ghidra_base() -> Result<PathBuf, Error> {
    if let Ok(ghidra_home) = env::var("GHIDRA_HOME") {
        return Ok(PathBuf::from(ghidra_home));
    }

    if let Ok(ghidra_bin) = which::which("ghidra")
        && let Ok(ghidra_bin) = ghidra_bin.canonicalize()
        && let Some(parent) = ghidra_bin.parent()
    {
        return Ok(parent.to_path_buf());
    }

    Err(Error::PcodeConversion(
        "Could not find Ghidra. Set GHIDRA_HOME or add 'ghidra' to PATH.".to_string(),
    ))
}

fn find_analyze_headless(ghidra_base: &Path) -> Result<PathBuf, Error> {
    let candidates = [
        ghidra_base
            .parent()
            .map(|p| p.join("lib/ghidra/support/analyzeHeadless")),
        Some(ghidra_base.join("support/analyzeHeadless")),
    ];

    for candidate in candidates.into_iter().flatten() {
        if candidate.exists() {
            return Ok(candidate);
        }
    }

    Err(Error::PcodeConversion(format!(
        "Could not find Ghidra analyzeHeadless from ghidra directory {}",
        ghidra_base.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- Source detection (fast; no Ghidra required) ---------------------------
    //
    // The end-to-end test that actually builds a Ghidra project and exports pcode
    // from it lives in the xtask regression suite (`cargo xtask regression`, case
    // `Pcode:GhidraProject`), which runs under Nix where Ghidra is guaranteed to be
    // present.

    #[test]
    fn detect_ordinary_file_is_binary() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("prog");
        fs::write(&bin, b"\x7fELF").unwrap();
        assert_eq!(
            GhidraSource::detect(&bin).unwrap(),
            GhidraSource::Binary(bin)
        );
    }

    #[test]
    fn detect_gpr_file_is_project() {
        let dir = tempfile::tempdir().unwrap();
        let gpr = dir.path().join("myproj.gpr");
        fs::write(&gpr, b"").unwrap();
        assert_eq!(
            GhidraSource::detect(&gpr).unwrap(),
            GhidraSource::Project {
                location: dir.path().to_path_buf(),
                name: "myproj".to_string(),
                program: None,
            }
        );
    }

    #[test]
    fn detect_project_directory_with_single_gpr() {
        let dir = tempfile::tempdir().unwrap();
        // A real project also has a `<name>.rep` directory next to the `.gpr`.
        fs::write(dir.path().join("myproj.gpr"), b"").unwrap();
        fs::create_dir(dir.path().join("myproj.rep")).unwrap();
        assert_eq!(
            GhidraSource::detect(dir.path()).unwrap(),
            GhidraSource::Project {
                location: dir.path().to_path_buf(),
                name: "myproj".to_string(),
                program: None,
            }
        );
    }

    #[test]
    fn detect_directory_without_gpr_is_binary() {
        // A directory of, say, sources is not a Ghidra project.
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.c"), b"").unwrap();
        assert_eq!(
            GhidraSource::detect(dir.path()).unwrap(),
            GhidraSource::Binary(dir.path().to_path_buf())
        );
    }

    #[test]
    fn detect_directory_with_two_gprs_is_not_a_project() {
        // Ambiguous: two projects side by side. Don't guess -- treat as a plain path.
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("one.gpr"), b"").unwrap();
        fs::write(dir.path().join("two.gpr"), b"").unwrap();
        assert!(matches!(
            GhidraSource::detect(dir.path()).unwrap(),
            GhidraSource::Binary(_)
        ));
    }

    #[test]
    fn detect_server_url() {
        let url = Path::new("ghidra://example.com:13100/myrepo/folder");
        assert_eq!(
            GhidraSource::detect(url).unwrap(),
            GhidraSource::Server {
                url: "ghidra://example.com:13100/myrepo/folder".to_string(),
                program: None,
            }
        );
    }

    // --- Fact compression ------------------------------------------------------

    #[test]
    fn jvm_args_are_headless() {
        for jobs in [0, 1, 16] {
            assert!(
                jvm_args(jobs).starts_with("-Djava.awt.headless=true "),
                "{jobs}"
            );
        }
    }

    #[test]
    fn jvm_args_leave_the_core_count_alone_by_default() {
        assert!(!jvm_args(0).contains("ActiveProcessorCount"));
    }

    #[test]
    fn jvm_args_cap_the_core_count_and_helper_threads() {
        let one = jvm_args(1);
        assert!(one.contains("-XX:ActiveProcessorCount=1 "));
        assert!(one.contains("-XX:ParallelGCThreads=1 "));
        assert!(one.ends_with("-XX:CICompilerCount=2"));
        let many = jvm_args(16);
        assert!(many.contains("-XX:ActiveProcessorCount=16 "));
        assert!(many.contains("-XX:ParallelGCThreads=4 "));
        assert!(many.ends_with("-XX:CICompilerCount=4"));
    }

    fn gunzip(path: &Path) -> Vec<u8> {
        use std::io::Read;
        let mut decoder = flate2::read::GzDecoder::new(fs::File::open(path).unwrap());
        let mut out = Vec::new();
        decoder.read_to_end(&mut out).unwrap();
        out
    }

    #[test]
    fn compress_replaces_facts_with_gz_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let facts = dir.path().join("PCODE_INPUT.facts");
        let content = b"a\t1\nb\t2\n";
        fs::write(&facts, content).unwrap();

        compress_facts_dir(dir.path()).unwrap();

        let gz = dir.path().join("PCODE_INPUT.facts.gz");
        assert!(!facts.exists(), "original .facts should be removed");
        assert!(gz.exists(), ".facts.gz should be created");
        assert_eq!(gunzip(&gz), content);
        // No leftover temp file from the write-then-rename.
        assert!(!dir.path().join("PCODE_INPUT.facts.gz.tmp").exists());
    }

    #[test]
    fn compress_skips_already_compressed_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        // A pre-existing `.gz` (e.g. from an earlier run) must be left untouched so
        // re-running on the reuse path is a no-op.
        let gz = dir.path().join("DONE.facts.gz");
        let gz_bytes = {
            let mut e = GzEncoder::new(Vec::new(), Compression::default());
            std::io::Write::write_all(&mut e, b"already\tcompressed\n").unwrap();
            e.finish().unwrap()
        };
        fs::write(&gz, &gz_bytes).unwrap();

        // A fresh `.facts` alongside it should get compressed.
        let facts = dir.path().join("FRESH.facts");
        fs::write(&facts, b"x\t9\n").unwrap();

        compress_facts_dir(dir.path()).unwrap();
        // Untouched pre-existing gz.
        assert_eq!(fs::read(&gz).unwrap(), gz_bytes);
        assert_eq!(gunzip(&dir.path().join("FRESH.facts.gz")), b"x\t9\n");

        // Second run has nothing to do and leaves everything as-is.
        compress_facts_dir(dir.path()).unwrap();
        assert_eq!(fs::read(&gz).unwrap(), gz_bytes);
        assert_eq!(gunzip(&dir.path().join("FRESH.facts.gz")), b"x\t9\n");
    }

    /// What Ghidra 12 logs when a decompiler task runs out of heap, which it then carries on past.
    #[test]
    fn an_out_of_memory_error_anywhere_in_the_log_is_found() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!ran_out_of_memory(dir.path()));
        let log = dir.path().join(GHIDRA_LOG_NAME);
        fs::write(
            &log,
            "INFO  analysis done\nINFO  REPORT: Import succeeded\n",
        )
        .unwrap();
        assert!(!ran_out_of_memory(dir.path()));
        fs::write(
            &log,
            "INFO  start\nERROR Unexpected exception getting Decompiler result \
             (InternalResultListener) java.util.concurrent.ExecutionException: \
             java.lang.OutOfMemoryError: Java heap space\nINFO  REPORT: Import succeeded\n",
        )
        .unwrap();
        assert!(ran_out_of_memory(dir.path()));
    }

    /// A table bigger than a piece is compressed in pieces, into one gzip member that a
    /// reader of a single member reads whole, however its size falls on the pieces.
    #[test]
    fn compress_a_large_table_in_pieces_round_trips() {
        const MIB: usize = 1 << 20;
        for len in [MIB + 1, 16 * MIB, 16 * MIB + 5, 33 * MIB - 7] {
            let dir = tempfile::tempdir().unwrap();
            let facts = dir.path().join("BIG.facts");
            let content: Vec<u8> = (0..len)
                .map(|i| b"abcdefghij\t0123456789\n"[(i * 7 + i / 1000) % 22])
                .collect();
            fs::write(&facts, &content).unwrap();
            compress_facts_dir(dir.path()).unwrap();
            assert!(
                gunzip(&dir.path().join("BIG.facts.gz")) == content,
                "{len} bytes"
            );
        }
    }

    #[test]
    fn compress_leaves_non_facts_files_alone() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), b"hi").unwrap();
        compress_facts_dir(dir.path()).unwrap();
        assert!(dir.path().join("notes.txt").exists());
        assert!(!dir.path().join("notes.txt.gz").exists());
    }
}
