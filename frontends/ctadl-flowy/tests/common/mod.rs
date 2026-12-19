//! What the semantics corpus and the pass differential tests share: the corpus, and running a
//! flowy program's endpoints on the reference implementation.

#![allow(dead_code)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use ctadl_flowy::{FlowSpec, FlowyProgram, Port, PortBase};
use ctadl_ir::cir::{AccessPath, Program, Symbol};
use ctadl_ir::semantics::{
    Config, Observer, Outcome, Ports, Seed, SummaryDst, SummaryFlow, evaluate, evaluate_programs,
};

/// The corpus files, sorted.
pub fn corpus() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/semantics");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "flowy"))
        .collect();
    files.sort();
    files
}

/// The `.tnt` programs the engines are tested on, sorted.
pub fn tnt_programs() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ctadl-ascent/tests/tnt");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "tnt"))
        .collect();
    files.sort();
    files
}

/// What a flowy program requires of the reference.
#[derive(Default)]
pub struct Requirements {
    /// `(function, sink name, label, whether the flow must be present, file:line of the sink)`.
    pub sinks: Vec<(String, String, String, bool, String)>,
    /// `(summary flow name, whether the flow must hold, file:line of its entry)`.
    pub summaries: Vec<(Symbol, bool, String)>,
    /// The summary flows the reference does not check, each with why: deep flows, and flows
    /// with a global or a return source.
    pub skipped: Vec<String>,
}

impl Requirements {
    fn extend(&mut self, other: Requirements) {
        self.sinks.extend(other.sinks);
        self.summaries.extend(other.summaries);
        self.skipped.extend(other.skipped);
    }
}

/// A flowy program's sources, sinks and `summaries` clauses as the reference's ports, and what
/// it requires of them. `file` is the path the program was compiled from, and `text` its text, for
/// the line of each requirement.
pub fn flowy_ports(prog: &FlowyProgram, file: &Path, text: &str) -> (Ports, Requirements) {
    let line_of = |offset: usize| text[..offset.min(text.len())].matches('\n').count() + 1;
    let at = |line: usize| format!("{}:{line}", file.display());
    let mut ports = Ports::default();
    for (function, endpoint) in prog.sources() {
        ports.seeds.push(Seed {
            function: Symbol::from(function.as_str()),
            path: endpoint.port.clone(),
            label: Symbol::from(endpoint.label.as_ref()),
        });
    }
    let mut requirements = Requirements::default();
    for sink in prog.named_sinks() {
        ports.observers.push(Observer {
            function: Symbol::from(sink.function.as_str()),
            path: sink.endpoint.port.clone(),
            name: Symbol::from(sink.name.as_str()),
        });
        let line = prog
            .program_info
            .source_info
            .resolve(sink.endpoint.source_info.span_id)
            .map_or(0, |(_, span)| line_of(span.start as usize));
        requirements.sinks.push((
            sink.function,
            sink.name,
            sink.endpoint.label.clone(),
            sink.present,
            at(line),
        ));
    }
    let mut functions: Vec<_> = prog.requirements.summary_requires.requires.iter().collect();
    functions.sort_by(|a, b| a.0.cmp(b.0));
    for (function, specs) in functions {
        for spec in specs {
            let arrow = if spec.deep { "<-*" } else { "<-" };
            let name =
                Symbol::from(format!("{function}: {} {arrow} {}", spec.dest, spec.source).as_str());
            let why = if spec.deep {
                Some("deep")
            } else if matches!(spec.source.base, PortBase::Return(_)) {
                Some("return source")
            } else if [&spec.source, &spec.dest]
                .iter()
                .any(|p| matches!(p.base, PortBase::Global(_)))
            {
                Some("global")
            } else {
                None
            };
            if let Some(why) = why {
                requirements.skipped.push(format!("{name} ({why})"));
                continue;
            }
            let formal = |port: &Port| match &port.base {
                PortBase::Var(v) => AccessPath::new(v.clone(), port.fields.iter().cloned()),
                _ => unreachable!("only a formal is left"),
            };
            let dst = match spec.dest.base.return_index() {
                Some(j) => SummaryDst::Return(j.into(), spec.dest.fields.to_vec()),
                None => SummaryDst::Formal(formal(&spec.dest)),
            };
            ports.summary_flows.push(SummaryFlow {
                function: function.clone(),
                name: name.clone(),
                src: formal(&spec.source),
                dst,
            });
            requirements.summaries.push((
                name,
                matches!(spec.flow, FlowSpec::FlowPresent),
                at(spec.line),
            ));
        }
    }
    (ports, requirements)
}

