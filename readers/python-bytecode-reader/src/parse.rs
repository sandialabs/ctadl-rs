//! The grammar of the stable bytecode text and the model it builds.
//!
//! The grammar is a PEG, so alternatives are ordered and the first that matches wins. Each
//! record's fields come in a fixed order, each exactly once. See `FORMAT.md`.

use std::cell::{Cell, RefCell};

use peg::Parse;

use crate::error::ParseError;
use crate::model::*;

/// The only `bytecode_format` version this reader understands.
pub const SUPPORTED_FORMAT_VERSION: u32 = 2;

/// The deepest nesting of `code_object` blocks in the format; the module's
/// block is depth 1. The printer refuses a program nested deeper, and the
/// reader rejects a text nested deeper.
pub const MAX_NESTING: usize = 1000;

/// Parse stable bytecode text into a [`BytecodeFile`].
///
/// The version is checked first: a header naming any version but
/// [`SUPPORTED_FORMAT_VERSION`] is [`ParseError::Extract`], whatever follows it.
/// Otherwise a text not in the grammar is [`ParseError::Syntax`], and a text in
/// the grammar with a value that does not convert (an integer overflow, a bad
/// surrogate pair) is [`ParseError::Extract`] for the first such value in the
/// text. A `code_object` block nested deeper than [`MAX_NESTING`] is
/// [`ParseError::Extract`] at that block, the parse stopping there. Never panics
/// on any input.
///
/// The parser recurses once per nesting level; within the bound it fits in the
/// 16 MiB stack imports run on.
pub fn parse(input: &str) -> Result<BytecodeFile, ParseError> {
    let errors = RefCell::new(Vec::new());
    let (at, version) =
        bytecode::header(input, &errors, &Cell::new(false)).map_err(syntax_error)?;
    let format_version = version
        .parse::<u32>()
        .map_err(|e| extract_error(input, at, format!("invalid u32 `{version}`: {e}")))?;
    if format_version != SUPPORTED_FORMAT_VERSION {
        return Err(extract_error(
            input,
            at,
            format!(
                "unsupported bytecode_format version {format_version} \
                 (this reader supports {SUPPORTED_FORMAT_VERSION})"
            ),
        ));
    }
    // A failed parse runs a second time to collect the expected set, so its
    // `errors` hold duplicates; they are dropped with it.
    let too_deep = Cell::new(false);
    let code_objects = match bytecode::file(input, &errors, &too_deep) {
        Ok(code_objects) => code_objects,
        // A block nested too deep fails the parse; its entry in `errors` is
        // reported below in place of the syntax error that failure becomes.
        Err(_) if too_deep.get() => Vec::new(),
        Err(e) => return Err(syntax_error(e)),
    };
    if let Some((at, message)) = errors.into_inner().into_iter().min_by_key(|(at, _)| *at) {
        return Err(extract_error(input, at, message));
    }
    Ok(BytecodeFile {
        format_version,
        code_objects,
    })
}

fn syntax_error(e: peg::error::ParseError<peg::str::LineCol>) -> ParseError {
    ParseError::Syntax {
        expected: e.expected.tokens().collect::<Vec<_>>().join(", "),
        line: e.location.line,
        col: e.location.column,
    }
}

fn extract_error(input: &str, at: usize, message: String) -> ParseError {
    let at = input.position_repr(at);
    ParseError::Extract {
        message,
        line: at.line,
        col: at.column,
    }
}

