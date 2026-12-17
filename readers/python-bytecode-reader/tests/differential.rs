//! Differential round-trip test (the strongest reader test): run the serializer
//! twice — once as stable text, once as the JSON oracle — parse the stable text
//! with the reader, deserialize the JSON with serde, and assert the two
//! `BytecodeFile`s are equal.
//!
//! Both outputs derive from the *same* normalized records inside the serializer,
//! so any mismatch is a reader (grammar/extraction) bug.
//!
//! Self-skips (prints a note, passes) when no Python interpreter is available, so
//! `cargo test` stays green on a machine without one. Set `PYTHON` (or have
//! `python3` on PATH) to exercise it; repeat with `PYTHON=python3.11 …` for
//! multi-version coverage.

use std::io::Write;
use std::path::Path;

use python_bytecode_reader::serialize::{Format, run_serializer};
use python_bytecode_reader::{BytecodeFile, CodeObject, MAX_NESTING, SerializeError, parse};

/// True if we have no interpreter — used to self-skip rather than fail.
fn interpreter_missing(err: &SerializeError) -> bool {
    matches!(err, SerializeError::NoInterpreter)
}

/// Serialize `source` twice and assert the reader's parse of the stable text
/// equals the JSON oracle. Returns `false` if Python is unavailable (skip).
fn check_source(source: &Path) -> bool {
    try_check_source(source).unwrap_or_else(|stderr| {
        panic!("stable serialize failed: python source does not compile:\n{stderr}")
    })
}

/// [`check_source`], except that a source CPython cannot compile is `Err`
/// with the compiler's stderr instead of a panic.
fn try_check_source(source: &Path) -> Result<bool, String> {
    let stable = match run_serializer(source, Format::Stable) {
        Ok(s) => s,
        Err(e) if interpreter_missing(&e) => return Ok(false),
        Err(SerializeError::Compile { stderr }) => return Err(stderr),
        Err(e) => panic!("stable serialize failed for {}: {e}", source.display()),
    };
    let json = match run_serializer(source, Format::Json) {
        Ok(s) => s,
        Err(e) if interpreter_missing(&e) => return Ok(false),
        Err(e) => panic!("json serialize failed for {}: {e}", source.display()),
    };

    let parsed: BytecodeFile = parse(&stable).expect("reader parses stable text");
    let oracle: BytecodeFile = serde_json::from_str(&json).expect("deserialize json oracle");

    assert_eq!(
        parsed,
        oracle,
        "reader disagreed with the JSON oracle for {}",
        source.display()
    );

    // Structural sanity: at least one code object, and every instruction has an
    // opname (so a silently-empty parse can't pass).
    assert!(!parsed.code_objects.is_empty());
    for co in &parsed.code_objects {
        for insn in &co.instructions {
            assert!(!insn.opname.is_empty());
        }
    }
    Ok(true)
}

/// A collection of Python snippets exercising the format's corners.
const SNIPPETS: &[(&str, &str)] = &[
    ("straight_line", "def f(a):\n    b = a\n    return b\n"),
    (
        "branch_and_call",
        "def g(x):\n    if x:\n        y = h(x)\n    else:\n        y = 0\n    return y\n\ndef h(z):\n    return z\n",
    ),
    (
        "closures_and_comprehension",
        "def outer(items):\n    total = 0\n    def inner(v):\n        return v + total\n    return [inner(i) for i in items]\n",
    ),
    (
        "strings_and_unicode",
        "def s():\n    a = \"caf\\u00e9\"\n    b = \"tab\\there\"\n    c = \"emoji \\U0001F600\"\n    return (a, b, c)\n",
    ),
    (
        "attributes_and_subscript",
        "def m(o, k):\n    o.field = o.other\n    return o[k]\n",
    ),
    (
        "loops",
        "def loop(n):\n    acc = 0\n    for i in range(n):\n        acc = acc + i\n    while acc > 0:\n        acc = acc - 1\n    return acc\n",
    ),
];

#[test]
fn differential_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let mut skipped = false;
    for (name, code) in SNIPPETS {
        let path = dir.path().join(format!("{name}.py"));
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(code.as_bytes()).unwrap();
        drop(f);
        if !check_source(&path) {
            skipped = true;
            break;
        }
    }
    if skipped {
        eprintln!(
            "SKIP differential_round_trip: no Python interpreter (set PYTHON or add python3 to PATH)"
        );
    }
}