/// A flowy program evaluated on the reference, with its sinks' requirements.
pub struct Run {
    pub outcome: Outcome,
    pub requirements: Requirements,
}

impl Run {
    /// One line per observation of a sink's own taint label: what the corpus's `// expect:`
    /// lines list. Another label at a sink's port is not reported; a program that means to rule
    /// one out says so with an `errsink` of that label.
    pub fn rendered(&self) -> BTreeSet<String> {
        self.outcome
            .observed
            .iter()
            .filter(|o| {
                self.requirements
                    .sinks
                    .iter()
                    .any(|(function, name, label, ..)| {
                        &o.function == function && &o.site == name && &o.label == label
                    })
            })
            .map(|o| o.to_string())
            .collect()
    }

    /// Each `sink` the semantics does not reach and each `errsink` it does, and each summary
    /// flow that does not hold as its `summaries` clause says.
    pub fn assertion_failures(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (function, name, label, present, at) in &self.requirements.sinks {
            let reached = self
                .outcome
                .observed
                .iter()
                .any(|o| &o.function == function && &o.site == name && &o.label == label);
            if reached != *present {
                out.push(format!(
                    "{at}: {function}: {name} {}",
                    if *present {
                        "is not reached"
                    } else {
                        "is reached"
                    }
                ));
            }
        }
        for (name, present, at) in &self.requirements.summaries {
            let holds = self.outcome.summary_flows.contains(name);
            if holds != *present {
                out.push(format!(
                    "{at}: {name}: {}",
                    if *present {
                        "required summary flow does not hold"
                    } else {
                        "forbidden summary flow holds"
                    }
                ));
            }
        }
        out
    }
}

/// Compiles `text`, every program of it ([`ctadl_flowy::split_programs`]), and evaluates the
/// programs together on the reference with their own endpoints.
pub fn evaluate_flowy(file: &Path, text: &str, config: &Config) -> Run {
    let texts = ctadl_flowy::split_programs(text);
    let progs: Vec<FlowyProgram> = texts
        .iter()
        .map(|text| {
            ctadl_flowy::compile_program_contents(&file.to_string_lossy(), text).unwrap_or_else(
                |e| {
                    let detail = std::error::Error::source(&e)
                        .map(|s| format!(": {s}"))
                        .unwrap_or_default();
                    panic!("{}: {e}{detail}", file.display())
                },
            )
        })
        .collect();
    let mut ports = Ports::default();
    let mut requirements = Requirements::default();
    for (prog, text) in progs.iter().zip(&texts) {
        let (p, r) = flowy_ports(prog, file, text);
        ports.seeds.extend(p.seeds);
        ports.observers.extend(p.observers);
        ports.summary_flows.extend(p.summary_flows);
        requirements.extend(r);
    }
    let programs: Vec<&Program> = progs.iter().map(|p| &p.program_info.program).collect();
    let outcome = evaluate_programs(&programs, &ports, config);
    Run {
        outcome,
        requirements,
    }
}

/// The `// expect-error: <text>` line of a corpus file: the file must not compile, and the
/// error says `<text>`.
pub fn expected_error(text: &str) -> Option<&str> {
    text.lines()
        .find_map(|l| l.trim().strip_prefix("// expect-error:"))
        .map(str::trim)
}

/// Evaluates `program`, put in SSA form first, with the endpoints of the flowy program it was
/// compiled from. The endpoints name SSA variables, so `program` must lower to the same SSA
/// names: true of the IR passes, which keep the variables they do not delete.
pub fn evaluate_with(program: &Program, ports: &Ports) -> Outcome {
    let ssa = ctadl_ir::semantics::ssa_form(program);
    evaluate(&ssa, ports, &Config::default())
}

/// One line per observation, of any label.
pub fn rendered(outcome: &Outcome) -> BTreeSet<String> {
    outcome.observed.iter().map(|o| o.to_string()).collect()
}

/// The `// expect:` lines of a corpus file.
pub fn expected(text: &str) -> Option<BTreeSet<String>> {
    let lines: Vec<&str> = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("// expect:"))
        .map(str::trim)
        .collect();
    if lines.is_empty() {
        return None;
    }
    Some(
        lines
            .into_iter()
            .filter(|l| *l != "none")
            .map(String::from)
            .collect(),
    )
}
