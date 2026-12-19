//! EXPERIMENT (native-index-validation): feedback for whoever writes a flowy file by hand or by
//! LLM. [`check_source`] reports every error it can find in one run, not only the first, and
//! warns about statements that compile but mean nothing.
//!
//! Errors are collected by recompiling: when the compiler stops at an error, the `def` that holds
//! it is blanked (its lines emptied, so positions stay those of the file) and the rest is compiled
//! again. A `def` runs from its `def` line to the line before the next `def` or `var` line.

use hashbrown::{HashMap, HashSet};

use ctadl_ir::cir::ParameterType;

use crate::parse::{self, LineIndex, Operand, StmtKind, TerminatorKind};
use crate::{ENDPOINTS, FlowyError, compile_ir};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Warning,
}

/// One problem in a flowy file.
#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub id: &'static str,
    pub level: Level,
    /// 1-based; absent when the compiler gave no position.
    pub line: Option<usize>,
    pub col: Option<usize>,
    pub function: Option<String>,
    pub message: String,
    pub fix: Option<String>,
}

/// A function the cleaned file defines.
#[derive(Clone, Debug)]
pub struct FunctionInfo {
    pub name: String,
    pub line: usize,
    pub params: Vec<String>,
    /// Statements in its blocks, terminators not counted.
    pub statements: usize,
    /// How many values it is declared to return (`: k`), 0 when it returns none.
    pub return_arity: u8,
}

/// A field in an access path whose name is not an identifier, so it was written quoted: a name
/// from another program, such as a Java field.
#[derive(Clone, Debug)]
pub struct FieldUse {
    pub name: String,
    /// The position of the statement that holds it.
    pub line: usize,
    pub col: usize,
    pub function: String,
}

#[derive(Debug, Default)]
pub struct SourceCheck {
    pub diagnostics: Vec<Diagnostic>,
    /// The functions that compiled.
    pub functions: Vec<FunctionInfo>,
    /// The non-identifier fields those functions use, one per function and name.
    pub fields: Vec<FieldUse>,
    /// The file with every `def` that has an error blanked; it compiles. `None` when an error
    /// could not be tied to a `def`, so nothing can be indexed.
    pub cleaned: Option<String>,
}

/// The `def`s of a text by line: `(first line, one past the last line, name)`, lines 0-based.
fn def_extents(lines: &[&str]) -> Vec<(usize, usize, String)> {
    let is_start = |l: &str| {
        let t = l.trim_start();
        ["def", "var"].iter().any(|k| {
            t.strip_prefix(k)
                .is_some_and(|rest| rest.starts_with([' ', '\t']))
        })
    };
    let starts: Vec<usize> = (0..lines.len()).filter(|&i| is_start(lines[i])).collect();
    starts
        .iter()
        .enumerate()
        .filter(|(_, s)| lines[**s].trim_start().starts_with("def"))
        .map(|(k, &s)| {
            let end = starts.get(k + 1).copied().unwrap_or(lines.len());
            let name: String = lines[s].trim_start()[3..]
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            (s, end, name)
        })
        .collect()
}

/// The access paths among operands.
fn operand_paths<'a, 's>(
    ops: &'a [Operand<'s>],
) -> impl Iterator<Item = &'a parse::AccessPath<'s>> {
    ops.iter().filter_map(|op| match op {
        Operand::AccessPath(ap) | Operand::Value(ap, _) => Some(ap),
        _ => None,
    })
}