peg::parser! {
    // `errors` collects each value that does not convert, with its offset and
    // why. An ordered choice fails on its first token, before any converting
    // action runs, so on a successful parse every entry is from the final parse.
    // `too_deep` is set when a block nested past `MAX_NESTING` fails the parse,
    // whose entry in `errors` says where.
    grammar bytecode(errors: &RefCell<Vec<(usize, String)>>, too_deep: &Cell<bool>) for str {
        /// The header's version: its offset and text.
        #[no_eof]
        pub rule header() -> (usize, &'input str) = _ kw("bytecode_format") _ v:int_text() { v }

        pub rule file() -> Vec<CodeObject>
            = _ kw("bytecode_format") _ int_text() _ cs:(code_object(1) ++ _) _ { cs }

        // The recursive path: the fields are read by a rule of their own, so
        // each nesting level costs one small frame. `depth` is this block's.
        rule code_object(depth: usize) -> CodeObject
            = at:position!() kw("code_object") nesting(at, depth) _ "{" _ co:code_fields() _
              instructions:(instruction() ** _) _
              nested_code_objects:(code_object(depth + 1) ** _) _ "}"
            { CodeObject { instructions, nested_code_objects, ..co } }

        // Fails a block deeper than `MAX_NESTING` before it recurses further.
        rule nesting(at: usize, depth: usize)
            = {?
                if depth <= MAX_NESTING {
                    Ok(())
                } else {
                    errors.borrow_mut().push((at, format!("code objects nest deeper than {MAX_NESTING}")));
                    too_deep.set(true);
                    Err("code_object nested at most MAX_NESTING deep")
                }
            }

        rule code_fields() -> CodeObject
            = kw("name") _ name:string() _
              kw("qualname") _ qualname:string() _
              kw("filename") _ filename:string() _
              kw("first_line") _ first_line:opt_integer() _
              kw("flags") _ flags:integer() _
              kw("arg_count") _ arg_count:integer() _
              kw("kwonly_count") _ kwonly_count:integer() _
              kw("names") _ names:list(<string()>) _
              kw("varnames") _ varnames:list(<string()>) _
              kw("consts") _ consts:list(<value()>)
            {
                CodeObject {
                    name,
                    qualname,
                    filename,
                    first_line,
                    flags,
                    arg_count,
                    kwonly_count,
                    names,
                    varnames,
                    consts,
                    instructions: Vec::new(),
                    nested_code_objects: Vec::new(),
                }
            }

        rule instruction() -> Instruction
            = kw("instruction") _ "{" _
              kw("offset") _ offset:integer() _
              kw("opname") _ opname:opname() _
              kw("opcode") _ opcode:integer() _
              kw("arg") _ arg:opt_integer() _
              kw("argval") _ argval:value() _
              kw("argrepr") _ argrepr:(s:string() { Some(s) } / kw("none") { None }) _
              kw("starts_line") _ starts_line:opt_integer() _
              kw("is_jump_target") _ is_jump_target:boolean() _
              kw("jump_targets") _ jump_targets:list(<integer()>) _
              kw("position") _ position:(p:position() { Some(p) } / kw("none") { None }) _
              "}"
            {
                Instruction {
                    offset,
                    opname: opname.to_string(),
                    opcode,
                    arg,
                    argval,
                    argrepr,
                    starts_line,
                    is_jump_target,
                    jump_targets,
                    position,
                }
            }

        rule value() -> ConstEntry
            = kw("none") { ConstEntry::None }
            / kw("bool") _ b:boolean() { ConstEntry::Bool(b) }
            / kw("int") _ i:integer() { ConstEntry::Int(i) }
            / kw("float") _ s:string() { ConstEntry::Float(s) }
            / kw("str") _ s:string() { ConstEntry::Str(s) }
            / kw("bytes") _ s:string() { ConstEntry::Bytes(s) }
            / kw("code") _ n:u32_lit() { ConstEntry::Code(n) }
            / kw("other") _ s:string() { ConstEntry::Other(s) }

        rule list<T>(item: rule<T>) -> Vec<T> = "[" _ items:(item() ** (_ "," _)) _ "]" { items }

        rule boolean() -> bool = kw("true") { true } / kw("false") { false }

        rule opt_integer() -> Option<i64> = i:integer() { Some(i) } / kw("none") { None }

        rule position() -> Position
            = quiet!{
                start_line:integer() ":" start_column:integer() "-"
                end_line:integer() ":" end_column:integer()
                { Position { start_line, start_column, end_line, end_column } }
            }
            / expected!("position")

        rule integer() -> i64
            = t:int_text() {
                let (at, s) = t;
                s.parse().unwrap_or_else(|e| {
                    errors.borrow_mut().push((at, format!("invalid integer `{s}`: {e}")));
                    0
                })
            }

        rule u32_lit() -> u32
            = t:int_text() {
                let (at, s) = t;
                s.parse().unwrap_or_else(|e| {
                    errors.borrow_mut().push((at, format!("invalid u32 `{s}`: {e}")));
                    0
                })
            }

        rule int_text() -> (usize, &'input str)
            = quiet!{ at:position!() s:$("-"? ['0'..='9']+) { (at, s) } } / expected!("integer")

        rule opname() -> &'input str = quiet!{ $(word_char()+) } / expected!("opname")

        // A JSON string, decoded; a bad escape sequence is reported at the
        // opening quote.
        rule string() -> String
            = quiet!{
                at:position!() "\"" s:$(string_char()*) "\""
                {
                    decode_json_escapes(s).unwrap_or_else(|message| {
                        errors.borrow_mut().push((at, message));
                        String::new()
                    })
                }
            }
            / expected!("string")

        rule string_char()
            = [^ '"' | '\\' | '\u{0}'..='\u{1f}']
            / "\\" ['"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't']
            / "\\u" ['0'..='9' | 'a'..='f' | 'A'..='F']*<4>

        // A keyword is a whole word, so `flags1` is not `flags 1`.
        rule kw(k: &'static str)
            = quiet!{ w:$(word_char()+) {? if w == k { Ok(()) } else { Err(k) } } }
            / expected!(k)

        rule word_char() = ['a'..='z' | 'A'..='Z' | '0'..='9' | '_']

        // Whitespace and comments, between tokens and nowhere inside one. A
        // lone `\r` is not whitespace.
        rule _ = quiet!{ ([' ' | '\t' | '\n'] / "\r\n" / "#" (!"\n" [_])*)* }
    }
}

/// Decode JSON string escapes (`\" \\ \/ \b \f \n \r \t \uXXXX`, including
/// UTF-16 surrogate pairs for astral code points) into a Rust `String`.
fn decode_json_escapes(s: &str) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let esc = chars
            .next()
            .ok_or_else(|| "dangling backslash".to_string())?;
        match esc {
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            '/' => out.push('/'),
            'b' => out.push('\u{0008}'),
            'f' => out.push('\u{000C}'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'u' => {
                let hi = read_hex4(&mut chars)?;
                if (0xD800..=0xDBFF).contains(&hi) {
                    // High surrogate: consume the following `\uYYYY` low surrogate.
                    if chars.next() != Some('\\') || chars.next() != Some('u') {
                        return Err("high surrogate not followed by \\u escape".to_string());
                    }
                    let lo = read_hex4(&mut chars)?;
                    if !(0xDC00..=0xDFFF).contains(&lo) {
                        return Err("invalid low surrogate".to_string());
                    }
                    let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                    out.push(char::from_u32(cp).ok_or_else(|| "invalid code point".to_string())?);
                } else if (0xDC00..=0xDFFF).contains(&hi) {
                    return Err("unexpected low surrogate".to_string());
                } else {
                    out.push(char::from_u32(hi).ok_or_else(|| "invalid code point".to_string())?);
                }
            }
            other => return Err(format!("invalid escape `\\{other}`")),
        }
    }
    Ok(out)
}

fn read_hex4(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<u32, String> {
    let mut v = 0u32;
    for _ in 0..4 {
        let c = chars
            .next()
            .ok_or_else(|| "truncated \\u escape".to_string())?;
        let d = c
            .to_digit(16)
            .ok_or_else(|| format!("bad hex digit `{c}`"))?;
        v = v * 16 + d;
    }
    Ok(v)
}
