/*!
The reference implementation of the IR's semantics (S1–S17 of `docs/ir.md`).

This is a direct, unoptimized evaluation of the rules, written to be read beside them. It is the
oracle the IR passes are checked against (`frontends/ctadl-flowy/tests/passes.rs`) and the engines
are measured against (`ctadl-ascent/tests/integration/reference_parity.rs`). It is never run on a
real artifact: it enumerates instances of every call, and every labeled cell of every instance.

# What it computes

The least labeling closed under the rules, over the program's unfolding:

- **Paths** (S1–S3). Labels sit only at locations. An address holds none of its own; a read of
  one reads its base (`labels(p.[k]) = labels(p)`). A void path holds and propagates nothing.
- **Assignment** (S5–S9). `y.d = x.s` is a store when `d` is non-empty, else a copy. Forward,
  every suffix `t` of `x.s` carries its labels to `y.d.t`, with scope `All` for a store and
  `Fixed` for a copy. Backward, labels of scope `All` at `y.d.t` reach `x.s.t` for every
  non-empty `t` other than `#value`.
- **Values.** `y = value(p)` is the store `y.#value = p`.
- **Calls** (S10, S11). A call to a function with a body is an *instance* of it: the copies
  `p_i = a_i` into fresh formals, the body, and the copies `r_j = ret_j` back. Along `p_i = a_i`,
  the backward rule carries the suffixes the parameter's [`ParameterType`] shares: none for
  `Copied`, S8's for `SharedFields`, and every one, the empty suffix and `#value` included, for
  `Shared`. A target label
  (`ptr<f>`) at an indirect call's callee path, or at its `#value`, makes it a call of `f`, so
  instances appear as labels do. A call to a function without a body, or with no target, is
  zero assignments and is reported in [`Outcome::unresolved`].
- **Globals** (G2, G3, G5). A global is one variable shared by every instance (G2), and two
  programs' globals of one name are one variable (G3): its cells are keyed by its name, not by an
  instance. Nothing is passed for a global at a call (G5); a store to `$g.f` in any instance
  writes the shared cell, and a load in any other reads it.
- **Ports** (S17). A [`Ports::sources`] call labels its first result `r` and `r.#value` with the
  label its first argument names, scope `All`. A [`Ports::sinks`] call observes exactly its
  first argument and that argument's `#value`.

Every function is a root of the unfolding, and the observable is the union over instances.

# Summary flows

A summary (S14) is not computed: it holds the flows of the unfolding between a function's formal
and global paths and its returns, so a [`SummaryFlow`] is checked by seeding a [`Label::Formal`]
of its own at its source, scope `Fixed` as the copy into a formal gives, in the function's root
instances only. It flows into and out of callees like any label, and the flow holds when the label
reaches its destination. A global end is the global's one cell (G2): a flow through it in any
instance, in the function's calls or not, counts. Both ends are exact paths: unlike a source or a sink, neither takes in its
`#value`, which a summary names as a path of its own. [`Outcome::summary_flows`] lists the flows
that hold.

# Bounds

The unfolding is infinite in general: recursion nests instances without end, and a store into a
cycle (`p.f = p`) labels ever longer paths. Three bounds under-approximate the semantics.
[`Config::path_bound`] drops labels at paths longer than it and [`Config::depth`] drops calls
nested deeper than it; these two keep the evaluation finite. [`Config::path_set`], when set,
drops labels at paths outside it, independently of the path bound. [`Outcome::truncated`] says
which bounds were reached, so a test can tell "not derived" from "not explored".

# Input

The program must be in SSA form (S16): SSA is what makes a variable one cell. [`ssa_form`]
puts a program in it. Phi nodes are the copies of their operands.
*/
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use crate::cir::path::{self, PathClass};
use crate::cir::{
    AccessPath, BasicBlockIdx, CallEdges, CallObject, CallStyle, Exp, FunctionData, FunctionIdx,
    ParameterType, PathSegment, Program, SourceInfo, StatementKind, Symbol, TerminatorKind,
    Variable, VariableRef,
};
use crate::index::idx::Idx;

#[cfg(test)]
mod tests;

