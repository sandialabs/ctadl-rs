//! Cuts the code after calls that never return, before SSA.
//!
//! A function never returns when its models say so (`noreturn(F)`), or when no `return` is
//! reachable from its entry once every call to a function that never returns ends its block.
//! The second is inferred to a fixpoint over direct calls, one import at a time; `returns(F)`
//! keeps a function out of it. Then each block ends at its first such call, with an
//! [`TerminatorKind::Unreachable`] in place of the rest of the block, and SSA's pruning drops
//! the blocks only the cut code reached.
//!
//! A Java virtual call is cut only when the method it names is marked by a model, as a Java
//! model matches the class named at the call site: an override of a method the analysis
//! inferred might return.

use std::collections::{HashMap, HashSet};

use ctadl_ir::cir::call::{CallEdges, CallStyle};
use ctadl_ir::*;

/// What [`cut_noreturn`] did to one program.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct NoReturnReport {
    /// Functions inferred to never return.
    pub inferred: usize,
    /// Calls that now end their block.
    pub cut_calls: usize,
}

/// Cuts `program` after every call that never returns. `modes` holds the functions a model
/// marked, by name: `true` for `noreturn`, `false` for `returns`.
pub fn cut_noreturn(program: &mut Program, modes: &HashMap<String, bool>) -> NoReturnReport {
    let marked: HashSet<&str> = modes
        .iter()
        .filter(|(_, noreturn)| **noreturn)
        .map(|(name, _)| name.as_str())
        .collect();
    let inferred = infer(program, &marked, modes);
    if marked.is_empty() && inferred.is_empty() {
        return NoReturnReport::default();
    }
    let never_returns = |s: &Statement| -> bool {
        match &s.kind {
            StatementKind::CallAssign { style, .. } => match style {
                CallStyle::DirectCall {
                    call_edges: CallEdges::Explicit(edges),
                } => {
                    !edges.is_empty()
                        && edges
                            .iter()
                            .all(|e| marked.contains(e.as_str()) || inferred.contains(e.as_str()))
                }
                CallStyle::JavaCall { method, .. } => marked.contains(
                    format!(
                        "{}->{}{}",
                        method.cls, method.simple_name, method.descriptor
                    )
                    .as_str(),
                ),
                _ => false,
            },
            _ => false,
        }
    };
    let mut cut_calls = 0;
    for f in program.functions.iter_mut() {
        let mut cut = false;
        for b in f.blocks.blocks_mut().iter_mut() {
            let Some(k) = b.statements.iter().position(never_returns) else {
                continue;
            };
            cut_calls += 1;
            cut = true;
            b.statements.raw.truncate(k + 1);
            let source_info = b.statements.raw[k].source_info;
            b.terminator = Some(Terminator::new(TerminatorKind::Unreachable, source_info));
        }
        if cut {
            ssa::prune_unreachable_nodes(f);
        }
    }
    NoReturnReport {
        inferred: inferred.len(),
        cut_calls,
    }
}

/// The names of the functions that never return because every function of that name has a body
/// and no reachable `return`, beyond the `marked` ones. Each name is checked again whenever a
/// function it calls is found to never return.
fn infer(
    program: &Program,
    marked: &HashSet<&str>,
    modes: &HashMap<String, bool>,
) -> HashSet<String> {
    let mut by_name: HashMap<&str, Vec<&FunctionData>> = HashMap::new();
    let mut callers: HashMap<&str, HashSet<&str>> = HashMap::new();
    for f in program.functions.iter() {
        by_name.entry(f.name.as_str()).or_default().push(f);
        for s in f.blocks.iter().flat_map(|b| b.statements.iter()) {
            if let Some(edges) = direct_edges(s) {
                for e in edges {
                    callers
                        .entry(e.as_str())
                        .or_default()
                        .insert(f.name.as_str());
                }
            }
        }
    }
    let mut inferred: HashSet<&str> = HashSet::new();
    let mut work: Vec<&str> = by_name.keys().copied().collect();
    while let Some(name) = work.pop() {
        if inferred.contains(name) || marked.contains(name) || modes.contains_key(name) {
            continue;
        }
        let stops = |e: &str| marked.contains(e) || inferred.contains(e);
        let never = by_name[name]
            .iter()
            .all(|f| !f.blocks.is_empty() && !can_return(f, &stops));
        if never {
            inferred.insert(name);
            if let Some(cs) = callers.get(name) {
                work.extend(cs.iter().copied());
            }
        }
    }
    inferred.into_iter().map(str::to_string).collect()
}

