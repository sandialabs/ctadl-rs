/*!
Flowy, the IR's test language: its parser and its lowering to the IR.

[`compile_program_contents`] compiles a program to the IR in SSA form, with the requirements its
`where summaries` clauses and its `source`/`sink` endpoints declare ([`FlowyRequires`]);
[`compile_programs`] compiles each program of a file ([`split_programs`]); [`compile_ir`] stops
before SSA, for the IR passes. The syntax, the lowering and how a test checks the requirements
are in `docs/flowy.md`.
*/
use std::{fmt, fmt::Display};

use ctadl_ir::{ThinVec, thin_vec};
use hashbrown::{hash_map::HashMap, hash_set::HashSet};
use internment::ArcIntern;
use smallvec::SmallVec;
use thiserror::Error;

use crate::parse::{LineIndex, Operand, Pos};
use ctadl_ir::cir::call::VirtualMethodTable;
use ctadl_ir::cir::visit::MutVisitor;
use ctadl_ir::cir::*;
use ctadl_ir::index::idx::Idx;
use ctadl_ir::semantics::{SummaryDst, SummaryFlow};
use ctadl_ir::ssa;

pub mod check;
pub mod parse;

/// The base of a port reference for a summary or a source-sink requirement. See
/// [`SummaryRequires`] and [`EndpointRequires`]
#[derive(Debug, Eq, PartialEq, Hash, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PortBase {
    /// A return value in a summary requirement: `return(j)`, or `None` for a bare `return`,
    /// which is `return(0)` and allowed only in a function that returns one value.
    Return(Option<u8>),
    /// A parameter
    Var(VariableRef),
    /// A global, by name: a requirement is read apart from the program, so it names the global
    /// by its identity (G3) rather than by the program's index.
    Global(ArcIntern<str>),
}

impl PortBase {
    /// The index of the return value this port is on, counting from 0.
    pub fn return_index(&self) -> Option<u8> {
        match self {
            PortBase::Return(j) => Some(j.unwrap_or(0)),
            _ => None,
        }
    }
}

impl Display for PortBase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PortBase::Return(None) => write!(f, "return"),
            PortBase::Return(Some(j)) => write!(f, "return({j})"),
            PortBase::Var(v) => write!(f, "{v}"),
            PortBase::Global(name) => {
                write!(f, "$")?;
                path_syntax::write_symbol(f, name)
            }
        }
    }
}

/// A port is an access path in a summary or source-sink requirement: a [`PortBase`] (a variable,
/// or the return value) and its path, `fields`. See [`SummaryRequires`] and [`EndpointRequires`]
#[derive(Debug, Eq, PartialEq, Hash, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Port {
    pub base: PortBase,
    pub fields: ThinVec<PathSegment>,
}

impl Display for Port {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Port { base, fields } = self;
        write!(f, "{base}")?;
        for field in fields {
            write!(f, ".{field}")?;
        }
        Ok(())
    }
}

#[derive(Debug, Eq, PartialEq, Hash, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum FlowSpec {
    /// Requires a flow
    FlowPresent,
    /// Requires absence of a flow
    FlowAbsent,
}

/// A flowy program contains a CFG and some requirements to check.
#[derive(Debug, Default)]
pub struct FlowyProgram {
    pub requirements: FlowyRequires,
    /// The program to be checked.
    pub program_info: ProgramInfo,
}

/// Requirements to check on summaries and taint endpoints.
#[derive(Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FlowyRequires {
    /// Function names and summary requirements to check
    pub summary_requires: SummaryRequires,
    /// Source-sink requirements to check
    pub endpoint_requires: EndpointRequires,
}

impl Display for FlowyRequires {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.summary_requires, self.endpoint_requires)
    }
}

/// Summaries produced by indexing are checked against these requirements.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SummaryRequires {
    /// Maps function name to list of summary requirements
    pub requires: HashMap<ArcIntern<str>, Vec<SummarySpec>>,
}

impl Display for SummaryRequires {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (function, reqs) in &self.requires {
            writeln!(f, "summary requirements for {function}")?;
            for summary_spec in reqs {
                writeln!(f, "{summary_spec}")?;
            }
            writeln!(f, "end summary requirements for {function}")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SummarySpec {
    pub dest: Port,
    pub flow: FlowSpec,
    /// A deep read (`dest <-* source`): checked against the deep summaries, not the ordinary
    /// ones.
    pub deep: bool,
    pub source: Port,
    /// The destination and the source as written.
    pub text: (String, String),
    /// The 1-based line of the `summaries` entry.
    pub line: usize,
}

impl SummarySpec {
    /// The flow this entry is about, in function `function`, by the names it is written with:
    /// `F: d <- s`, or `F: d <-* s` for a deep one, whether the entry requires or forbids it.
    pub fn flow_name(&self, function: &str) -> String {
        let arrow = if self.deep { "<-*" } else { "<-" };
        format!("{function}: {} {arrow} {}", self.text.0, self.text.1)
    }
}

impl Display for SummarySpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let SummarySpec {
            dest: dst,
            flow: spec,
            deep,
            source: src,
            text: _,
            line: _,
        } = self;
        let spec = match spec {
            FlowSpec::FlowPresent => "",
            FlowSpec::FlowAbsent => "! ",
        };
        let arrow = if *deep { "<-*" } else { "<-" };
        write!(f, "  {spec}{dst} {arrow} {src}")
    }
}

/// Taint flows produced by querying are checked against these requirements.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EndpointRequires {
    /// Maps function to list of endpoint requirements
    pub requires: HashMap<ArcIntern<str>, Vec<(Endpoint, FlowSpec)>>,
}

impl Display for EndpointRequires {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (function, endpoints) in &self.requires {
            writeln!(f, "source-sink requirements for {function}")?;
            for (endpoint, spec) in endpoints {
                match spec {
                    FlowSpec::FlowPresent => writeln!(f, "  must reach {endpoint}")?,
                    FlowSpec::FlowAbsent => writeln!(f, "  error to reach {endpoint}")?,
                }
            }
            writeln!(f, "end source-sink requirements for {function}")?;
        }
        Ok(())
    }
}

/// An endpoint is a source or a sink.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Endpoint {
    pub infunc: ArcIntern<str>,
    pub port: AccessPath,
    /// The taint label
    pub label: String,
    pub direction: EndpointDirection,
    /// The parameter index of the port's base, if the base is (a copy of) a parameter as the
    /// caller passed it. `Some` anchors the endpoint at the function's call sites (the call-arg
    /// for this formal, at the port's path); `None` (a local such as a `source`'s returned
    /// value, or a global) keeps it function-anchored.
    pub formal: Option<i16>,
    pub source_info: SourceInfo,
    /// Optional expected number of distinct source->sink paths to assert for
    /// this endpoint. Supplied as a trailing integer argument to the
    /// `source`/`sink` (and `errsource`/`errsink`) intrinsic, e.g.
    /// `sink(x, Label, 2)`. When `None`, the endpoint is checked for *presence*
    /// only (the default). When `Some(n)`, the SARIF path check asserts
    /// that exactly `n` distinct paths reach (for a sink) or leave (for a
    /// source) this endpoint -- this is how we encode the call-site-distinct
    /// path expectation that formal-anchored endpoints currently collapse.
    pub path_count: Option<usize>,
    /// The call as written, whitespace collapsed and without its `;`: `sink(q, X)`.
    pub call: String,
}