/// The stack imports run on (`ctadl-frontends`' import budget).
const IMPORT_STACK: usize = 16 << 20;

/// Depth of a code object tree; a code object with no nested ones is depth 1.
fn depth(co: &CodeObject) -> usize {
    1 + co.nested_code_objects.iter().map(depth).max().unwrap_or(0)
}

/// A module of `lambdas` nested lambdas: its code objects nest `lambdas + 1`
/// deep, the module being depth 1.
fn nested_lambdas(dir: &Path, lambdas: usize) -> std::path::PathBuf {
    let path = dir.join(format!("lambdas{lambdas}.py"));
    std::fs::write(&path, format!("f = {}0\n", "lambda: ".repeat(lambdas))).unwrap();
    path
}

/// The printer refuses a program nested deeper than `MAX_NESTING`, and prints
/// one nested exactly `MAX_NESTING` deep, which the reader parses on the
/// import stack.
#[test]
#[ignore = "red: phase 2"]
fn printer_bounds_nesting() {
    let dir = tempfile::tempdir().unwrap();

    let too_deep = nested_lambdas(dir.path(), MAX_NESTING);
    match run_serializer(&too_deep, Format::Stable) {
        Err(e) if interpreter_missing(&e) => {
            eprintln!("SKIP printer_bounds_nesting: no Python interpreter");
            return;
        }
        Err(SerializeError::Python { stderr, .. }) => {
            let want = format!("code objects nest deeper than {MAX_NESTING}");
            assert!(
                stderr.contains(&want),
                "expected {want:?} in the printer's stderr: {stderr}"
            );
        }
        Err(e) => panic!("expected the printer to refuse the program, got: {e}"),
        Ok(_) => panic!("the printer printed a program nested deeper than {MAX_NESTING}"),
    }

    let deepest = nested_lambdas(dir.path(), MAX_NESTING - 1);
    let text = run_serializer(&deepest, Format::Stable)
        .unwrap_or_else(|e| panic!("the printer refused a program {MAX_NESTING} deep: {e}"));
    let parsed_depth = std::thread::Builder::new()
        .stack_size(IMPORT_STACK)
        .spawn(move || {
            let file = parse(&text).unwrap_or_else(|e| panic!("parse failed: {e}"));
            depth(&file.code_objects[0])
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(parsed_depth, MAX_NESTING);
}

/// The differential comparison on every source file listed, one path per line,
/// in the file `PYBC_DIFFERENTIAL_FILES` names. A file CPython cannot compile
/// is skipped and listed; any other failure fails the test.
#[test]
#[ignore = "opt-in: set PYBC_DIFFERENTIAL_FILES"]
fn differential_files() {
    let list = std::env::var_os("PYBC_DIFFERENTIAL_FILES")
        .expect("set PYBC_DIFFERENTIAL_FILES to a file listing source paths");
    let list = std::fs::read_to_string(&list)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", Path::new(&list).display()));
    let mut checked = 0;
    let mut skipped = Vec::new();
    for line in list.lines().filter(|l| !l.trim().is_empty()) {
        let source = Path::new(line);
        match try_check_source(source) {
            Ok(true) => checked += 1,
            Ok(false) => panic!("no Python interpreter: set PYTHON or add python3 to PATH"),
            Err(_) => skipped.push(line),
        }
    }
    eprintln!(
        "differential_files: {checked} checked, {} skipped (do not compile)",
        skipped.len()
    );
    for line in &skipped {
        eprintln!("skipped: {line}");
    }
}

/// Locate the interpreter the serializer would use for source (`PYTHON`, else
/// `python3`), or `None` to self-skip when no interpreter is present.
fn default_interpreter() -> Option<std::path::PathBuf> {
    match std::env::var_os("PYTHON") {
        Some(p) => Some(std::path::PathBuf::from(p)),
        None => which::which("python3").ok(),
    }
}

/// Compile `source` under `python` into `cfile`, a real `.pyc` carrying that
/// interpreter's bytecode magic.
fn compile_pyc(python: &Path, source: &Path, cfile: &Path) {
    let status = std::process::Command::new(python)
        .arg("-c")
        .arg(format!(
            "import py_compile; py_compile.compile(r'{}', cfile=r'{}', doraise=True)",
            source.display(),
            cfile.display()
        ))
        .status()
        .expect("run py_compile");
    assert!(status.success(), "py_compile failed");
}

/// The `.pyc` path: compile a source to a real `.pyc` and check it round-trips
/// the same way source does — this exercises the version-matching dispatch
/// ([`find_matching_interpreter`]) on its happy path.
#[test]
fn differential_pyc() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("mod.py");
    std::fs::write(&src, b"def f(a):\n    b = a\n    return b\n").unwrap();

    let Some(python) = default_interpreter() else {
        eprintln!("SKIP differential_pyc: no Python interpreter");
        return;
    };
    let pyc = dir.path().join("mod.pyc");
    compile_pyc(&python, &src, &pyc);
    check_source(&pyc);
}

/// A `.pyc` whose bytecode magic matches no available interpreter must be
/// *refused* — never handed to `marshal`, which could crash or return garbage.
/// We corrupt the magic of a real `.pyc` and assert a clean, actionable error.
#[test]
fn pyc_magic_mismatch_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("mod.py");
    std::fs::write(&src, b"def f(a):\n    return a\n").unwrap();

    let Some(python) = default_interpreter() else {
        eprintln!("SKIP pyc_magic_mismatch_is_refused: no Python interpreter");
        return;
    };
    let pyc = dir.path().join("mod.pyc");
    compile_pyc(&python, &src, &pyc);

    // Flip a magic byte so it matches no real interpreter's bytecode version.
    let mut data = std::fs::read(&pyc).unwrap();
    data[0] ^= 0xFF;
    std::fs::write(&pyc, &data).unwrap();

    let err = run_serializer(&pyc, Format::Stable)
        .expect_err("mismatched-magic .pyc must be rejected, not marshalled");
    match err {
        SerializeError::NoMatchingInterpreter { magic, tried, .. } => {
            // The reported magic is the corrupted file's, and we recorded the
            // interpreters we probed (at least the default one).
            assert_eq!(magic.len(), 8, "magic is 4 bytes as hex: {magic}");
            assert!(!tried.is_empty(), "should list the interpreters tried");
        }
        other => panic!("expected NoMatchingInterpreter, got: {other}"),
    }
}