/// The targets of a direct call, if `s` is one.
fn direct_edges(s: &Statement) -> Option<&ThinVec<String>> {
    match &s.kind {
        StatementKind::CallAssign {
            style:
                CallStyle::DirectCall {
                    call_edges: CallEdges::Explicit(edges),
                },
            ..
        } if !edges.is_empty() => Some(edges),
        _ => None,
    }
}

/// Whether a `return` of `f` is reachable from its entry when a direct call whose every target
/// `stops` ends its block.
fn can_return(f: &FunctionData, stops: &dyn Fn(&str) -> bool) -> bool {
    let mut seen = vec![false; f.blocks.len()];
    let mut work = vec![BasicBlockIdx::START_BLOCK];
    while let Some(b) = work.pop() {
        if std::mem::replace(&mut seen[b.index()], true) {
            continue;
        }
        let data = &f[b];
        let stopped = data
            .statements
            .iter()
            .any(|s| direct_edges(s).is_some_and(|edges| edges.iter().all(|e| stops(e))));
        if stopped {
            continue;
        }
        match data.terminator_opt().map(|t| &t.kind) {
            Some(TerminatorKind::Return { .. }) => return true,
            Some(t) => work.extend(t.successors()),
            None => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of the functions in `program` whose blocks reach a `return`, after the cut.
    fn returning(program: &Program) -> Vec<&str> {
        program
            .functions
            .iter()
            .filter(|f| can_return(f, &|_| false))
            .map(|f| f.name.as_str())
            .collect()
    }

    fn cut(text: &str, modes: &[(&str, bool)]) -> (Program, NoReturnReport) {
        let mut program = ctadl_flowy::compile_ir("noreturn", text).unwrap();
        let modes = modes.iter().map(|(n, m)| (n.to_string(), *m)).collect();
        let report = cut_noreturn(&mut program, &modes);
        program.verify().unwrap();
        (program, report)
    }

    const PROGRAM: &str = r#"
def Exit() {
s:
  return;
}

def Stop() {
s:
  Exit();
  return;
}

def MaybeStop() {
s:
  goto a, b;
a:
  Stop();
  return;
b:
  return;
}

def StopAfter(p) {
s:
  q = p;
  Stop();
  return;
}

def CallsMaybe() {
s:
  MaybeStop();
  return;
}
"#;

    #[test]
    fn infers_callers_of_a_marked_function() {
        let (program, report) = cut(PROGRAM, &[("Exit", true)]);
        // `Exit` is marked, so its own body is kept; `Stop` and `StopAfter` are inferred.
        assert_eq!(
            report,
            NoReturnReport {
                inferred: 2,
                cut_calls: 3
            }
        );
        assert_eq!(returning(&program), ["Exit", "MaybeStop", "CallsMaybe"]);
    }

    #[test]
    fn returns_overrides_inference() {
        let (program, report) = cut(PROGRAM, &[("Exit", true), ("Stop", false)]);
        assert_eq!(
            report,
            NoReturnReport {
                inferred: 0,
                cut_calls: 1
            }
        );
        assert_eq!(
            returning(&program),
            ["Exit", "MaybeStop", "StopAfter", "CallsMaybe"]
        );
    }

    #[test]
    fn nothing_marked_cuts_nothing() {
        let (program, report) = cut(PROGRAM, &[]);
        assert_eq!(report, NoReturnReport::default());
        assert_eq!(returning(&program).len(), 5);
    }

    #[test]
    fn a_cut_drops_the_rest_of_the_block_and_what_only_it_reached() {
        let (program, _) = cut(
            r#"
def Exit() {
s:
  return;
}

def F(p): 1 {
s:
  q = p;
  Exit();
  r = q;
  goto t;
t:
  return r;
}
"#,
            &[("Exit", true)],
        );
        let f = program.functions.iter().find(|f| f.name == "F").unwrap();
        assert_eq!(f.blocks.len(), 1);
        let block = &f[BasicBlockIdx::START_BLOCK];
        assert_eq!(block.statements.len(), 2);
        assert_eq!(block.terminator().kind, TerminatorKind::Unreachable);
    }
}