pub fn check_source(artifact_name: &str, contents: &str) -> SourceCheck {
    let mut out = SourceCheck::default();
    let mut lines: Vec<&str> = contents.lines().collect();
    let mut broken: HashSet<String> = HashSet::new();

    // A second `def` of one name: the verifier reports it by index only, so find it here.
    let mut first_def: HashMap<String, usize> = HashMap::new();
    for (s, e, name) in def_extents(&lines) {
        if let Some(&first) = first_def.get(&name) {
            out.diagnostics.push(Diagnostic {
                id: "duplicate-function",
                level: Level::Error,
                line: Some(s + 1),
                col: Some(1),
                function: Some(name.clone()),
                message: format!(
                    "function '{name}' is defined twice, on line {} and line {}",
                    first + 1,
                    s + 1
                ),
                fix: Some("delete one of the two definitions, or rename one".into()),
            });
            lines[s..e].fill("");
        } else {
            first_def.insert(name, s);
        }
    }

    // Compile, blank the def holding the error, and go again.
    let mut ok = false;
    for _ in 0..=lines.len() {
        let text = lines.join("\n");
        let (line, col, id, message) = match compile_ir(artifact_name, &text) {
            Ok(_) => {
                ok = true;
                break;
            }
            Err(FlowyError::Parse(e)) => (
                Some(e.location.line),
                Some(e.location.column),
                "syntax",
                format!("syntax error: expected {}", e.expected),
            ),
            Err(FlowyError::Compile { message, line, col }) => {
                (Some(line), Some(col), "compile", message)
            }
            Err(FlowyError::Verify(errs)) => {
                // No positions; most name their function as `in function: NAME:`.
                let defs = def_extents(&lines);
                let mut located = false;
                for e in errs.iter() {
                    let message = e.to_string();
                    let function = message
                        .split("function: ")
                        .nth(1)
                        .or_else(|| message.split("function '").nth(1))
                        .map(|rest| {
                            rest.chars()
                                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                                .collect::<String>()
                        })
                        .filter(|n| !n.is_empty());
                    let def = function
                        .as_ref()
                        .and_then(|n| defs.iter().find(|(_, _, name)| name == n));
                    out.diagnostics.push(Diagnostic {
                        id: "malformed-ir",
                        level: Level::Error,
                        line: def.map(|(s, _, _)| s + 1),
                        col: def.map(|_| 1),
                        function: function.clone(),
                        message,
                        fix: None,
                    });
                    if let Some((s, e, name)) = def {
                        broken.insert(name.clone());
                        lines[*s..*e].fill("");
                        located = true;
                    }
                }
                if located {
                    continue;
                }
                break;
            }
            Err(FlowyError::Io(e)) => (None, None, "io", e.to_string()),
        };
        let defs = def_extents(&lines);
        let def = line.and_then(|l| defs.iter().find(|(s, e, _)| (*s..*e).contains(&(l - 1))));
        out.diagnostics.push(Diagnostic {
            id,
            level: Level::Error,
            line,
            col,
            function: def.map(|(_, _, n)| n.clone()),
            message,
            fix: None,
        });
        match def {
            Some((s, e, name)) => {
                broken.insert(name.clone());
                lines[*s..*e].fill("");
            }
            None => break,
        }
    }
    if !ok {
        return out;
    }

    let text = lines.join("\n");
    let index = LineIndex::new(&text);
    let Ok(defs) = parse::flowy::program(&text, &index) else {
        return out;
    };
    let functions: Vec<&parse::FunctionDef<'_>> = defs
        .iter()
        .filter_map(|d| match d {
            parse::Def::Function(f) => Some(f),
            parse::Def::Var(..) => None,
        })
        .collect();
    let globals: HashSet<&str> = defs
        .iter()
        .filter_map(|d| match d {
            parse::Def::Var(name, _) => Some(name.name),
            parse::Def::Function(_) => None,
        })
        .collect();
    let arity: HashMap<&str, usize> = functions
        .iter()
        .map(|f| (f.name.name, f.params.len()))
        .collect();

    for f in &functions {
        let fname = f.name.name;
        let params: HashSet<&str> = f.params.iter().map(|p| p.name.name).collect();
        let param_ty: HashMap<&str, ParameterType> =
            f.params.iter().map(|p| (p.name.name, p.ty)).collect();
        let stmts = || f.blocks.iter().flat_map(|b| &b.stmts);
        // Locals something writes whole; a call through one of them may have a target.
        let written: HashSet<&str> = stmts()
            .flat_map(|s| dests(&s.kind))
            .filter(|dest| dest.segments.is_empty())
            .map(|dest| dest.base.name)
            .collect();
        let mut warn = |id, pos: parse::Pos, message: String, fix: String| {
            out.diagnostics.push(Diagnostic {
                id,
                level: Level::Warning,
                line: Some(pos.line),
                col: Some(pos.col),
                function: Some(fname.to_string()),
                message,
                fix: Some(fix),
            });
        };
        let operands =
            |ops: &[Operand<'_>],
             warn: &mut dyn FnMut(&'static str, parse::Pos, String, String)| {
                for op in ops {
                    if let Operand::FunctionPtr(g) = op
                        && !arity.contains_key(g.name)
                        && !broken.contains(g.name)
                    {
                        warn(
                            "undefined-function-reference",
                            g.pos,
                            format!(
                                "ptr<{0}> names no function: the file defines no '{0}'",
                                g.name
                            ),
                            format!("define '{}', or correct the name", g.name),
                        );
                    }
                }
            };
        for s in stmts() {
            let (callee, args) = match &s.kind {
                StmtKind::Assign { sources, .. } => {
                    operands(sources, &mut warn);
                    (None, None)
                }
                StmtKind::AssignCall { callee, args, .. } | StmtKind::Call { callee, args } => {
                    (Some(callee), Some(args))
                }
            };
            let all_dests = dests(&s.kind);
            // A destination after one that writes its base whole: in `x.f, x = g();` the copy
            // into `x` comes after the store to `x.f`, so `x` has none of it.
            for (i, later) in all_dests.iter().enumerate() {
                let base = later.base.name;
                if let Some(earlier) = all_dests[..i].iter().find(|d| d.base.name == base)
                    && (later.segments.is_empty() || earlier.segments.is_empty())
                {
                    warn(
                        "destination-overwritten",
                        later.base.pos,
                        format!(
                            "'{base}' is written whole by one destination of this call and \
                             below by another: results are assigned left to right, so the \
                             later write replaces or lands in the earlier one"
                        ),
                        format!(
                            "use a different variable for one of them, or write '{base}' \
                             before '{base}.f' in a separate statement"
                        ),
                    );
                }
            }
            for dest in all_dests {
                if dest.segments.is_empty() && params.contains(dest.base.name) {
                    let p = dest.base.name;
                    warn(
                        "parameter-rebound",
                        s.pos,
                        format!(
                            "this assigns the parameter '{p}' as a whole, which the caller never sees: \
                         it gives '{fname}' no summary"
                        ),
                        match param_ty[p] {
                            ParameterType::Shared => format!(
                                "to write what the caller passed, assign below it: '{p}.#value = ...' \
                             for its value (an output array or string), or a field such as \
                             '{p}.f = ...'"
                            ),
                            ParameterType::SharedFields => format!(
                                "to write what the caller passed, assign a field below it, such as \
                             '{p}.f = ...'; '{p}' is not declared 'shared', so a write to its \
                             value would not reach the caller either"
                            ),
                            ParameterType::Copied => format!(
                                "'{p}' is declared 'copied', so no write to it reaches the caller: \
                             write the flow to the return value or another parameter"
                            ),
                        },
                    );
                }
                // A write below a parameter the caller does not share: `p.#value` when `p` is not
                // `shared`, anything when it is `copied`.
                if let Some(&ty) = param_ty.get(dest.base.name)
                    && !dest.segments.is_empty()
                {
                    let p = dest.base.name;
                    let unseen = match ty {
                        ParameterType::Shared => false,
                        ParameterType::SharedFields => {
                            matches!(dest.segments.as_slice(), [parse::Segment::Value])
                        }
                        ParameterType::Copied => true,
                    };
                    if unseen {
                        let (why, fix) = if ty == ParameterType::Copied {
                            (
                                format!(
                                    "'{p}' is declared 'copied', so the callee has its own copy"
                                ),
                                "write the flow to the return value or another parameter"
                                    .to_string(),
                            )
                        } else {
                            (
                                format!(
                                    "'{p}' is not declared 'shared', so its value is the callee's own \
                                 copy (a Java primitive, such as a long handle, is passed by value)"
                                ),
                                format!(
                                    "for an object or array, declare it 'shared {p}'; for a primitive, \
                                 keep the data in a field below it ('{p}.st = ...') or return it"
                                ),
                            )
                        };
                        warn(
                            "unshared-write",
                            s.pos,
                            format!("the caller never sees this write: {why}"),
                            fix,
                        );
                    }
                }
            }
            let (Some(callee), Some(args)) = (callee, args) else {
                continue;
            };
            operands(args, &mut warn);
            if !callee.segments.is_empty() {
                continue;
            }
            let name = callee.base.name;
            if ENDPOINTS.contains(&name) || broken.contains(name) {
                continue;
            }
            match arity.get(name) {
                Some(&n) if n != args.len() => warn(
                    "call-arity",
                    s.pos,
                    format!(
                        "this call passes {} argument(s) to '{name}', which takes {n}",
                        args.len()
                    ),
                    format!("pass {n} argument(s), or change the parameters of '{name}'"),
                ),
                Some(_) => {}
                None if params.contains(name)
                    || globals.contains(name)
                    || written.contains(name) => {}
                None => warn(
                    "undefined-callee",
                    s.pos,
                    format!(
                        "this calls '{name}', which the file does not define and nothing in \
                         '{fname}' assigns: the call does nothing"
                    ),
                    format!("define 'def {name}(...)', or correct the name"),
                ),
            }
        }
        for b in &f.blocks {
            if let TerminatorKind::Return(ops) = &b.terminator.kind {
                operands(ops, &mut warn);
            }
        }
        // The fields not spelled as identifiers, from every access path of the function.
        let mut seen: HashSet<&str> = HashSet::new();
        let mut paths: Vec<(&parse::AccessPath<'_>, parse::Pos)> = Vec::new();
        for b in &f.blocks {
            for s in &b.stmts {
                let (callee, ops) = match &s.kind {
                    StmtKind::Assign { sources, .. } => (None, sources),
                    StmtKind::AssignCall { callee, args, .. } | StmtKind::Call { callee, args } => {
                        (Some(callee), args)
                    }
                };
                paths.extend(
                    dests(&s.kind)
                        .into_iter()
                        .chain(callee)
                        .map(|ap| (ap, s.pos)),
                );
                paths.extend(operand_paths(ops).map(|ap| (ap, s.pos)));
            }
            if let TerminatorKind::Return(ops) = &b.terminator.kind {
                let pos = b.terminator.pos;
                paths.extend(operand_paths(ops).map(|ap| (ap, pos)));
            }
        }
        for (ap, pos) in paths {
            for segment in &ap.segments {
                let parse::Segment::Field(name) = segment else {
                    continue;
                };
                let ident = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if !ident && seen.insert(name) {
                    out.fields.push(FieldUse {
                        name: name.to_string(),
                        line: pos.line,
                        col: pos.col,
                        function: fname.to_string(),
                    });
                }
            }
        }
        out.functions.push(FunctionInfo {
            name: fname.to_string(),
            line: f.name.pos.line,
            params: f.params.iter().map(|p| p.name.name.to_string()).collect(),
            statements: stmts().count(),
            return_arity: f.return_arity.unwrap_or(0),
        });
    }
    out.cleaned = Some(text.clone());
    out
}

/// The access paths a statement writes: an assignment's destination, or a call's, `_` left out.
fn dests<'a, 's>(kind: &'a StmtKind<'s>) -> Vec<&'a parse::AccessPath<'s>> {
    match kind {
        StmtKind::Assign { dest, .. } => vec![dest],
        StmtKind::AssignCall { dests, .. } => dests.iter().filter_map(parse::Dest::path).collect(),
        StmtKind::Call { .. } => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(c: &SourceCheck) -> Vec<(&'static str, Option<usize>)> {
        c.diagnostics.iter().map(|d| (d.id, d.line)).collect()
    }

    #[test]
    fn collects_an_error_per_broken_def_and_keeps_the_rest() {
        let src = "def A(x) {\ns:\n  y = x\n  return;\n}\ndef B(x) {\ns:\n  goto nowhere;\n}\n\
                   def C(o, i) {\ns:\n  o.f = i;\n  return;\n}\n";
        let c = check_source("t", src);
        assert_eq!(ids(&c), [("syntax", Some(4)), ("compile", Some(8))]);
        assert_eq!(c.functions.len(), 1);
        assert_eq!(c.functions[0].name, "C");
        assert!(c.cleaned.is_some());
    }

    #[test]
    fn warns_about_statements_that_mean_nothing() {
        let src = "def F(a, b) {\ns:\n  return;\n}\n\
                   def G(shared o, shared i) {\ns:\n  o = value(i);\n  F(i);\n  nope(i);\n  \
                   t = ptr<missing>;\n  return;\n}\n";
        let c = check_source("t", src);
        assert_eq!(
            ids(&c),
            [
                ("parameter-rebound", Some(7)),
                ("call-arity", Some(8)),
                ("undefined-callee", Some(9)),
                ("undefined-function-reference", Some(10)),
            ]
        );
    }

    #[test]
    fn warns_about_a_write_the_caller_does_not_share() {
        // `a.#value` on a parameter that is not `shared` (a Java long handle) and anything below
        // a `copied` one is the callee's own; a field below an unshared one and the value of a
        // shared one reach the caller.
        let src = "def F(a, a_hi, shared o, copied c) {\ns:\n  a.#value = value(o);\n  \
                   a.st = value(o);\n  o.#value = value(a);\n  c.f = value(o);\n  return;\n}\n";
        let c = check_source("t", src);
        assert_eq!(
            ids(&c),
            [("unshared-write", Some(3)), ("unshared-write", Some(6))]
        );
    }

    #[test]
    fn lists_the_fields_that_are_not_identifiers_once_per_function() {
        let src = "def F(a, b): 1 {\ns:\n  a.\"<Lp/C;->f:J>\".st = value(b.\"[]\");\n  \
                   r = value(a.\"<Lp/C;->f:J>\".st);\n  return r;\n}\n";
        let c = check_source("t", src);
        let fields: Vec<_> = c.fields.iter().map(|f| (f.name.as_str(), f.line)).collect();
        assert_eq!(fields, [("<Lp/C;->f:J>", 3), ("[]", 3)]);
        assert_eq!(c.functions[0].return_arity, 1);
    }

    #[test]
    fn a_duplicate_def_is_one_error_and_the_first_stays() {
        let src = "def F() {\ns:\n  return;\n}\ndef F() {\ns:\n  return;\n}\n";
        let c = check_source("t", src);
        assert_eq!(ids(&c), [("duplicate-function", Some(5))]);
        assert_eq!(c.functions.len(), 1);
    }
}