impl Endpoint {
    /// Whether `self` and `other`, endpoints of one program, are on one vertex: on one port of
    /// one function, or on the argument of one of its parameters at one path.
    pub fn on_same_vertex(&self, other: &Endpoint) -> bool {
        self.infunc == other.infunc
            && self.port.segments == other.port.segments
            && match (self.formal, other.formal) {
                (Some(a), Some(b)) => a == b,
                (None, None) => self.port.base == other.port.base,
                _ => false,
            }
    }
}

impl Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Endpoint {
            infunc,
            port,
            label,
            direction,
            formal: _,
            source_info,
            path_count,
            call: _,
        } = self;
        write!(
            f,
            "{}@{}: {} is a {} label '{}'",
            infunc, source_info, port, direction, label
        )?;
        if let Some(n) = path_count {
            write!(f, " (expect {n} paths)")?;
        }
        Ok(())
    }
}

/// Specifies whether an endpoint is:
/// 1. a source and tracks data flow forward; or
/// 2. a sink and tracks data flow backward.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum EndpointDirection {
    Source,
    Sink,
}

impl Display for EndpointDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EndpointDirection::Source => write!(f, "source"),
            EndpointDirection::Sink => write!(f, "sink"),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Env {
    /// Parameters by name.
    parameters: HashMap<String, VariableRef>,
    /// Globals by name.
    globals: HashMap<String, GlobalIdx>,
}