/// A too-short `.pyc` (fewer than the 4 magic bytes) yields a located `Pyc`
/// error rather than a panic or an out-of-bounds read. Needs no interpreter.
#[test]
fn truncated_pyc_is_a_clean_error() {
    let dir = tempfile::tempdir().unwrap();
    let pyc = dir.path().join("short.pyc");
    std::fs::write(&pyc, b"\xf3\x0d").unwrap(); // 2 bytes: shorter than the magic

    let err = run_serializer(&pyc, Format::Stable).expect_err("truncated .pyc must error");
    match err {
        SerializeError::Pyc { path, .. } => assert!(path.ends_with("short.pyc")),
        other => panic!("expected Pyc error, got: {other}"),
    }
}

/// Backstop: even if dispatch is bypassed and a mismatched interpreter is forced
/// onto a `.pyc` directly, the Python `_load_code` guard refuses to `marshal` it
/// (exiting non-zero with a magic-mismatch message) instead of risking a crash.
#[test]
fn python_guard_refuses_mismatched_magic() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("mod.py");
    std::fs::write(&src, b"def f(a):\n    return a\n").unwrap();

    let Some(python) = default_interpreter() else {
        eprintln!("SKIP python_guard_refuses_mismatched_magic: no Python interpreter");
        return;
    };
    let pyc = dir.path().join("mod.pyc");
    compile_pyc(&python, &src, &pyc);
    let mut data = std::fs::read(&pyc).unwrap();
    data[0] ^= 0xFF; // corrupt magic -> won't match this interpreter
    std::fs::write(&pyc, &data).unwrap();

    // Invoke the module directly (bypassing Rust dispatch) against the very
    // interpreter that just compiled it — the guard must still refuse.
    let pkg_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("python");
    let output = std::process::Command::new(&python)
        .env("PYTHONPATH", &pkg_root)
        .args(["-m", "bytecode_text"])
        .arg(&pyc)
        .output()
        .expect("run bytecode_text module");
    assert!(
        !output.status.success(),
        "guard should reject mismatched .pyc"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("does not match this interpreter"),
        "guard message missing; stderr was: {stderr}"
    );
}