/// A label (S4, S11, S12).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Label {
    /// A taint label introduced by a source.
    Taint(Symbol),
    /// A function reference: a call target.
    Target(Symbol),
    /// A class reference from an allocation.
    Class(Symbol),
    /// A constant string.
    Str(Symbol),
    /// The seed of the [`SummaryFlow`] of this name.
    Formal(Symbol),
}

/// Whether a label may move backward along assignments (S4, S7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scope {
    /// Arrived by a copy: forward only.
    Fixed,
    /// Placed by a store or a source: also backward.
    All,
}

/// The bounds of the evaluation. See the module documentation.
#[derive(Clone, Debug)]
pub struct Config {
    /// The longest path, in segments, a label is kept at.
    pub path_bound: usize,
    /// The deepest call nesting instantiated below a root.
    pub depth: usize,
    /// When set, the only paths, each relative to its variable, a label is kept at. The empty
    /// path and `#value` are always allowed: sources place their labels there.
    pub path_set: Option<BTreeSet<Vec<PathSegment>>>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            path_bound: 6,
            depth: 5,
            path_set: None,
        }
    }
}

/// The sources and sinks (S17): the initial labeling and the observation points.
#[derive(Clone, Debug, Default)]
pub struct Ports {
    /// A direct call to one of these labels its first result with the label its first
    /// argument names (a string constant), or with the callee's name.
    pub sources: BTreeSet<Symbol>,
    /// A direct call to one of these observes its first argument.
    pub sinks: BTreeSet<Symbol>,
    /// Labels placed at a path of a function, in every instance of it.
    pub seeds: Vec<Seed>,
    /// Paths of a function observed in every instance of it.
    pub observers: Vec<Observer>,
    /// Flows between a function's formal and global paths and its return values to check.
    pub summary_flows: Vec<SummaryFlow>,
}

/// A flow of a function's summary (S14), `dst <- src`: whether a label at the path `src` reaches
/// the path `dst` in the function's root instances.
#[derive(Clone, Debug)]
pub struct SummaryFlow {
    pub function: Symbol,
    /// Names the flow in [`Outcome::summary_flows`].
    pub name: Symbol,
    /// A path rooted at a formal or a global.
    pub src: AccessPath,
    pub dst: SummaryDst,
}

/// The destination of a [`SummaryFlow`].
#[derive(Clone, Debug)]
pub enum SummaryDst {
    /// A path rooted at a formal or a global.
    Formal(AccessPath),
    /// A path of return value `j`, counting from 0.
    Return(usize, Vec<PathSegment>),
}

/// A source at an access path: `label` at `path` and `path.#value`, scope `All`.
#[derive(Clone, Debug)]
pub struct Seed {
    pub function: Symbol,
    pub path: AccessPath,
    pub label: Symbol,
}

/// A sink at an access path: it observes `path` and `path.#value`.
#[derive(Clone, Debug)]
pub struct Observer {
    pub function: Symbol,
    pub path: AccessPath,
    /// What the observation calls the sink.
    pub name: Symbol,
}

/// One observation: a taint label at a sink's port.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Observation {
    /// The function the sink is in.
    pub function: Symbol,
    /// The sink: an [`Observer::name`], or `callee(label)@span` for a [`Ports::sinks`] call,
    /// `label` its second argument when that is a string and `span` the call's source span,
    /// which, unlike its position, survives the IR passes.
    pub site: Symbol,
    /// The taint label observed.
    pub label: Symbol,
}

impl fmt::Display for Observation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {} <- {}", self.function, self.site, self.label)
    }
}

/// A bound of [`Config`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Bound {
    /// [`Config::path_bound`]: a label at a longer path was dropped.
    PathBound,
    /// [`Config::depth`]: a call nested deeper was not instantiated.
    Depth,
    /// [`Config::path_set`]: a label at a path outside it was dropped.
    PathSet,
}

impl fmt::Display for Bound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Bound::PathBound => "path bound",
            Bound::Depth => "depth",
            Bound::PathSet => "path set",
        })
    }
}

