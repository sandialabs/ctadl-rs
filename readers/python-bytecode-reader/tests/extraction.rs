//! Grammar + extraction unit tests: fixed stable-text strings → exact typed
//! records. No Python is spawned. Also covers malformed input (structured,
//! located errors; never panics).

use python_bytecode_reader::model::*;
use python_bytecode_reader::{ParseError, parse};

/// A minimal valid document with one empty code object.
const EMPTY: &str = r#"
bytecode_format 1
code_object { }
"#;

#[test]
fn parses_minimal() {
    let file = parse(EMPTY).unwrap();
    assert_eq!(file.format_version, 1);
    assert_eq!(file.code_objects.len(), 1);
    assert_eq!(file.code_objects[0], CodeObject::default());
}

#[test]
fn parses_all_code_object_fields() {
    let text = r#"
bytecode_format 1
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
    let text = r#"
bytecode_format 1
code_object {
  instruction {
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
}
"#;
    let insn = &parse(text).unwrap().code_objects[0].instructions[0];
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
    let text = r#"
bytecode_format 1
code_object {
  first_line none
  instruction {
    offset 0
    opname NOP
    opcode 9
    arg none
    argval none
    argrepr none
    starts_line none
    is_jump_target true
    jump_targets [4, 8]
    position none
  }
}
"#;
    let co = &parse(text).unwrap().code_objects[0];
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
    let text = r#"
bytecode_format 1
code_object {
  consts [str "a\nb\tc\"d\\e", str "café", str "😀"]
}
"#;
    let consts = &parse(text).unwrap().code_objects[0].consts;
    assert_eq!(consts[0], ConstEntry::Str("a\nb\tc\"d\\e".into()));
    assert_eq!(consts[1], ConstEntry::Str("café".into()));
    assert_eq!(consts[2], ConstEntry::Str("😀".into()));
}

#[test]
fn negative_offsets_and_bytes_other_consts() {
    let text = r#"
bytecode_format 1
code_object {
  consts [bytes "{NUL}ÿ", other "(1, 2)"]
  instruction {
    offset -1
    opname EXTENDED_ARG
    opcode 144
    arg -5
  }
}
"#
    .replace("{NUL}", "\0");
    let co = &parse(&text).unwrap().code_objects[0];
    assert_eq!(co.consts[0], ConstEntry::Bytes("\u{0}\u{ff}".into()));
    assert_eq!(co.consts[1], ConstEntry::Other("(1, 2)".into()));
    assert_eq!(co.instructions[0].offset, -1);
    assert_eq!(co.instructions[0].arg, Some(-5));
}

#[test]
fn nested_code_objects() {
    let text = r#"
bytecode_format 1
code_object {
  name "<module>"
  consts [code 1]
  code_object {
    name "inner"
    consts [code 2]
    code_object {
      name "innermost"
    }
  }
}
"#;
    let top = &parse(text).unwrap().code_objects[0];
    assert_eq!(top.name, "<module>");
    assert_eq!(top.nested_code_objects.len(), 1);
    let inner = &top.nested_code_objects[0];
    assert_eq!(inner.name, "inner");
    assert_eq!(inner.nested_code_objects[0].name, "innermost");
}

#[test]
fn comments_are_ignored() {
    let text = r#"
# a leading comment
bytecode_format 1
code_object {
  name "x"  # trailing comment
}
"#;
    assert_eq!(parse(text).unwrap().code_objects[0].name, "x");
}

// --- Extraction rejects (syntax accepts, semantics reject) ----------------

#[test]
fn rejects_unsupported_version() {
    let err = parse("bytecode_format 2\ncode_object { }").unwrap_err();
    match err {
        ParseError::Extract { message, .. } => assert!(message.contains("unsupported")),
        other => panic!("expected Extract, got {other:?}"),
    }
}

#[test]
fn rejects_opcode_overflow() {
    // Syntactically a valid integer, but does not fit i64.
    let text = "bytecode_format 1\ncode_object { instruction { opcode 999999999999999999999 } }";
    let err = parse(text).unwrap_err();
    match err {
        ParseError::Extract { message, line, .. } => {
            assert!(message.contains("invalid integer"));
            assert!(line >= 1);
        }
        other => panic!("expected Extract, got {other:?}"),
    }
}

#[test]
fn rejects_code_ref_overflow() {
    let text = "bytecode_format 1\ncode_object { consts [code 99999999999] }";
    assert!(matches!(parse(text), Err(ParseError::Extract { .. })));
}

// --- Malformed input: structured error, never panics ----------------------

#[test]
fn malformed_inputs_never_panic() {
    let cases = [
        "",                                                          // empty
        "bytecode_format",                                           // truncated header
        "bytecode_format 1",                                         // no code object
        "bytecode_format 1\ncode_object {",                          // unterminated block
        "bytecode_format 1\ncode_object { name }",                   // missing value
        "bytecode_format 1\ncode_object { name \"x }",               // unterminated string
        "bytecode_format 1\ncode_object { flags abc }",              // non-integer
        "bytecode_format 1\ncode_object { bogus 1 }",                // unknown field
        "bytecode_format 1\ncode_object { instruction { opcode } }", // missing insn value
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
fn syntax_errors_are_pest() {
    // A structurally broken document surfaces as a located Pest error.
    let err = parse("bytecode_format 1\ncode_object { name }").unwrap_err();
    assert!(matches!(err, ParseError::Pest(_)));
}