/// Compile errors
#[derive(Error, Debug)]
pub enum FlowyError {
    #[error("i/o error")]
    Io(#[from] std::io::Error),
    #[error("parse error")]
    Parse(#[from] peg::error::ParseError<peg::str::LineCol>),
    #[error("ir verification error")]
    Verify(#[from] ctadl_ir::cir::VerifyErrors),
    #[error("{line}:{col}: {message}")]
    Compile {
        message: String,
        line: usize,
        col: usize,
    },
}

/// Compiles a flowy program.
///
/// The program is returned in SSA form.
pub fn compile_program<P: AsRef<std::path::Path>>(file: P) -> Result<FlowyProgram, FlowyError> {
    let file = file.as_ref();
    let contents = source_info::read_source(file)?;
    compile_program_contents(file.to_string_lossy().as_ref(), contents.as_str())
}

/// The line that separates two programs of one project in a flowy file.
pub const PROGRAM_SEPARATOR: &str = "// --- program ---";

/// The programs of a flowy file: the text between [`PROGRAM_SEPARATOR`] lines, each program the
/// whole file with every other program's lines blanked, so that a position in an error is a
/// position in the file. A file with no separator is one program.
pub fn split_programs(contents: &str) -> Vec<String> {
    let lines: Vec<&str> = contents.lines().collect();
    let mut owner = Vec::with_capacity(lines.len());
    let mut n = 0;
    for line in &lines {
        if line.trim() == PROGRAM_SEPARATOR {
            n += 1;
        }
        owner.push(n);
    }
    (0..=n)
        .map(|p| {
            lines
                .iter()
                .zip(&owner)
                .map(|(line, &o)| if o == p { *line } else { "" })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect()
}

/// Compiles every program of a flowy file ([`split_programs`]): the programs of one project,
/// which share a global of one name (G3) and nothing else.
pub fn compile_programs<P: AsRef<std::path::Path>>(
    file: P,
) -> Result<Vec<FlowyProgram>, FlowyError> {
    let file = file.as_ref();
    let contents = source_info::read_source(file)?;
    split_programs(&contents)
        .iter()
        .enumerate()
        .map(|(i, text)| {
            let name = if i == 0 {
                file.to_string_lossy().to_string()
            } else {
                format!("{}#{i}", file.to_string_lossy())
            };
            compile_program_contents(&name, text)
        })
        .collect()
}

/// A sink of a flowy program, named as the semantics corpus names it.
#[derive(Debug, Clone)]
pub struct NamedSink<'p> {
    pub function: String,
    pub endpoint: &'p Endpoint,
    /// The call as written ([`Endpoint::call`]), `sink(q, X)`; when the function has several
    /// calls of that text, `#k` after it, `k` counting them from 1 in source order.
    pub name: String,
    /// Whether the flow is required (`sink`) or forbidden (`errsink`).
    pub present: bool,
}

impl FlowyProgram {
    /// The `summaries` entries the reference checks (`ctadl_ir::semantics`), as its summary flows,
    /// each named by [`SummarySpec::flow_name`] and with its entry, in function then source
    /// order; and the names of those it does not check, each with why: a deep flow, or one with a
    /// return source.
    pub fn reference_summary_flows(
        &self,
    ) -> (
        Vec<(SummaryFlow, &SummarySpec)>,
        Vec<(String, &'static str)>,
    ) {
        let mut functions: Vec<_> = self.requirements.summary_requires.requires.iter().collect();
        functions.sort_by(|a, b| a.0.cmp(b.0));
        let mut flows = Vec::new();
        let mut skipped = Vec::new();
        for (function, specs) in functions {
            for spec in specs {
                let name = spec.flow_name(function);
                if spec.deep {
                    skipped.push((name, "deep"));
                    continue;
                }
                if spec.source.base.return_index().is_some() {
                    skipped.push((name, "return source"));
                    continue;
                }
                let path = |port: &Port| {
                    let base = match &port.base {
                        PortBase::Var(v) => v.clone(),
                        PortBase::Global(name) => VariableRef::global(
                            self.program_info
                                .program
                                .globals
                                .lookup(name)
                                .expect("a summary names a declared global"),
                        ),
                        PortBase::Return(_) => unreachable!("a return source is skipped"),
                    };
                    AccessPath::new(base, port.fields.iter().cloned())
                };
                let dst = match spec.dest.base.return_index() {
                    Some(j) => SummaryDst::Return(j.into(), spec.dest.fields.to_vec()),
                    None => SummaryDst::Formal(path(&spec.dest)),
                };
                flows.push((
                    SummaryFlow {
                        function: Symbol::from(&**function),
                        name: Symbol::from(name.as_str()),
                        src: path(&spec.source),
                        dst,
                    },
                    spec,
                ));
            }
        }
        (flows, skipped)
    }

    /// Every source endpoint, with its function.
    pub fn sources(&self) -> Vec<(String, &Endpoint)> {
        let mut out: Vec<(String, &Endpoint)> = self
            .requirements
            .endpoint_requires
            .requires
            .iter()
            .flat_map(|(f, eps)| eps.iter().map(move |(e, _)| (f.to_string(), e)))
            .filter(|(_, e)| matches!(e.direction, EndpointDirection::Source))
            .collect();
        out.sort_by_key(|(f, e)| (f.clone(), e.source_info));
        out
    }

    /// Every sink endpoint, named as [`NamedSink::name`] says, in function then source order.
    pub fn named_sinks(&self) -> Vec<NamedSink<'_>> {
        let mut functions: Vec<_> = self
            .requirements
            .endpoint_requires
            .requires
            .iter()
            .collect();
        functions.sort_by(|a, b| a.0.cmp(b.0));
        let mut out = Vec::new();
        for (function, endpoints) in functions {
            let mut endpoints: Vec<_> = endpoints
                .iter()
                .filter(|(e, _)| matches!(e.direction, EndpointDirection::Sink))
                .collect();
            endpoints.sort_by_key(|(e, _)| e.source_info);
            let mut total: HashMap<&str, usize> = HashMap::new();
            for (e, _) in &endpoints {
                *total.entry(e.call.as_str()).or_default() += 1;
            }
            let mut seen: HashMap<&str, usize> = HashMap::new();
            for (endpoint, spec) in endpoints {
                let call = endpoint.call.as_str();
                let k = seen.entry(call).or_default();
                *k += 1;
                let name = if total[call] > 1 {
                    format!("{call}#{k}")
                } else {
                    call.to_string()
                };
                out.push(NamedSink {
                    function: function.to_string(),
                    endpoint,
                    name,
                    present: matches!(spec, FlowSpec::FlowPresent),
                });
            }
        }
        out
    }
}

/// Compiles a flowy program to the IR it lowers to, before SSA conversion and before any pass.
/// This is the input of the IR pass pipeline; [`compile_program_contents`] is the analysis's.
pub fn compile_ir(artifact_name: &str, contents: &str) -> Result<Program, FlowyError> {
    let mut ctx = FlowyCtx::new(artifact_name);
    ctx.parse(contents)?;
    ctx.program.verify()?;
    Ok(ctx.program)
}

pub fn compile_program_contents(
    artifact_name: &str,
    contents: &str,
) -> Result<FlowyProgram, FlowyError> {
    let mut result = FlowyProgram::default();
    let mut ctx = FlowyCtx::new(artifact_name);

    ctx.parse(contents)?;

    ctx.program.verify()?;
    let program_info = ProgramInfo {
        vmt: VirtualMethodTable::named_by_ir(&ctx.program),
        program: ctx.program,
        source_info: ctx.source_info_builder.finish(),
    };
    result.program_info = program_info;
    let summary_requires = SummaryRequires {
        requires: ctx.summary_requires,
    };

    // Transform each func to SSA and extract endpoint requirements
    let mut ssa_funcs = Vec::new();
    let mut find_specs = ExtractSpec::default();
    while let Some(mut f) = result.program_info.program.functions.pop() {
        ssa::transform(&mut f, false);
        find_specs.set_function_name(f.name.clone().into());
        find_specs.visit_function_data(FunctionIdx::new(0), &mut f);
        ssa_funcs.push(f);
    }
    result
        .program_info
        .program
        .functions
        .extend(ssa_funcs.into_iter().rev());
    let mut endpoint_requires = EndpointRequires {
        requires: find_specs.endpoint_requires,
    };
    for (endpoint, _) in endpoint_requires.requires.values_mut().flatten() {
        if let Some((_, span)) = result
            .program_info
            .source_info
            .resolve(endpoint.source_info.span_id)
            && let source_info::SpanLen::ByteLen(len) = span.len
            && let Some(text) = contents.get(span.start as usize..(span.start + len) as usize)
        {
            let text = text.trim_end().trim_end_matches(';');
            endpoint.call = text.split_whitespace().collect::<Vec<_>>().join(" ");
        }
    }
    result.requirements = FlowyRequires {
        endpoint_requires,
        summary_requires,
    };
    Ok(result)
}

/// The intrinsics that declare an endpoint. No function may take their names.
const ENDPOINTS: [&str; 4] = ["source", "errsource", "sink", "errsink"];

#[derive(Debug)]
struct FlowyCtx {
    /// The program we parse into
    program: Program,
    artifact_key: source_info::ArtifactKey,
    source_info_builder: source_info::SourceInfoBuilder,
    summary_requires: HashMap<ArcIntern<str>, Vec<SummarySpec>>,
    /// Global variables, by name.
    toplevel_vars: HashMap<String, GlobalIdx>,
    /// The return arity of each function the program defines, by name.
    arities: HashMap<String, u8>,
    /// Used for temporaries
    counter: Counter,
}

impl FlowyCtx {
    fn new(artifact_name: &str) -> Self {
        let artifact_key = source_info::ArtifactKey {
            path: artifact_name.to_string(),
            sub_artifact_id: 0,
            hash: Vec::new(),
            encoding: source_info::ArtifactEncoding::Utf8,
        };
        let artifact_metadata = source_info::ArtifactMetadata::new();
        Self {
            program: Default::default(),
            artifact_key,
            source_info_builder: source_info::SourceInfoBuilder::new(artifact_metadata),
            summary_requires: Default::default(),
            toplevel_vars: Default::default(),
            arities: Default::default(),
            counter: Default::default(),
        }
    }

    /// Parse the program from a string
    fn parse(&mut self, contents: &str) -> Result<(), FlowyError> {
        let lines = LineIndex::new(contents);
        let defs = parse::flowy::program(contents, &lines)?;
        // Collect the globals and function names first, since a function may refer to either
        // before its definition.
        let mut func_defs = Vec::new();
        let mut defined_functions = HashSet::new();
        for def in defs {
            match def {
                parse::Def::Var(name, span) => {
                    let span = self.span_for(&span);
                    let idx = self.program.declare_global(name.name, Some(span));
                    self.toplevel_vars.insert(name.name.to_string(), idx);
                }
                parse::Def::Function(f) => {
                    defined_functions.insert(f.name.name.to_string());
                    self.arities
                        .insert(f.name.name.to_string(), f.return_arity.unwrap_or(0));
                    func_defs.push(f);
                }
            }
        }
        for f in &func_defs {
            self.parse_function_def(f, &defined_functions)?;
        }
        Ok(())
    }

    /// The span of the bytes `span` covers.
    fn span_for(&mut self, span: &std::ops::Range<usize>) -> source_info::FileSpanId {
        let start = span.start.try_into().unwrap();
        let len = source_info::SpanLen::ByteLen(span.len().try_into().unwrap());
        self.source_info_builder
            .span_for(self.artifact_key.clone(), start, len)
    }

    /// The source info for a statement or terminator spanning `span`.
    fn source_info(&mut self, span: &std::ops::Range<usize>) -> SourceInfo {
        SourceInfo::new(self.span_for(span))
    }

    /// Builds the function `def` defines: its formals, where clause, blocks and gotos.
    fn parse_function_def(
        &mut self,
        def: &parse::FunctionDef<'_>,
        defined_functions: &HashSet<String>,
    ) -> Result<(), FlowyError> {
        // Function we're building
        let function = self.program.new_function();
        let mut env = Env {
            globals: self.toplevel_vars.clone(),
            ..Default::default()
        };

        let name = def.name.name;
        if ENDPOINTS.contains(&name) {
            return Err(compile_error(
                def.name.pos,
                format!("name is reserved: '{name}'"),
            ));
        }
        self.program[function].name = name.to_string();

        self.parse_formals(&def.params, &mut env, function)?;
        if let Some(arity) = def.return_arity {
            self.program.functions[function].set_return_type(ReturnType { arity });
        }
        if let Some(entries) = &def.summaries {
            self.parse_where_clause(entries, &env, function, def.return_arity.unwrap_or(0))?;
        }

        // Parse the blocks, associating block labels with their basic block number and goto
        // targets
        let mut terminators = HashMap::new();
        for b in &def.blocks {
            // New basic block to fill in
            let block = self.program[function]
                .blocks
                .blocks_mut()
                .push(BasicBlockData::new(None));
            let targets = self.parse_block(b, &env, function, block, defined_functions)?;
            terminators.insert(BlockLabel(b.label.name.to_string()), (block, targets));
        }

        // Once we've parsed all the blocks, validate the target labels and convert them to basic
        // block indices and generate the goto instructions.
        for (_, (block, info)) in terminators.iter() {
            let Some(info) = info else {
                continue;
            };
            let (targets, pos) = info;
            let source_info = targets.source_info;
            let targets = targets
                .targets
                .iter()
                .map(|target| match terminators.get(target) {
                    None => {
                        let BlockLabel(s) = target;
                        Err(compile_error(
                            *pos,
                            format!("goto refers to nonexistent block: '{s}'"),
                        ))
                    }
                    Some((target_block, _)) => Ok(*target_block),
                });
            let targets: Result<SmallVec<[_; 4]>, _> = targets.collect();
            let blocks = self.program[function].blocks.blocks_mut();
            blocks[*block].terminator = Some(Terminator::new(
                TerminatorKind::Goto { targets: targets? },
                source_info,
            ));
        }
        Ok(())
    }

    /// Parse formals and append them to the function. Adds to the locals map the variables for the
    /// parameters
    fn parse_formals(
        &mut self,
        formals: &[parse::Param<'_>],
        locals: &mut Env,
        function: FunctionIdx,
    ) -> Result<(), FlowyError> {
        let params = &mut self.program[function].params;
        for formal in formals {
            if locals.globals.contains_key(formal.name.name) {
                return Err(compile_error(
                    formal.name.pos,
                    format!(
                        "parameter '{}' has the name of a global; a global cannot be shadowed",
                        formal.name.name
                    ),
                ));
            }
            params.parameters.push(formal.ty);
            let index = params.last_index().unwrap();
            locals.parameters.insert(
                formal.name.name.to_string(),
                VariableRef::new_parameter(index),
            );
        }
        Ok(())
    }

    /// Parses a basic block and returns any goto targets from the terminator, with the position of
    /// the goto.
    fn parse_block(
        &mut self,
        b: &parse::Block<'_>,
        locals: &Env,
        function: FunctionIdx,
        block: BasicBlockIdx,
        defined_functions: &HashSet<String>,
    ) -> Result<Option<(GotoTargets, Pos)>, FlowyError> {
        for stmt in &b.stmts {
            self.parse_stmt(stmt, locals, function, block, defined_functions)?;
        }
        let source_info = self.source_info(&b.terminator.span);
        match &b.terminator.kind {
            parse::TerminatorKind::Goto(targets) => {
                let targets = GotoTargets {
                    targets: targets
                        .iter()
                        .map(|t| BlockLabel(t.name.to_string()))
                        .collect(),
                    source_info,
                };
                Ok(Some((targets, b.terminator.pos)))
            }
            parse::TerminatorKind::Return(values) => {
                let func = &mut self.program[function];
                let arity = usize::from(func.return_type.arity);
                if values.len() != arity {
                    return Err(compile_error(
                        b.terminator.pos,
                        format!(
                            "this returns {} value(s), but '{}' is declared to return {arity}{}",
                            values.len(),
                            func.name,
                            if arity == 0 { " (no ': k')" } else { "" },
                        ),
                    ));
                }
                let data = &mut func.blocks[block];
                let local_table = &mut func.locals;
                let mut args = Vec::with_capacity(values.len());
                for value in values {
                    let r = parse_ref(locals, local_table, value, defined_functions)?;
                    args.push(lower_ref(r));
                }
                data.terminator = Some(Terminator::new(
                    TerminatorKind::Return { args: args.into() },
                    source_info,
                ));
                Ok(None)
            }
        }
    }

    /// Parses a statement and appends it to the basic block.
    fn parse_stmt(
        &mut self,
        stmt: &parse::Stmt<'_>,
        locals: &Env,
        function: FunctionIdx,
        block: BasicBlockIdx,
        defined_functions: &HashSet<String>,
    ) -> Result<(), FlowyError> {
        use StatementKind::*;
        let source_info = self.source_info(&stmt.span);
        // Disjoint borrow of the block being built and the function's locals table, so temporaries
        // and named locals can be interned while lowering statements.
        let func = &mut self.program[function];
        let data = &mut func.blocks[block];
        let local_table = &mut func.locals;
        match &stmt.kind {
            parse::StmtKind::Assign { dest, sources } => {
                let dest_pos = dest.base.pos;
                let dest = parse_access_path(locals, local_table, dest)?;
                reject_whole_global_write(&dest, dest_pos)?;
                // src is comma-separated; each source is an access path, a `value(..)` of one,
                // or a constant.
                let mut src = Vec::new();
                for p in sources {
                    src.push(match p {
                        Operand::Value(ap, _) => {
                            Exp::Value(parse_access_path(locals, local_table, ap)?)
                        }
                        p => lower_ref(parse_ref(locals, local_table, p, defined_functions)?),
                    });
                }
                data.push_back(Statement::new(
                    StatementKind::assign(dest, src),
                    source_info,
                ));
            }
            parse::StmtKind::AssignCall {
                dests,
                callee: callee_ap,
                args,
            } => {
                let mut dest_paths = Vec::with_capacity(dests.len());
                for dest in dests {
                    dest_paths.push(match dest {
                        parse::Dest::Path(ap) => {
                            let dest = parse_access_path(locals, local_table, ap)?;
                            reject_whole_global_write(&dest, ap.base.pos)?;
                            Some(dest)
                        }
                        parse::Dest::Ignore(_) => None,
                    });
                }
                let callee = parse_access_path(locals, local_table, callee_ap)?;
                let actuals = parse_actuals(locals, local_table, args, defined_functions)?;
                let style = lower_call_style(
                    local_table,
                    callee,
                    &["source", "errsource"],
                    defined_functions,
                );

                let is_source = matches!(
                    &style,
                    CallStyle::DirectCall {
                        call_edges: CallEdges::Explicit(edges),
                    } if edges[0] == "source" || edges[0] == "errsource"
                );
                let mut args: ThinVec<Exp> = ThinVec::new();
                for (i, x) in actuals.into_iter().enumerate() {
                    if is_source && i == 0 {
                        // Stringify only the label (index 0); pass any trailing actuals
                        // (e.g. the path-count int in `source(Label, n)`) through, lowering
                        // any field reads, so they reach `ExtractSpec` as-is.
                        args.push(Exp::Str(label_string(local_table, &x).into()));
                    } else {
                        args.push(lower_ref(x));
                    }
                }

                // A call of a function the program defines has one destination per value it
                // returns.
                if let CallStyle::DirectCall {
                    call_edges: CallEdges::Explicit(edges),
                } = &style
                    && let Some(&arity) = self.arities.get::<str>(edges[0].as_ref())
                    && dests.len() != usize::from(arity)
                {
                    let ignore = vec!["_"; usize::from(arity)].join(", ");
                    let fix = match arity {
                        0 => format!(
                            "'{}' returns nothing: call it as '{}(...);'",
                            edges[0], edges[0]
                        ),
                        _ => format!(
                            "name one destination per value, '_' for one to ignore \
                             ('{ignore} = {}(...);'), or none to ignore them all",
                            edges[0]
                        ),
                    };
                    return Err(compile_error(
                        stmt.pos,
                        format!(
                            "this call has {} destination(s), but '{}' returns {arity} value(s): {fix}",
                            dests.len(),
                            edges[0],
                        ),
                    ));
                }

                // A temporary for each result of the call, then each assigned to its
                // destination: a copy, or a store to a path. An ignored result's temporary is
                // never read.
                let tmps: ThinVec<VariableRef> = dest_paths
                    .iter()
                    .map(|_| {
                        VariableRef::new_local_idx(
                            local_table.get_or_intern(&format!("t{}?", self.counter.next())),
                        )
                    })
                    .collect();
                let call = CallAssign {
                    style,
                    rets: tmps.clone(),
                    args,
                };
                data.push_back(Statement::new(call, source_info));
                for (dest, tmp) in dest_paths.into_iter().zip(tmps) {
                    if let Some(dest) = dest {
                        data.push_back(Statement::new(
                            StatementKind::assign(dest, [Exp::variable(tmp)]),
                            source_info,
                        ));
                    }
                }
            }
            parse::StmtKind::Call { callee, args } => {
                let callee = parse_access_path(locals, local_table, callee)?;
                let actuals = parse_actuals(locals, local_table, args, defined_functions)?;

                let style = lower_call_style(local_table, callee, &ENDPOINTS, defined_functions);

                // A statement `source(x.y.z, L)` marks the path as a source, as `sink` does.
                let endpoint = match &style {
                    CallStyle::DirectCall {
                        call_edges: CallEdges::Explicit(edges),
                    } if ENDPOINTS.contains(&edges[0].as_ref()) => Some(edges[0].clone()),
                    _ => None,
                };
                if let Some(name) = &endpoint {
                    let is_source = name.ends_with("source");
                    let hint = if is_source {
                        format!("; a source on a new value is `x = {name}(Label)`")
                    } else {
                        String::new()
                    };
                    if actuals.len() < 2 {
                        return Err(compile_error(
                            stmt.pos,
                            format!(
                                "`{name}(x, Label)` takes an access path and a taint label{hint}"
                            ),
                        ));
                    }
                    // A port on a global stays on the lowering temp (`port_of`), and a source on
                    // that copy would label nothing the program reads.
                    if is_source
                        && let ParsedRef::AccessPath(ap) = &actuals[0]
                        && matches!(ap.base.variable, Variable::Global(_))
                    {
                        return Err(compile_error(
                            stmt.pos,
                            format!(
                                "`{name}(x, Label)` on a global's access path is not supported{hint}"
                            ),
                        ));
                    }
                }
                let args: ThinVec<Exp> = if endpoint.is_some() {
                    // Lowers `sink(x.y.z, Test)` into `t0 = x.y.z; sink(t0, Test)` so that when
                    // the sink call is removed, x.y.z remains in the program.
                    let tmp = VariableRef::new_local_idx(
                        local_table.get_or_intern(&format!("t{}?", self.counter.next())),
                    );
                    let mut args = ThinVec::with_capacity(actuals.len());
                    let mut port_ref: Option<ParsedRef> = None;
                    for (i, x) in actuals.into_iter().enumerate() {
                        if i == 0 {
                            // use a temporary for the sink argument
                            args.push(Exp::variable(tmp.clone()));
                            port_ref = Some(x);
                        } else if i == 1 {
                            args.push(Exp::Str(label_string(local_table, &x).into()));
                        } else {
                            args.push(lower_ref(x));
                        }
                    }
                    // `t0 = x.y.z`, the port read into a temporary.
                    if let Some(port) = port_ref {
                        let port_val = lower_ref(port);
                        let assign_tmp = StatementKind::assign(tmp.clone(), [port_val]);
                        data.push_back(Statement::new(assign_tmp, source_info));
                    }
                    args
                } else {
                    let mut args = ThinVec::with_capacity(actuals.len());
                    for x in actuals {
                        args.push(lower_ref(x));
                    }
                    args
                };
                let rets = thin_vec![];
                let call = CallAssign { style, rets, args };
                data.push_back(Statement::new(call, source_info));
            }
        }
        Ok(())
    }

    fn parse_where_clause(
        &mut self,
        entries: &[parse::SummaryEntry<'_>],
        locals: &Env,
        function: FunctionIdx,
        arity: u8,
    ) -> Result<(), FlowyError> {
        // TODO this can just parse into a local type instead of indexing by function name
        let target = ArcIntern::<str>::from(self.program[function].name.clone());
        for entry in entries {
            let spec = SummarySpec {
                dest: parse_summary_ap(locals, &entry.dest, arity)?,
                flow: entry.flow.clone(),
                deep: entry.deep,
                source: parse_summary_ap(locals, &entry.source, arity)?,
                text: entry.text.clone(),
                line: entry.pos.line,
            };
            self.summary_requires
                .entry(target.clone())
                .or_default()
                .push(spec);
        }
        Ok(())
    }
}

#[derive(Debug)]
struct GotoTargets {
    targets: SmallVec<[BlockLabel; 4]>,
    source_info: SourceInfo,
}

#[derive(Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(transparent)]
struct BlockLabel(String);

/// A summary access path is parsed into a port, which is a spec for the parameters or return value
/// of a function.
/// `arity` is the function's return arity, which bounds a return port.
fn parse_summary_ap(
    env: &Env,
    port: &parse::SummaryPort<'_>,
    arity: u8,
) -> Result<Port, FlowyError> {
    let ap = match port {
        parse::SummaryPort::Return {
            index,
            segments,
            pos,
        } => {
            let index = match *index {
                None if arity > 1 => {
                    return Err(compile_error(
                        *pos,
                        format!(
                            "the function returns {arity} values, so a summary names which: \
                             'return(0)' to 'return({})'",
                            arity - 1
                        ),
                    ));
                }
                None if arity == 0 => {
                    return Err(compile_error(
                        *pos,
                        "a summary names the return value, but the function returns nothing \
                         (no ': k')",
                    ));
                }
                None => None,
                Some((j, jpos)) => match u8::try_from(j) {
                    Ok(j) if j < arity => Some(j),
                    _ => {
                        return Err(compile_error(
                            jpos,
                            format!(
                                "'return({j})' names no return value: the function returns {arity}"
                            ),
                        ));
                    }
                },
            };
            return Ok(Port {
                base: PortBase::Return(index),
                fields: path_segments(segments)?,
            });
        }
        parse::SummaryPort::Path(ap) => ap,
    };
    let name = ap.base.name;
    let field_accesses = path_segments(&ap.segments)?;
    // The port has to refer to a formal or a global.
    if let Some(v) = env.parameters.get(name) {
        Ok(Port {
            base: PortBase::Var(v.clone()),
            fields: field_accesses,
        })
    } else if env.globals.contains_key(name) {
        Ok(Port {
            base: PortBase::Global(ArcIntern::from(name)),
            fields: field_accesses,
        })
    } else {
        Err(compile_error(
            ap.base.pos,
            format!("a summary names '{name}', which is neither a formal nor a global"),
        ))
    }
}

/// Converts a path (the segments of a syntactic access path), rejecting `.*`.
///
/// The grammar accepts `.*`, but flowy has no wildcard field, so there is no [`PathSegment`] to
/// return for one: it is a positioned compile error.
fn path_segments(segments: &[parse::Segment<'_>]) -> Result<ThinVec<PathSegment>, FlowyError> {
    segments
        .iter()
        .map(|s| match s {
            parse::Segment::Field(name) => Ok(PathSegment::field(*name)),
            parse::Segment::Deref => Ok(PathSegment::Deref),
            parse::Segment::Value => Ok(PathSegment::Value),
            parse::Segment::Offset(offset) => Ok(PathSegment::offset(*offset)),
            parse::Segment::Star(pos) => Err(compile_error(
                *pos,
                "'.*' is not an access-path segment: there is no wildcard field. Write the field \
                 name, or '.[n]' for an offset",
            )),
        })
        .collect()
}

/// Rejects a write to a whole global (G4), with an error that says where to write instead.
fn reject_whole_global_write(dest: &AccessPath, pos: Pos) -> Result<(), FlowyError> {
    if dest.is_pathless() && dest.base.variable.is_global() {
        return Err(compile_error(
            pos,
            "a global is never rebound: write a location below it, such as 'g.deref' or 'g.f'",
        ));
    }
    Ok(())
}

fn compile_error(pos: Pos, message: impl Into<String>) -> FlowyError {
    FlowyError::Compile {
        message: message.into(),
        line: pos.line,
        col: pos.col,
    }
}

/// A parsed operand: either a value (constant / function pointer) or an [`AccessPath`]. A field
/// read is not expressible as an [`Exp`], so an access path with fields must be lowered into loads
/// (see [`lower_ref`]) before it can be used as an rvalue; when used as an lvalue or callee its
/// path is consumed directly.
enum ParsedRef {
    Value(Exp),
    /// An access path, whose path may mix offsets and symbolic fields. Symbolic segments are
    /// resolved into loads by [`lower_ref`] (rvalue) or lowered to a store/callee elsewhere.
    AccessPath(AccessPath),
}

impl std::fmt::Display for ParsedRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParsedRef::Value(e) => write!(f, "{e}"),
            ParsedRef::AccessPath(AccessPath { base, segments }) => {
                write!(f, "{base}")?;
                for s in segments {
                    write!(f, ".{s}")?;
                }
                Ok(())
            }
        }
    }
}

/// Renders a source/sink label from a parsed operand. Local bases are resolved to their source
/// *name* (`%S`) rather than their interned display (`%L{idx}`): a label like `S` is a taint
/// category shared across functions, but interning assigns it a different [`LocalIdx`] in each
/// function, so the raw index display would make `source(S)` and `sink(_, S)` disagree.
fn label_string(local_table: &Locals, r: &ParsedRef) -> String {
    use std::fmt::Write as _;
    match r {
        ParsedRef::Value(e) => format!("{e}"),
        ParsedRef::AccessPath(AccessPath { base, segments }) => {
            let mut s = String::new();
            match &base.variable {
                Variable::Local(idx) => {
                    let _ = write!(s, "%{}", local_table.name(*idx));
                    if let Some(v) = base.version {
                        let _ = write!(s, "_{v}");
                    }
                }
                _ => {
                    let _ = write!(s, "{base}");
                }
            }
            for seg in segments {
                let _ = write!(s, ".{seg}");
            }
            s
        }
    }
}

/// Lowers a parsed operand into an rvalue [`Exp`]: a value passes through, and an access path is
/// the operand itself.
fn lower_ref(r: ParsedRef) -> Exp {
    match r {
        ParsedRef::Value(e) => e,
        ParsedRef::AccessPath(ap) => Exp::Path(ap),
    }
}

/// Chooses how to call `callee`: directly when it names one of `builtins` or a function defined in
/// this program, otherwise through a function pointer read at the callee's access path.
fn lower_call_style(
    local_table: &mut Locals,
    callee: AccessPath,
    builtins: &[&str],
    defined_functions: &HashSet<String>,
) -> CallStyle {
    if !callee.is_pathless() {
        return CallStyle::FuncPtrCall {
            callee,
            signature: None,
        };
    }
    let variable = callee.base;
    if let Variable::Local(idx) = &variable.variable {
        let name = local_table.name(*idx);
        if builtins.contains(&name) || defined_functions.contains(name) {
            return CallStyle::DirectCall {
                call_edges: CallEdges::Explicit(vec![name.to_string()].into()),
            };
        }
    }
    CallStyle::FuncPtrCall {
        callee: AccessPath::from(variable),
        signature: None,
    }
}

/// Resolves a syntactic access path in a function body (as opposed to a summary access path, see
/// [`parse_summary_ap`]) to an [`AccessPath`]. A global's name is the global, `$name`.
fn parse_access_path(
    env: &Env,
    local_table: &mut Locals,
    ap: &parse::AccessPath<'_>,
) -> Result<AccessPath, FlowyError> {
    let name = ap.base.name;
    let field_accesses = path_segments(&ap.segments)?;
    Ok(if let Some(v) = env.parameters.get(name) {
        AccessPath::new(v.clone(), field_accesses)
    } else if let Some(&idx) = env.globals.get(name) {
        AccessPath::new(VariableRef::global(idx), field_accesses)
    } else {
        // treat it as local
        AccessPath::new(
            VariableRef::new_local_idx(local_table.get_or_intern(name)),
            field_accesses,
        )
    })
}

fn parse_ref(
    env: &Env,
    local_table: &mut Locals,
    operand: &Operand<'_>,
    defined_functions: &HashSet<String>,
) -> Result<ParsedRef, FlowyError> {
    Ok(match operand {
        Operand::Int(i) => ParsedRef::Value(Exp::new_int(*i)),
        Operand::Str(s) => ParsedRef::Value(Exp::Str((*s).into())),
        Operand::FunctionPtr(f) => {
            if !defined_functions.contains(f.name) {
                log::warn!("function '{}' is not defined", f.name);
            }
            ParsedRef::Value(Exp::ObjectRef(CallObject::FunctionPtr(ArcIntern::from(
                f.name,
            ))))
        }
        Operand::AccessPath(ap) => ParsedRef::AccessPath(parse_access_path(env, local_table, ap)?),
        Operand::Value(_, pos) => {
            return Err(compile_error(
                *pos,
                "`value(..)` is only an assignment source: write `t = value(x); f(t)`",
            ));
        }
    })
}

fn parse_actuals(
    locals: &Env,
    local_table: &mut Locals,
    args: &[Operand<'_>],
    defined_functions: &HashSet<String>,
) -> Result<Vec<ParsedRef>, FlowyError> {
    args.iter()
        .map(|operand| parse_ref(locals, local_table, operand, defined_functions))
        .collect()
}

/// Reads a trailing integer argument, such as the `2` in `sink(x, Label, 2)`, as a path count.
/// Returns `None` for anything that is not a whole number of zero or more. A negative number
/// counts nothing, so it returns `None` too.
fn exp_to_count(e: &Exp) -> Option<usize> {
    usize::try_from(e.as_int()?).ok()
}

/// Visits the source/sink/errsource/errsink instructions and collects specs.
#[derive(Debug, Default)]
struct ExtractSpec {
    function: ArcIntern<str>,
    endpoint_requires: HashMap<ArcIntern<str>, Vec<(Endpoint, FlowSpec)>>,
    /// Maps a variable in the current function to the parameter index it (transitively)
    /// copies, populated as `Assign` statements are visited, so that an endpoint on a copy of a
    /// parameter is anchored at the function's call sites as one on the parameter is. Cleared
    /// per function.
    param_of: HashMap<VariableRef, i16>,
    /// The access path each single-source copy into a variable read. The front end lowers
    /// `sink(x.f, L)` to `t? = x.f; sink(t?, L)`, and this recovers `x.f` from `t?`. Cleared
    /// per function.
    read_of: HashMap<VariableRef, AccessPath>,
}

impl ExtractSpec {
    fn set_function_name(&mut self, function: ArcIntern<str>) {
        self.function = function;
        self.param_of.clear();
        self.read_of.clear();
    }

    /// The port of an endpoint whose argument is the temp `var`: the path the temp read. A path
    /// on a global stays on the temp, since an endpoint's port names a global by its name, which
    /// the program's index of it does not give.
    fn port_of(&self, var: &VariableRef) -> AccessPath {
        self.read_of
            .get(var)
            .filter(|ap| !matches!(ap.base.variable, Variable::Global(_)))
            .cloned()
            .unwrap_or_else(|| AccessPath::from(var.clone()))
    }

    /// The parameter index `var` (transitively) holds, if known. Only a parameter's entry
    /// version (0) is the caller's argument; a later version is a value the function wrote.
    fn formal_of(&self, var: &VariableRef) -> Option<i16> {
        match (&var.variable, var.version) {
            (Variable::Param(idx), None | Some(0)) => idx.index().try_into().ok(),
            (Variable::Param(_), Some(_)) => None,
            _ => self.param_of.get(var).copied(),
        }
    }
}

impl MutVisitor for ExtractSpec {
    fn visit_statement(&mut self, statement: &mut Statement, location: Location) {
        use StatementKind::*;
        self.super_statement(statement, location);
        let stmt = &mut statement.kind;
        if let Assign { dest, sources } = stmt
            && dest.is_pathless()
            && let [Exp::Path(ap)] = &sources[..]
        {
            self.read_of.insert(dest.base.clone(), ap.clone());
            // Only field-free copies of a parameter (or of an already-tracked variable) carry
            // its index.
            if ap.is_pathless()
                && let Some(formal) = self.formal_of(&ap.base)
            {
                self.param_of.insert(dest.base.clone(), formal);
            }
        }
        if let CallAssign {
            style:
                CallStyle::DirectCall {
                    call_edges: CallEdges::Explicit(edges),
                },
            rets,
            args,
        } = stmt
            && edges.len() == 1
        {
            let name = edges[0].as_ref();
            if !ENDPOINTS.contains(&name) {
                return;
            }
            let direction = if name.ends_with("source") {
                EndpointDirection::Source
            } else {
                EndpointDirection::Sink
            };
            let spec = if name.starts_with("err") {
                FlowSpec::FlowAbsent
            } else {
                FlowSpec::FlowPresent
            };
            // `x = source(L[, n])` is a source on the call's result, a value of its own. Every
            // other endpoint, `source(x, L[, n])` and `sink(x, L[, n])`, is on the path its
            // lowering temp read, and is not a call.
            let (port, label, count) = if rets.is_empty() {
                let port = self.port_of(args[0].variable_ref().unwrap());
                edges.clear();
                (port, &args[1], args.get(2))
            } else {
                (AccessPath::from(rets[0].clone()), &args[0], args.get(1))
            };
            let endpoint = Endpoint {
                infunc: self.function.clone(),
                formal: self.formal_of(&port.base),
                port,
                direction,
                label: label.str().unwrap().to_string(),
                source_info: statement.source_info,
                path_count: count.and_then(exp_to_count),
                // Filled from the source text once the program is compiled.
                call: String::new(),
            };
            self.endpoint_requires
                .entry(self.function.clone())
                .or_default()
                .push((endpoint, spec));
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Counter {
    value: u32,
}

impl Counter {
    #[inline]
    fn next(&mut self) -> u32 {
        let v = self.value;
        self.value += 1u32;
        v
    }
}

#[cfg(test)]
mod global_tests {
    use super::*;

    /// A global is declared at its `var`, and a statement spans its own text.
    #[test]
    fn a_global_is_declared_at_its_var() {
        let src = "// a global\nvar g;\ndef F() {\ns:\n  a = g.deref;\n  return;\n}\n";
        let prog = compile_program_contents("test.tnt", src).expect("compiles");
        let info = &prog.program_info;
        let g = info.program.globals.lookup("g").expect("g is declared");
        let span = info.program.globals.get(g).unwrap().span.expect("a span");
        let (artifact, span) = info.source_info.resolve(span).expect("the span resolves");
        assert_eq!(artifact.canonical_path, "test.tnt");
        let start = span.start as usize;
        let source_info::SpanLen::ByteLen(len) = span.len else {
            panic!("{span:?}");
        };
        assert_eq!(&src[start..start + len as usize], "var g;");

        // A statement's span is the statement, through its `;` and no further.
        let f = info.program.functions.iter().next().expect("F");
        let (_, span) = f
            .blocks
            .iter()
            .flat_map(|b| b.statements.iter())
            .find_map(|stmt| info.source_info.resolve(stmt.source_info.span_id))
            .expect("a statement with a span");
        let source_info::SpanLen::ByteLen(len) = span.len else {
            panic!("{span:?}");
        };
        let start = span.start as usize;
        assert_eq!(&src[start..start + len as usize], "a = g.deref;");
    }
}

#[cfg(test)]
mod path_grammar_tests {
    use super::*;
    use ctadl_ir::cir::path_syntax;

    fn compile(src: &str) -> Result<FlowyProgram, FlowyError> {
        compile_program_contents("test.tnt", src)
    }

    /// Every path segment flowy parses, in source order.
    fn segments_of(prog: &FlowyProgram) -> Vec<PathSegment> {
        let mut segs = Vec::new();
        for reqs in prog.requirements.summary_requires.requires.values() {
            for spec in reqs {
                segs.extend(spec.dest.fields.iter().cloned());
                segs.extend(spec.source.fields.iter().cloned());
            }
        }
        segs.sort();
        segs.dedup();
        segs
    }

    /// Anything flowy accepts, the canonical grammar also accepts and agrees on.
    ///
    /// flowy's `ident` (`[A-Za-z_][A-Za-z0-9_]*`) is a strict *subset* of the canonical symbol
    /// production and its `offset_p` is already the canonical offset, so every segment flowy
    /// produces must print and re-parse unchanged. Otherwise a path written in a `.flowy` file
    /// and the same path written in a model port would denote different things.
    #[test]
    fn flowy_segments_agree_with_the_canonical_grammar() {
        let src = r#"
def F(a, b): 1
where summaries [a.foo.bar <- b.f1.[12].f2]
{
s:
    a.foo.bar = b.f1.[12].f2;
    return a;
}
"#;
        let prog = compile(src).expect("flowy program should compile");
        let segs = segments_of(&prog);
        assert!(!segs.is_empty(), "expected segments, got none");
        assert!(
            segs.contains(&PathSegment::offset(12)),
            "flowy should parse .[12] as an offset, got {segs:?}"
        );

        for seg in &segs {
            let text = path_syntax::segment_to_string(seg);
            let back = path_syntax::parse_segment(&text).unwrap_or_else(|e| {
                panic!("flowy produced {seg:?} -> {text:?}, which failed: {e}")
            });
            assert_eq!(&back, seg, "round trip through {text:?}");
        }

        // And the whole path, not just each segment.
        let printed = path_syntax::path_to_string(&segs);
        assert_eq!(path_syntax::parse_segments(&printed).unwrap(), segs);
    }

    /// An address destination `p.[8] = e` is accepted and lowered by the S5 rewrite into the
    /// copy `p = e.[-8]`, and `p.[8] = e.[8]` into `p = e`.
    #[test]
    fn address_destination_is_rewritten() {
        let src = "def F(e): 1\n{\ns:\n    p.[8] = e;\n    q.[8] = e.[8];\n    return p;\n}\n";
        let prog = compile(src).expect("flowy accepts an address destination");
        let stmts: Vec<String> = prog
            .program_info
            .program
            .functions
            .iter()
            .flat_map(|f| f.blocks.iter().flat_map(|b| b.statements.iter()))
            .map(|s| s.kind.to_string())
            .collect();
        assert!(
            stmts
                .iter()
                .any(|s: &String| s.ends_with(" = @p0_0.[-8]") && s.starts_with("assign ")),
            "{stmts:?}"
        );
        assert!(
            stmts
                .iter()
                .any(|s: &String| s.ends_with(" = @p0_0") && s.starts_with("assign %")),
            "{stmts:?}"
        );
        prog.program_info
            .program
            .verify()
            .expect("the rewritten program verifies");
    }

    /// `.deref` and `.#value` are the segments, not fields, and `.*` is a compile error.
    #[test]
    fn deref_and_value_are_segments() {
        let src = "def F(a, b): 1\n{\ns:\n    a.deref = b;\n    c = a.#value;\n    return c;\n}\n";
        let prog = compile(src).expect("flowy accepts .deref and .#value");
        let segs: Vec<PathSegment> = prog
            .program_info
            .program
            .functions
            .iter()
            .flat_map(|f| f.blocks.iter().flat_map(|b| b.statements.iter()))
            .flat_map(|s| match &s.kind {
                StatementKind::Assign { dest, sources } => std::iter::once(dest)
                    .chain(sources.iter().filter_map(Exp::access_path))
                    .flat_map(|ap| ap.segments.iter().cloned())
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect();
        assert!(segs.contains(&PathSegment::Deref), "{segs:?}");
        assert!(segs.contains(&PathSegment::Value), "{segs:?}");
        assert!(!segs.contains(&PathSegment::field("deref")), "{segs:?}");
        let bad = "def F(a, b): 1\n{\ns:\n    a.* = b;\n    return a;\n}\n";
        assert!(compile(bad).is_err(), "`.*` is not a segment");
    }

    /// Every offset spelling flowy's `offset_p` accepts is a valid canonical offset, and both
    /// read it as the same number.
    #[test]
    fn flowy_offsets_agree_with_the_canonical_grammar() {
        for (text, expect) in [(".[0]", 0i64), (".[8]", 8), (".[255]", 255)] {
            // A store to an offset-only address must spell its dereference.
            let src = format!(
                "def F(a, b): 1\nwhere summaries [a{text}.deref <- b]\n\
                 {{\ns:\n    a{text}.deref = b;\n    return a;\n}}\n"
            );
            let prog =
                compile(&src).unwrap_or_else(|e| panic!("flowy should accept {text:?}: {e}"));
            let segs = segments_of(&prog);
            assert!(
                segs.contains(&PathSegment::offset(expect)),
                "flowy should read {text:?} as Offset({expect}), got {segs:?}"
            );
            // The canonical grammar reads the identical text the identical way.
            assert_eq!(
                path_syntax::parse_segments(text).unwrap(),
                vec![PathSegment::offset(expect)],
                "canonical reading of {text:?}"
            );
        }
    }

    /// flowy rejects the bracket forms the canonical grammar rejects, so neither can be written
    /// by accident in a `.flowy` file and mean something else in a model port.
    #[test]
    fn flowy_rejects_what_the_canonical_grammar_rejects() {
        for bad in [".[foo]", ".[]", ".[0x2a]"] {
            assert!(
                path_syntax::parse_segments(bad).is_err(),
                "{bad:?} should be canonically invalid"
            );
            let src = format!("def F(a, b): 1\n{{\ns:\n    a = b{bad};\n    return a;\n}}\n");
            assert!(compile(&src).is_err(), "flowy should also reject {bad:?}");
        }
    }

    /// `.*` is a positioned compile error, not a panic.
    #[test]
    fn star_path_is_a_compile_error_not_a_panic() {
        let err = compile("def F(a, b): 1\n{\ns:\n    a = b.*;\n    return a;\n}\n")
            .expect_err("'.*' should be rejected");
        match err {
            FlowyError::Compile { message, line, col } => {
                assert!(
                    message.contains("wildcard"),
                    "message should explain: {message}"
                );
                assert_eq!(line, 4, "should point at the offending line");
                assert!(col > 0);
            }
            other => panic!("expected a Compile error, got: {other:?}"),
        }
    }

    /// `<-*` and `</-*` state deep summaries, and `<-`/`</-` beside them stay ordinary.
    #[test]
    fn deep_summary_spec_parses() {
        let src = "def F(o): 1\nwhere summaries [return.#value <-* o, return </-* o, return </- o]\n\
                   {\ns:\n    return o;\n}\n";
        let prog = compile(src).expect("deep summary specs parse");
        let specs: Vec<(String, bool)> = prog
            .requirements
            .summary_requires
            .requires
            .values()
            .flatten()
            .map(|spec| (spec.to_string(), spec.deep))
            .collect();
        assert_eq!(
            specs,
            [
                ("  return.#value <-* @p0".to_string(), true),
                ("  ! return <-* @p0".to_string(), true),
                ("  ! return <- @p0".to_string(), false),
            ]
        );
    }

    /// The same on the store side, which reaches a different walker.
    #[test]
    fn star_path_on_a_store_is_a_compile_error() {
        let err = compile("def F(a, b): 1\n{\ns:\n    a.* = b;\n    return a;\n}\n")
            .expect_err("'.*' should be rejected");
        assert!(matches!(err, FlowyError::Compile { .. }), "got {err:?}");
    }

    /// A summary naming neither a formal nor a global, as destination or source, is a positioned
    /// compile error, not a panic.
    #[test]
    fn summary_naming_no_formal_or_global_is_a_compile_error() {
        for (src, col) in [
            ("def F(a) where summaries [b <- a] { s: return; }", 27),
            ("def F(a) where summaries [a <- b.f] { s: return; }", 32),
        ] {
            match compile(src) {
                Err(FlowyError::Compile {
                    message,
                    line,
                    col: c,
                }) => {
                    assert!(message.contains("'b'"), "{src}: {message}");
                    assert_eq!((line, c), (1, col), "{src}");
                }
                other => panic!("{src}: expected a Compile error, got: {other:?}"),
            }
        }
    }
}

#[cfg(test)]
mod endpoint_tests {
    use super::*;

    /// Each endpoint of `src`, by `(direction, label)`.
    fn endpoints(src: &str) -> HashMap<(String, String), Endpoint> {
        let prog = compile_program_contents("test.tnt", src).expect("compiles");
        prog.requirements
            .endpoint_requires
            .requires
            .into_values()
            .flatten()
            .map(|(e, _)| ((e.direction.to_string(), e.label.clone()), e))
            .collect()
    }

    /// A statement `source(x, L)` and a `sink(x, L)` are on the path written, so they can be on
    /// one vertex. On a parameter at a path, they are anchored at its argument at each call.
    /// `y = source(L)` is on the call's result, a value of its own.
    #[test]
    fn an_endpoint_is_on_the_path_written() {
        let eps = endpoints(
            "def K(p, q) {\ns:\n  x = q;\n  source(x, A);\n  sink(x, A);\n  sink(x.f, B);\n  \
             source(p.f, C);\n  sink(p.f, C);\n  y = source(D);\n  sink(y, D);\n  return;\n}\n",
        );
        let ep = |direction: &str, label: &str| &eps[&(direction.into(), label.into())];

        assert!(ep("source", "%A").on_same_vertex(ep("sink", "%A")));
        assert_eq!(ep("sink", "%B").port.base, ep("sink", "%A").port.base);
        assert_eq!(ep("sink", "%B").port.segments, [PathSegment::field("f")]);
        // `x` is a copy of `q`, so it is anchored at `q`'s argument.
        assert_eq!(ep("source", "%A").formal, Some(1));

        let on_p = ep("source", "%C");
        assert_eq!(on_p.formal, Some(0));
        assert_eq!(on_p.port.segments, [PathSegment::field("f")]);
        assert!(on_p.on_same_vertex(ep("sink", "%C")));

        assert!(!ep("source", "%D").on_same_vertex(ep("sink", "%D")));
        assert_eq!(ep("source", "%D").formal, None);
    }

    /// A statement endpoint names an access path and a taint label, and a statement `source` may
    /// not name a global's.
    #[test]
    fn a_statement_endpoint_needs_a_local_access_path() {
        for (body, want) in [
            ("source(A);", "x = source(Label)"),
            ("sink(x);", "takes an access path and a taint label"),
            (
                "source(g.f, A);",
                "on a global's access path is not supported",
            ),
        ] {
            let src = format!("var g;\ndef F() {{\ns:\n  {body}\n  return;\n}}\n");
            match compile_program_contents("test.tnt", &src) {
                Err(FlowyError::Compile { message, line, .. }) => {
                    assert!(message.contains(want), "{body}: {message}");
                    assert_eq!(line, 4, "{body}");
                }
                other => panic!("{body}: expected a Compile error, got: {other:?}"),
            }
        }
    }
}