/// What [`evaluate`] found.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// The observable (S17): every taint label at every sink port, over all instances.
    pub observed: BTreeSet<Observation>,
    /// Calls that are zero assignments: no body, or no target (S10). Each is
    /// `function@block:statement: why`.
    pub unresolved: BTreeSet<String>,
    /// The bounds of [`Config`] that cut the evaluation short; empty when none did.
    pub truncated: BTreeSet<Bound>,
    /// The paths, each relative to its variable, at which the run placed any label (taint,
    /// target, class or string), the empty path included.
    pub labeled_paths: BTreeSet<Vec<PathSegment>>,
    /// The names of the [`SummaryFlow`]s that hold.
    pub summary_flows: BTreeSet<Symbol>,
}

/// Puts every function of `program` in SSA form, pruning unreachable blocks first. A function
/// already in SSA form is left as it is.
pub fn ssa_form(program: &Program) -> Program {
    let mut out = program.clone();
    for (_, f) in out.functions.iter_enumerated_mut() {
        if !f.blocks.is_empty() && !is_ssa(f) {
            crate::ssa::transform(f, true);
        }
    }
    out
}

/// Whether `f` has been through SSA conversion: some variable reference in it is versioned.
fn is_ssa(f: &FunctionData) -> bool {
    f.blocks.iter_enumerated().any(|(_, b)| {
        b.statements.iter().any(|s| {
            s.iter_dst_var().any(|v| v.version.is_some())
                || s.iter_src_var().any(|v| v.version.is_some())
        })
    })
}

/// Evaluates `program`, which must be in SSA form, to its least labeling. See the module
/// documentation.
pub fn evaluate(program: &Program, ports: &Ports, config: &Config) -> Outcome {
    evaluate_programs(&[program], ports, config)
}

/// Evaluates the programs of a project together, each in SSA form: their functions are one set
/// of roots, a call by name reaches a function of any of them (the first that has a body), and
/// a global's cells are shared by every program that declares its name (G3).
pub fn evaluate_programs(programs: &[&Program], ports: &Ports, config: &Config) -> Outcome {
    let mut eval = Eval::new(programs, ports, config);
    eval.run();
    eval.outcome.summary_flows = eval.summary_flows();
    eval.outcome.labeled_paths = eval
        .cells
        .values()
        .flat_map(|paths| paths.iter())
        .filter(|(_, labels)| !labels.is_empty())
        .map(|(path, _)| path.clone())
        .collect();
    eval.outcome
}

/// Who a variable belongs to: an instance, or every instance of every program, for a global,
/// which is its name (G2, G3).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Owner {
    Instance(usize),
    Global(crate::cir::Symbol),
    /// Return value `j` of root instance `inst`, as a caller's result receives it:
    /// `Return(inst, j)`.
    Return(usize, usize),
}

/// A variable of one instance.
type Var = (Owner, VariableRef);

/// The labels at one location.
type Labels = BTreeMap<Label, Scope>;

/// One instance of a function in the unfolding.
struct Instance {
    /// The index of the instance's program in [`Eval::programs`].
    program: usize,
    function: FunctionIdx,
    depth: usize,
    /// The instance each call site called, by site and callee.
    children: HashMap<(BasicBlockIdx, usize, usize, FunctionIdx), usize>,
}

struct Eval<'a> {
    programs: &'a [&'a Program],
    ports: &'a Ports,
    config: &'a Config,
    path_set: Option<BTreeSet<Vec<PathSegment>>>,
    by_name: HashMap<&'a str, (usize, FunctionIdx)>,
    instances: Vec<Instance>,
    cells: HashMap<Var, BTreeMap<Vec<PathSegment>, Labels>>,
    outcome: Outcome,
    changed: bool,
}

