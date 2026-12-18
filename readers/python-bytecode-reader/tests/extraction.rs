//! Grammar + extraction unit tests: fixed stable-text strings → exact typed
//! records. No Python is spawned. Also covers malformed input (structured,
//! located errors; never panics).

use python_bytecode_reader::model::*;
use python_bytecode_reader::{MAX_NESTING, ParseError, parse};

/// The header of every text in the current format.
const HEADER: &str = "bytecode_format 2\n";

/// The stack imports run on (`ctadl-frontends`' import budget).
const IMPORT_STACK: usize = 16 << 20;

/// A `code_object` record with all ten fields in the format's order, one per
/// line, followed by `children` (instruction and nested code object records)
/// and the closing brace. A field takes its value from `fields` when named
/// there, and otherwise the value that parses to [`CodeObject::default()`].
fn code_object(fields: &[(&str, &str)], children: &str) -> String {
    const DEFAULTS: [(&str, &str); 10] = [
        ("name", r#""""#),
        ("qualname", r#""""#),
        ("filename", r#""""#),
        ("first_line", "none"),
        ("flags", "0"),
        ("arg_count", "0"),
        ("kwonly_count", "0"),
        ("names", "[]"),
        ("varnames", "[]"),
        ("consts", "[]"),
    ];
    format!(
        "code_object {{\n{}{children}}}\n",
        record(&DEFAULTS, fields)
    )
}

/// An `instruction` record with all ten fields in the format's order, one per
/// line. A field takes its value from `fields` when named there, and otherwise
/// a `none`, zero, false or empty value (the opname is `NOP`).
fn instruction(fields: &[(&str, &str)]) -> String {
    const DEFAULTS: [(&str, &str); 10] = [
        ("offset", "0"),
        ("opname", "NOP"),
        ("opcode", "0"),
        ("arg", "none"),
        ("argval", "none"),
        ("argrepr", "none"),
        ("starts_line", "none"),
        ("is_jump_target", "false"),
        ("jump_targets", "[]"),
        ("position", "none"),
    ];
    format!("instruction {{\n{}}}\n", record(&DEFAULTS, fields))
}

fn record(defaults: &[(&str, &str)], fields: &[(&str, &str)]) -> String {
    for (name, _) in fields {
        assert!(
            defaults.iter().any(|(d, _)| d == name),
            "no field named {name}"
        );
    }
    defaults
        .iter()
        .map(|(name, default)| {
            let value = fields
                .iter()
                .find(|(f, _)| f == name)
                .map_or(*default, |(_, v)| *v);
            format!("  {name} {value}\n")
        })
        .collect()
}

#[test]
fn parses_minimal() {
    let text = format!("{HEADER}{}", code_object(&[], ""));
    let file = parse(&text).unwrap();
    assert_eq!(file.format_version, 2);
    assert_eq!(file.code_objects.len(), 1);
    assert_eq!(file.code_objects[0], CodeObject::default());
}

#[test]
fn parses_all_code_object_fields() {
    let text = r#"
bytecode_format 2
code_object {
  name       "outer"
  qualname   "mod.outer"
  filename   "example.py"
  first_line 3
  flags      67
  arg_count  2
  kwonly_count 1
  names    ["print", "x"]
  varnames ["x", "y"]
  consts   [none, int 1, str "hi", bool true, float "1.5", code 1]
}
"#;
    let co = &parse(text).unwrap().code_objects[0];
    assert_eq!(co.name, "outer");
    assert_eq!(co.qualname, "mod.outer");
    assert_eq!(co.filename, "example.py");
    assert_eq!(co.first_line, Some(3));
    assert_eq!(co.flags, 67);
    assert_eq!(co.arg_count, 2);
    assert_eq!(co.kwonly_count, 1);
    assert_eq!(co.names, vec!["print", "x"]);
    assert_eq!(co.varnames, vec!["x", "y"]);
    assert_eq!(
        co.consts,
        vec![
            ConstEntry::None,
            ConstEntry::Int(1),
            ConstEntry::Str("hi".into()),
            ConstEntry::Bool(true),
            ConstEntry::Float("1.5".into()),
            ConstEntry::Code(1),
        ]
    );
}

#[test]
fn parses_full_instruction() {
    let insn = r#"instruction {
    offset       2
    opname       LOAD_FAST
    opcode       124
    arg          0
    argval       str "x"
    argrepr      "x"
    starts_line  2
    is_jump_target false
    jump_targets []
    position     2:11-2:12
  }
"#;
    let text = format!("{HEADER}{}", code_object(&[], insn));
    let insn = &parse(&text).unwrap().code_objects[0].instructions[0];
    assert_eq!(insn.offset, 2);
    assert_eq!(insn.opname, "LOAD_FAST");
    assert_eq!(insn.opcode, 124);
    assert_eq!(insn.arg, Some(0));
    assert_eq!(insn.argval, ConstEntry::Str("x".into()));
    assert_eq!(insn.argrepr.as_deref(), Some("x"));
    assert_eq!(insn.starts_line, Some(2));
    assert!(!insn.is_jump_target);
    assert!(insn.jump_targets.is_empty());
    assert_eq!(
        insn.position,
        Some(Position {
            start_line: 2,
            start_column: 11,
            end_line: 2,
            end_column: 12,
        })
    );
}

#[test]
fn optional_none_values() {
    let insn = instruction(&[
        ("offset", "0"),
        ("opname", "NOP"),
        ("opcode", "9"),
        ("arg", "none"),
        ("argval", "none"),
        ("argrepr", "none"),
        ("starts_line", "none"),
        ("is_jump_target", "true"),
        ("jump_targets", "[4, 8]"),
        ("position", "none"),
    ]);
    let text = format!("{HEADER}{}", code_object(&[("first_line", "none")], &insn));
    let co = &parse(&text).unwrap().code_objects[0];
    assert_eq!(co.first_line, None);
    let insn = &co.instructions[0];
    assert_eq!(insn.arg, None);
    assert_eq!(insn.argval, ConstEntry::None);
    assert_eq!(insn.argrepr, None);
    assert_eq!(insn.starts_line, None);
    assert!(insn.is_jump_target);
    assert_eq!(insn.jump_targets, vec![4, 8]);
    assert_eq!(insn.position, None);
}

#[test]
fn escaped_strings_and_unicode() {
    // \n \t \" \\ and a BMP escape plus an astral surrogate pair (😀 = U+1F600).
    let consts = r#"[str "a\nb\tc\"d\\e", str "café", str "😀"]"#;
    let text = format!("{HEADER}{}", code_object(&[("consts", consts)], ""));
    let consts = &parse(&text).unwrap().code_objects[0].consts;
    assert_eq!(consts[0], ConstEntry::Str("a\nb\tc\"d\\e".into()));
    assert_eq!(consts[1], ConstEntry::Str("café".into()));
    assert_eq!(consts[2], ConstEntry::Str("😀".into()));
}

#[test]
fn negative_offsets_and_bytes_other_consts() {
    let insn = instruction(&[
        ("offset", "-1"),
        ("opname", "EXTENDED_ARG"),
        ("opcode", "144"),
        ("arg", "-5"),
    ]);
    let consts = r#"[bytes "\u0000ÿ", other "(1, 2)"]"#;
    let text = format!("{HEADER}{}", code_object(&[("consts", consts)], &insn));
    let co = &parse(&text).unwrap().code_objects[0];
    assert_eq!(co.consts[0], ConstEntry::Bytes("\u{0}\u{ff}".into()));
    assert_eq!(co.consts[1], ConstEntry::Other("(1, 2)".into()));
    assert_eq!(co.instructions[0].offset, -1);
    assert_eq!(co.instructions[0].arg, Some(-5));
}

#[test]
fn nested_code_objects() {
    let innermost = code_object(&[("name", r#""innermost""#)], "");
    let inner = code_object(
        &[("name", r#""inner""#), ("consts", "[code 2]")],
        &innermost,
    );
    let top = code_object(&[("name", r#""<module>""#), ("consts", "[code 1]")], &inner);
    let text = format!("{HEADER}{top}");
    let top = &parse(&text).unwrap().code_objects[0];
    assert_eq!(top.name, "<module>");
    assert_eq!(top.nested_code_objects.len(), 1);
    let inner = &top.nested_code_objects[0];
    assert_eq!(inner.name, "inner");
    assert_eq!(inner.nested_code_objects[0].name, "innermost");
}

#[test]
fn comments_are_ignored() {
    let text = format!(
        "\n# a leading comment\n{HEADER}{}",
        code_object(&[("name", r#""x"  # trailing comment"#)], "")
    );
    assert_eq!(parse(&text).unwrap().code_objects[0].name, "x");
}

/// Depth of a code object tree; a code object with no nested ones is depth 1.
fn depth(co: &CodeObject) -> usize {
    1 + co.nested_code_objects.iter().map(depth).max().unwrap_or(0)
}

#[test]
fn parses_at_max_nesting() {
    let record = code_object(&[], "");
    let open = record.strip_suffix("}\n").unwrap();
    let text = format!(
        "{HEADER}{}{}",
        open.repeat(MAX_NESTING),
        "}\n".repeat(MAX_NESTING)
    );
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

/// Code objects nested far past [`MAX_NESTING`] are an error, not a stack
/// overflow. An overflow aborts the whole process, so the test re-runs itself
/// as a child process, which parses on a thread with the import stack; the
/// parent sees the abort as a failed child rather than dying with it.
#[test]
fn rejects_deep_nesting() {
    const CHILD_ENV: &str = "CTADL_TEST_PYTHON_BYTECODE_REJECTS_DEEP_NESTING";
    if std::env::var_os(CHILD_ENV).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "rejects_deep_nesting", "--test-threads", "1"])
            .env(CHILD_ENV, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "the child failed ({}):\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        // `--exact` with a misspelled name runs nothing and succeeds.
        assert!(stdout.contains("1 passed"), "{stdout}");
        return;
    }
    let depth = 100_000;
    let record = code_object(&[], "");
    let open = record.strip_suffix("}\n").unwrap();
    let text = format!("{HEADER}{}{}", open.repeat(depth), "}\n".repeat(depth));
    let result = std::thread::Builder::new()
        .stack_size(IMPORT_STACK)
        .spawn(move || parse(&text).map(|_| ()))
        .unwrap()
        .join()
        .unwrap();
    match result {
        Err(ParseError::Extract { message, line, col }) => {
            assert_eq!(
                message,
                format!("code objects nest deeper than {MAX_NESTING}")
            );
            // The header is line 1, and each record's opening takes 11 lines,
            // so the first record too deep opens on line 2 + 11 * MAX_NESTING.
            assert_eq!((line, col), (2 + 11 * MAX_NESTING, 1));
        }
        other => panic!("expected a nesting error, got {other:?}"),
    }
}

// --- Semantic rejects (in the grammar, but a value does not convert) -------

#[test]
fn rejects_unsupported_version() {
    // A version-1 text in the old format, and an unknown version whose body is
    // not in the grammar: both are rejected at the version number.
    for text in [
        "bytecode_format 1\ncode_object { }",
        "bytecode_format 3\ncode_object { name }",
    ] {
        match parse(text).unwrap_err() {
            ParseError::Extract { message, line, col } => {
                assert!(
                    message.contains("unsupported bytecode_format version"),
                    "{text:?}: {message}"
                );
                assert_eq!((line, col), (1, 17), "{text:?}");
            }
            other => panic!("{text:?}: expected Extract, got {other:?}"),
        }
    }
}

#[test]
fn rejects_opcode_overflow() {
    // Syntactically a valid integer, but does not fit i64.
    let insn = instruction(&[("opcode", "999999999999999999999")]);
    let text = format!("{HEADER}{}", code_object(&[], &insn));
    match parse(&text).unwrap_err() {
        ParseError::Extract { message, line, col } => {
            assert!(message.contains("invalid integer"), "{message}");
            // Line 16 is `  opcode 999...`; the error is at the integer.
            assert_eq!((line, col), (16, 10));
        }
        other => panic!("expected Extract, got {other:?}"),
    }
}

#[test]
fn rejects_code_ref_overflow() {
    let text = format!(
        "{HEADER}{}",
        code_object(&[("consts", "[code 99999999999]")], "")
    );
    match parse(&text).unwrap_err() {
        ParseError::Extract { message, .. } => {
            assert!(message.contains("invalid u32"), "{message}")
        }
        other => panic!("expected Extract, got {other:?}"),
    }
}

#[test]
fn first_error_in_text_wins() {
    // A lone high surrogate on line 4 and an i64 overflow on line 9.
    let record = code_object(
        &[
            ("qualname", r#""\ud800x""#),
            ("kwonly_count", "99999999999999999999"),
        ],
        "",
    );
    let text = format!("{HEADER}{record}");
    match parse(&text).unwrap_err() {
        ParseError::Extract { message, line, col } => {
            assert!(message.contains("surrogate"), "{message}");
            // Line 4 is `  qualname "\ud800x"`; the error is at the opening quote.
            assert_eq!((line, col), (4, 12));
        }
        other => panic!("expected Extract, got {other:?}"),
    }

    // A syntax error after both wins over them.
    let broken = text.replace("  consts []\n", "  consts [,]\n");
    assert_ne!(broken, text);
    match parse(&broken).unwrap_err() {
        ParseError::Syntax { line, col, .. } => assert_eq!((line, col), (12, 11)),
        other => panic!("expected Syntax, got {other:?}"),
    }

    // An unsupported version wins over all of them.
    let versioned = broken.replace(HEADER, "bytecode_format 7\n");
    match parse(&versioned).unwrap_err() {
        ParseError::Extract { message, line, col } => {
            assert!(
                message.contains("unsupported bytecode_format version"),
                "{message}"
            );
            assert_eq!((line, col), (1, 17));
        }
        other => panic!("expected Extract, got {other:?}"),
    }
}

// --- Malformed input: structured error, never panics ----------------------

#[test]
fn malformed_inputs_never_panic() {
    let cases = [
        "",                                                          // empty
        "bytecode_format",                                           // truncated header
        "bytecode_format 2",                                         // no code object
        "bytecode_format 2\ncode_object {",                          // unterminated block
        "bytecode_format 2\ncode_object { name }",                   // missing value
        "bytecode_format 2\ncode_object { name \"x }",               // unterminated string
        "bytecode_format 2\ncode_object { flags abc }",              // non-integer
        "bytecode_format 2\ncode_object { bogus 1 }",                // unknown field
        "bytecode_format 2\ncode_object { instruction { opcode } }", // missing insn value
        "garbage",                                                   // total nonsense
    ];
    for case in cases {
        // Must return an Err, and crucially must not panic.
        let result = std::panic::catch_unwind(|| parse(case));
        let result = result.unwrap_or_else(|_| panic!("parse panicked on {case:?}"));
        assert!(result.is_err(), "expected error for {case:?}");
    }
}

#[test]
fn syntax_errors_are_located() {
    // In the complete record, line 3 is `name`, 4 `qualname`, 7 `flags` and 12
    // `consts`; fields start at column 3.
    let full = format!("{HEADER}{}", code_object(&[], ""));
    let edit = |from: &str, to: &str| {
        let edited = full.replace(from, to);
        assert_ne!(edited, full, "{from:?} not in the record");
        edited
    };
    let rows: [(&str, String, usize, usize, &str); 9] = [
        // Keywords are whole words.
        ("flags1", edit("  flags 0\n", "  flags1\n"), 7, 3, "flags"),
        (
            "bool booltrue",
            edit("  consts []\n", "  consts [bool booltrue]\n"),
            12,
            16,
            "true",
        ),
        // Every field, once, in order.
        ("missing field", edit("  flags 0\n", ""), 7, 3, "flags"),
        (
            "repeated field",
            edit("  name \"\"\n", "  name \"\"\n  name \"\"\n"),
            4,
            3,
            "qualname",
        ),
        (
            "misplaced field",
            edit(
                "  qualname \"\"\n  filename \"\"\n",
                "  filename \"\"\n  qualname \"\"\n",
            ),
            4,
            3,
            "qualname",
        ),
        // No raw control characters in a string.
        (
            "raw U+0001 in a string",
            edit("  name \"\"\n", "  name \"a\u{1}b\"\n"),
            3,
            8,
            "string",
        ),
        (
            "raw newline in a string",
            edit("  name \"\"\n", "  name \"a\nb\"\n"),
            3,
            8,
            "string",
        ),
        // A lone \r is not whitespace.
        (
            "lone carriage return",
            edit("  name \"\"\n", "  name \"\"\r"),
            3,
            10,
            "qualname",
        ),
        (
            "missing value",
            format!("{HEADER}code_object {{ name }}"),
            2,
            20,
            "string",
        ),
    ];
    for (what, text, want_line, want_col, want_expected) in rows {
        match parse(&text) {
            Err(ParseError::Syntax {
                expected,
                line,
                col,
            }) => {
                assert_eq!((line, col), (want_line, want_col), "{what}: {expected}");
                assert!(
                    expected.contains(want_expected),
                    "{what}: expected {want_expected:?} in {expected:?}"
                );
            }
            other => panic!("{what}: expected Syntax, got {other:?}"),
        }
    }
}