impl<'a> Eval<'a> {
    fn new(programs: &'a [&'a Program], ports: &'a Ports, config: &'a Config) -> Self {
        let bodies = || {
            programs.iter().enumerate().flat_map(|(p, program)| {
                program
                    .functions
                    .iter_enumerated()
                    .filter(|(_, f)| !f.blocks.is_empty())
                    .map(move |(i, f)| (p, i, f))
            })
        };
        let mut by_name = HashMap::new();
        for (p, i, f) in bodies() {
            by_name.entry(f.name.as_str()).or_insert((p, i));
        }
        let instances = bodies()
            .map(|(program, function, _)| Instance {
                program,
                function,
                depth: 0,
                children: HashMap::new(),
            })
            .collect();
        let path_set = config.path_set.clone().map(|mut set| {
            set.insert(vec![]);
            set.insert(vec![PathSegment::Value]);
            set
        });
        Eval {
            programs,
            ports,
            config,
            path_set,
            by_name,
            instances,
            cells: HashMap::new(),
            outcome: Outcome::default(),
            changed: false,
        }
    }

    fn run(&mut self) {
        loop {
            self.changed = false;
            let mut i = 0;
            while i < self.instances.len() {
                self.step(i);
                i += 1;
            }
            if !self.changed {
                break;
            }
        }
    }

    /// The variable `v` names in instance `inst`. A global is the one variable of its name,
    /// whatever instance or program names it (G2, G3); every other variable is the instance's.
    fn var(&self, inst: usize, v: &VariableRef) -> Var {
        match v.variable {
            Variable::Global(idx) => {
                let program = self.programs[self.instances[inst].program];
                let name = program.global_name(idx).clone();
                // The index is the program's own; the name is the identity.
                (
                    Owner::Global(name),
                    VariableRef::global(crate::cir::GlobalIdx::new(0)),
                )
            }
            _ => (Owner::Instance(inst), v.clone()),
        }
    }

    /// The variable of [`Owner::Return`]: its variable reference is a placeholder, as a global's
    /// is.
    fn return_var(inst: usize, j: usize) -> Var {
        (
            Owner::Return(inst, j),
            VariableRef::global(crate::cir::GlobalIdx::new(0)),
        )
    }

    /// The names of the [`SummaryFlow`]s whose label reaches their destination in a root
    /// instance of their function.
    fn summary_flows(&self) -> BTreeSet<Symbol> {
        let mut out = BTreeSet::new();
        for (inst, instance) in self.instances.iter().enumerate() {
            if instance.depth != 0 {
                continue;
            }
            let name = &self.function_of(inst).name;
            for flow in self
                .ports
                .summary_flows
                .iter()
                .filter(|f| &f.function == name)
            {
                let (var, p) = match &flow.dst {
                    SummaryDst::Formal(ap) => (self.var(inst, &ap.base), &ap.segments[..]),
                    SummaryDst::Return(j, p) => (Self::return_var(inst, *j), &p[..]),
                };
                if self
                    .read(&var, p)
                    .contains_key(&Label::Formal(flow.name.clone()))
                {
                    out.insert(flow.name.clone());
                }
            }
        }
        out
    }

    /// The function of instance `inst`.
    fn function_of(&self, inst: usize) -> &'a FunctionData {
        let Instance {
            program, function, ..
        } = self.instances[inst];
        &self.programs[program][function]
    }

    /// Adds `labels` at `var.p`, which must be a location within the path bound and the path
    /// set, each with at least `scope`.
    fn add<'l>(
        &mut self,
        var: &Var,
        p: &[PathSegment],
        labels: impl IntoIterator<Item = (&'l Label, Scope)>,
    ) {
        if path::classify(p) != PathClass::Location {
            return;
        }
        if p.len() > self.config.path_bound {
            self.outcome.truncated.insert(Bound::PathBound);
            return;
        }
        if let Some(set) = &self.path_set
            && !set.contains(p)
        {
            self.outcome.truncated.insert(Bound::PathSet);
            return;
        }
        let cell = self
            .cells
            .entry(var.clone())
            .or_default()
            .entry(p.to_vec())
            .or_default();
        for (label, scope) in labels {
            match cell.get_mut(label) {
                Some(s) if *s >= scope => {}
                Some(s) => {
                    *s = scope;
                    self.changed = true;
                }
                None => {
                    cell.insert(label.clone(), scope);
                    self.changed = true;
                }
            }
        }
    }

    /// The labels at `var.p` for a read: an address reads its base (S3).
    fn read(&self, var: &Var, p: &[PathSegment]) -> Labels {
        let p = path::location_of(p);
        self.cells
            .get(var)
            .and_then(|cells| cells.get(p))
            .cloned()
            .unwrap_or_default()
    }

    /// The assignment `dst.d = src.s` (S5–S8). `store` gives forward labels scope `All`. The
    /// suffixes that move backward are those a parameter of type `back` shares (S10); S8's are
    /// `SharedFields`'.
    fn assign(
        &mut self,
        dst: &Var,
        d: &[PathSegment],
        src: &Var,
        s: &[PathSegment],
        store: bool,
        back: ParameterType,
    ) {
        if path::classify(d) == PathClass::Void || path::classify(s) == PathClass::Void {
            return;
        }
        let fwd_scope = if store { Scope::All } else { Scope::Fixed };
        // Forward (S6): every suffix `t` with `src.s.t` a labeled location.
        let src_cells: Vec<(Vec<PathSegment>, Labels)> = self
            .cells
            .get(src)
            .map(|c| c.iter().map(|(p, l)| (p.clone(), l.clone())).collect())
            .unwrap_or_default();
        for (p, labels) in &src_cells {
            let mut targets = Vec::new();
            if let Some(t) = path::strip_prefix(p, s) {
                targets.push(path::concat(d, &t));
                // `s` ends in `#value`, so it absorbs `t = #value` too.
                if t.is_empty() && s.last() == Some(&PathSegment::Value) {
                    targets.push(path::concat(d, &[PathSegment::Value]));
                }
            }
            // The empty suffix of an address reads its base (S3).
            if path::classify(s) == PathClass::Address && path::location_of(s) == p.as_slice() {
                targets.push(d.to_vec());
            }
            for target in targets {
                self.add(dst, &target, labels.keys().map(|l| (l, fwd_scope)));
            }
        }
        // Backward (S8): labels of scope `All` at `dst.d.t`, for each `t` that `back` shares.
        let dst_cells: Vec<(Vec<PathSegment>, Vec<Label>)> = self
            .cells
            .get(dst)
            .map(|c| {
                c.iter()
                    .map(|(p, l)| {
                        let all = l
                            .iter()
                            .filter(|(_, s)| **s == Scope::All)
                            .map(|(l, _)| l.clone())
                            .collect();
                        (p.clone(), all)
                    })
                    .filter(|(_, l): &(_, Vec<Label>)| !l.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        for (q, labels) in &dst_cells {
            let Some(t) = path::strip_prefix(q, d) else {
                continue;
            };
            let shared = match back {
                ParameterType::Copied => false,
                ParameterType::SharedFields => !t.is_empty() && t != [PathSegment::Value],
                ParameterType::Shared => true,
            };
            if !shared {
                continue;
            }
            let target = path::concat(s, &t);
            self.add(src, &target, labels.iter().map(|l| (l, Scope::All)));
        }
    }

    /// `dst.d = e`, with `e` read in instance `src_inst`; `back` as for [`Self::assign`].
    fn assign_exp(
        &mut self,
        dst: &Var,
        d: &[PathSegment],
        src_inst: usize,
        e: &Exp,
        back: ParameterType,
    ) {
        let store = !d.is_empty();
        let scope = if store { Scope::All } else { Scope::Fixed };
        match e {
            Exp::Path(ap) => self.assign(
                dst,
                d,
                &self.var(src_inst, &ap.base),
                &ap.segments,
                store,
                back,
            ),
            // `y = value(p)` is the store `y.#value = p`.
            Exp::Value(ap) => {
                let d = path::concat(d, &[PathSegment::Value]);
                self.assign(
                    dst,
                    &d,
                    &self.var(src_inst, &ap.base),
                    &ap.segments,
                    true,
                    back,
                )
            }
            Exp::ObjectRef(obj) => {
                let label = match obj {
                    CallObject::FunctionPtr(f) => {
                        Label::Target(Symbol::from(f.to_string().as_str()))
                    }
                    other => Label::Class(Symbol::from(other.to_string().as_str())),
                };
                self.add(dst, d, [(&label, scope)]);
            }
            Exp::Str(s) => {
                let label = Label::Str(s.clone());
                self.add(dst, d, [(&label, scope)]);
            }
            Exp::Int(_) | Exp::Bytes(_) => {}
        }
    }

    fn step(&mut self, inst: usize) {
        let f = self.function_of(inst);
        let ports = self.ports;
        for seed in ports.seeds.iter().filter(|s| s.function == f.name) {
            let var = self.var(inst, &seed.path.base);
            let label = Label::Taint(seed.label.clone());
            let value = path::concat(&seed.path.segments, &[PathSegment::Value]);
            self.add(&var, &seed.path.segments, [(&label, Scope::All)]);
            self.add(&var, &value, [(&label, Scope::All)]);
        }
        for obs in ports.observers.iter().filter(|o| o.function == f.name) {
            self.observe(inst, &obs.path, obs.name.clone());
        }
        let flows: Vec<&SummaryFlow> = ports
            .summary_flows
            .iter()
            .filter(|flow| flow.function == f.name)
            .collect();
        if self.instances[inst].depth == 0 && !flows.is_empty() {
            for flow in &flows {
                let var = self.var(inst, &flow.src.base);
                let label = Label::Formal(flow.name.clone());
                self.add(&var, &flow.src.segments, [(&label, Scope::Fixed)]);
            }
            let returns: BTreeSet<usize> = flows
                .iter()
                .filter_map(|flow| match flow.dst {
                    SummaryDst::Return(j, _) => Some(j),
                    SummaryDst::Formal(_) => None,
                })
                .collect();
            for j in returns {
                let dst = Self::return_var(inst, j);
                for (_, b) in f.blocks.iter_enumerated() {
                    if let Some(TerminatorKind::Return { args }) =
                        b.terminator_opt().map(|t| &t.kind)
                        && let Some(e) = args.get(j)
                    {
                        self.assign_exp(&dst, &[], inst, e, ParameterType::SharedFields);
                    }
                }
            }
        }
        for (bb, block) in f.blocks.iter_enumerated() {
            for (i, stmt) in block.statements.iter().enumerate() {
                match &stmt.kind {
                    StatementKind::Assign { dest, sources } => {
                        let dst = self.var(inst, &dest.base);
                        // SSA's entry binding `p@0 = p` continues the copy into the formal, so
                        // it shares what the parameter's type shares.
                        let back = match dest.base.variable {
                            Variable::Param(idx)
                                if dest.base.version == Some(0) && dest.segments.is_empty() =>
                            {
                                f.params[idx]
                            }
                            _ => ParameterType::SharedFields,
                        };
                        for e in sources {
                            self.assign_exp(&dst, &dest.segments, inst, e, back);
                        }
                    }
                    StatementKind::Phi { dest, operands } => {
                        let dst = self.var(inst, dest);
                        for (_, op) in operands {
                            let src = self.var(inst, op);
                            self.assign(&dst, &[], &src, &[], false, ParameterType::SharedFields);
                        }
                    }
                    StatementKind::CallAssign { style, rets, args } => {
                        self.call(inst, bb, i, stmt.source_info, style, rets, args);
                    }
                    StatementKind::Nop => {}
                }
            }
        }
    }

    /// Where an unresolved call is, for [`Outcome::unresolved`].
    fn site(&self, inst: usize, bb: BasicBlockIdx, i: usize) -> String {
        let f = self.function_of(inst);
        format!("{}@{}:{}", f.name, bb.index(), i)
    }

    #[allow(clippy::too_many_arguments)]
    fn call(
        &mut self,
        inst: usize,
        bb: BasicBlockIdx,
        i: usize,
        span: SourceInfo,
        style: &CallStyle,
        rets: &[VariableRef],
        args: &[Exp],
    ) {
        let targets: Vec<Symbol> = match style {
            CallStyle::DirectCall {
                call_edges: CallEdges::Explicit(names),
            } => names.iter().map(|n| Symbol::from(n.as_str())).collect(),
            CallStyle::FuncPtrCall { callee, .. } => {
                // The target labels at the callee path and at its value (S11).
                let var = self.var(inst, &callee.base);
                let value = path::concat(&callee.segments, &[PathSegment::Value]);
                let mut names: BTreeSet<Symbol> = BTreeSet::new();
                for p in [&callee.segments[..], &value[..]] {
                    for label in self.read(&var, p).into_keys() {
                        if let Label::Target(f) = label {
                            names.insert(f);
                        }
                    }
                }
                if names.is_empty() {
                    let site = self.site(inst, bb, i);
                    self.outcome
                        .unresolved
                        .insert(format!("{site}: no target for {callee}"));
                }
                names.into_iter().collect()
            }
            other => {
                // Virtual calls resolve through a class hierarchy this evaluator does not
                // take; they are pinned by the engines' own tests.
                let site = self.site(inst, bb, i);
                self.outcome
                    .unresolved
                    .insert(format!("{site}: unsupported call style {other}"));
                Vec::new()
            }
        };
        for name in targets {
            if self.ports.sources.contains(&name) {
                self.source(inst, &name, rets, args);
            } else if self.ports.sinks.contains(&name) {
                self.sink(inst, span, &name, args);
            } else if let Some(&callee) = self.by_name.get(&*name) {
                self.instantiate(inst, bb, i, callee, rets, args);
            } else {
                let site = self.site(inst, bb, i);
                self.outcome
                    .unresolved
                    .insert(format!("{site}: no body for {name}"));
            }
        }
    }

    fn source(&mut self, inst: usize, name: &str, rets: &[VariableRef], args: &[Exp]) {
        let Some(r) = rets.first() else {
            return;
        };
        let label = match args.first() {
            Some(Exp::Str(s)) => Label::Taint(s.clone()),
            _ => Label::Taint(Symbol::from(name)),
        };
        let var = self.var(inst, r);
        self.add(&var, &[], [(&label, Scope::All)]);
        self.add(&var, &[PathSegment::Value], [(&label, Scope::All)]);
    }

    fn sink(&mut self, inst: usize, span: SourceInfo, name: &str, args: &[Exp]) {
        let Some(ap) = args.first().and_then(Exp::access_path) else {
            return;
        };
        let port_label = match args.get(1) {
            Some(Exp::Str(s)) => s.to_string(),
            _ => "_".to_string(),
        };
        let site = Symbol::from(format!("{name}({port_label})@{span}").as_str());
        self.observe(inst, ap, site);
    }

    /// Records every taint label at `ap` and `ap.#value` in `inst` as observed at `site`.
    fn observe(&mut self, inst: usize, ap: &AccessPath, site: Symbol) {
        let var = self.var(inst, &ap.base);
        let value = path::concat(&ap.segments, &[PathSegment::Value]);
        let mut labels = self.read(&var, &ap.segments);
        labels.extend(self.read(&var, &value));
        let function = Symbol::from(self.function_of(inst).name.as_str());
        for label in labels.into_keys() {
            if let Label::Taint(label) = label {
                let obs = Observation {
                    function: function.clone(),
                    site: site.clone(),
                    label,
                };
                if self.outcome.observed.insert(obs) {
                    self.changed = true;
                }
            }
        }
    }

    /// The call of `callee` at `(bb, i)` in `inst`: the copies into its formals, its body as a
    /// child instance, and the copies of its returns (S10).
    fn instantiate(
        &mut self,
        inst: usize,
        bb: BasicBlockIdx,
        i: usize,
        (callee_program, callee): (usize, FunctionIdx),
        rets: &[VariableRef],
        args: &[Exp],
    ) {
        let key = (bb, i, callee_program, callee);
        let child = match self.instances[inst].children.get(&key) {
            Some(&c) => c,
            None => {
                let depth = self.instances[inst].depth + 1;
                if depth > self.config.depth {
                    self.outcome.truncated.insert(Bound::Depth);
                    return;
                }
                self.instances.push(Instance {
                    program: callee_program,
                    function: callee,
                    depth,
                    children: HashMap::new(),
                });
                let c = self.instances.len() - 1;
                self.instances[inst].children.insert(key, c);
                self.changed = true;
                c
            }
        };
        let f = &self.programs[callee_program][callee];
        // `p_i = a_i`. Nothing is passed for a global (G5).
        for ((idx, &ty), arg) in f.params.iter_enumerated().zip(args) {
            let formal = VariableRef::new_parameter(idx);
            self.assign_exp(&self.var(child, &formal), &[], inst, arg, ty);
        }
        // `r_j = ret_j`, for every return.
        let returns: Vec<Vec<Exp>> = f
            .blocks
            .iter_enumerated()
            .filter_map(|(_, b)| match &b.terminator_opt()?.kind {
                TerminatorKind::Return { args } => Some(args.iter().cloned().collect()),
                _ => None,
            })
            .collect();
        for ret in returns {
            for (r, e) in rets.iter().zip(ret.iter()) {
                let dst = self.var(inst, r);
                self.assign_exp(&dst, &[], child, e, ParameterType::SharedFields);
            }
        }
    }
}
