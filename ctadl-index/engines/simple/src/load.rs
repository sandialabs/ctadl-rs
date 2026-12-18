//! The loader: ctadl's index facts into the analysis's program.
//!
//! Each fact relation becomes the program relation it encodes:
//!
//! - `call` is `direct_call`: codegen already resolved it (direct calls, dispatch models, CHA
//!   under its threshold), so there is no class hierarchy step here.
//! - `callee_info` is a critical call: a `virtual_call` with its receiver on [`RECV_SLOT`], or,
//!   under the function-pointer key, an `indirect_call` with its callee on [`CALLEE_SLOT`]. A
//!   receiver that is already the call's first `actual_param` is not added again. A
//!   site with `callee_info` loses its `call` rows to the CHA targets of its key (Lua under the
//!   mixed strategy emits both), so the analysis alone decides among them. Any other `call` row
//!   there, such as one to a dispatch model's synthetic function, stays a direct call.
//! - `actual_param` is `actual_arg`, or `bind_ret` for a negative (result) index; `formal_param`
//!   is `formal` and `formal_type`, or `ret` for a negative index.
//! - `assign` is itself. No destination is an address.
//! - `call_target_assign` is an `alloc` of its tag, which is also the tag's type, and
//!   `const_str_assign` is a `const_assign`. Neither has a destination path and both name a
//!   local, so one into a path or a global stores a temporary: `t = new C; y.d = t`.
//! - `callee_resolvents` is `lookup`, minus targets with no body.
//! - `intent_send` is an `intent_send` at its bridge statement, with the send's intent actual
//!   on [`INTENT_SLOT`]; `intent_component` and `intent_filter` are themselves.
//!
//! Every statement gets one `in_proc` row, naming the function whose facts hold it.

use std::collections::{HashMap, HashSet};

use ctadl_index::facts::schema::globals;
use ctadl_index::facts::{
    CallDispatchKey, FlowVariable, FlowVertex, FormalIndex, FunctionId, InsnId, InsnSiteId, Path,
    Str,
};
use ctadl_index::index_engine::{FunctionSummary, GlobalFlow, IndexFacts, unpack_site};

use crate::access_path::{Cx, PathKind, Show, path_kind};
use crate::ir::{
    CALLEE_SLOT, GLOBAL_FRAME, INTENT_SLOT, Line, Program, RECV_SLOT, Root, Stmt, Var,
};
use crate::names;

/// The facts the run needs after loading, which no relation of [`Program`] holds.
#[derive(Debug, Default)]
pub struct Rest {
    /// The models' summaries.
    pub summary: Vec<FunctionSummary>,
    /// The models' deep summaries.
    pub deep_summary: Vec<FunctionSummary>,
    /// The functions with no body ctadl can see.
    pub external_function: Vec<(FunctionId,)>,
    /// The project's globals.
    pub globals: Vec<globals::Record>,
    /// The flows between global paths a `--summary` project brings.
    pub global_flow: Vec<GlobalFlow>,
}

/// The program `facts` encode, and the facts the run needs beside it. `call` is `facts.call`
/// unpacked into `(caller, insn, callee)`, as the engine receives it.
///
/// Takes the facts by value, so that each row moves into the program rather than being copied.
///
/// # Panics
///
/// If an `assign` destination is an address, which ctadl's verifier rules out.
pub fn load(facts: IndexFacts, call: Vec<(FunctionId, InsnId, FunctionId)>) -> (Program, Rest) {
    let IndexFacts {
        formal_param,
        actual_param,
        call: _,
        assign,
        call_target_assign,
        const_str_assign,
        android_call_site: _,
        callee_info,
        callee_resolvents,
        summary,
        deep_summary,
        paths: _,
        intent_send,
        intent_filter,
        intent_component,
        external_function,
        globals,
        global_flow,
    } = facts;
    let mut l = Loader::default();

    // A function has a body if it has a `formal_param` row, unless it is external with no
    // model summary.
    let external: HashSet<FunctionId> = external_function.iter().map(|(f,)| *f).collect();
    let summarized: HashSet<FunctionId> = summary.iter().map(|r| r.0).collect();
    let mut with_body: HashSet<FunctionId> = HashSet::new();
    for (f, v, t) in formal_param {
        if with_body.insert(f) && (!external.contains(&f) || summarized.contains(&f)) {
            l.p.procedure.push((f,));
        }
        let i = *v.as_formal().expect("a formal_param variable is a formal");
        if i >= 0 {
            l.p.formal.push((f, i, v));
            l.p.formal_type.push((f, i, t));
        } else {
            l.p.ret.push((f, -i - 1, v));
        }
    }
    with_body.retain(|f| !external.contains(f) || summarized.contains(f));
    // Every CHA target of a key, bodiless or not: the `call` rows codegen emits for a site.
    let cha_target: HashSet<(CallDispatchKey, FunctionId)> =
        callee_resolvents.iter().map(|(_, k, f)| (*k, *f)).collect();
    l.p.lookup = callee_resolvents;
    l.p.lookup.retain(|(_, _, f)| with_body.contains(f));
    drop(with_body);

    // The keys of each site with `callee_info`.
    let mut critical: HashMap<InsnId, Vec<CallDispatchKey>> = HashMap::new();
    // Each virtual call's receiver, added as its call's first actual unless it already is one
    // (a dex receiver is).
    let mut receivers: Vec<(Stmt, Var, Path)> = Vec::new();
    for (site, FlowVertex(v, p), k) in callee_info {
        let s = l.stmt(&site);
        critical.entry(s).or_default().push(k);
        if k == CallDispatchKey::c() {
            l.p.indirect_call.push((s, v));
            l.p.actual_arg.push((s, CALLEE_SLOT, v, p));
        } else {
            l.p.virtual_call.push((s, v, k));
            receivers.push((s, v, p));
        }
    }
    for (f, s, callee) in call {
        let decided_by_the_analysis = critical
            .get(&s)
            .is_some_and(|keys| keys.iter().any(|k| cha_target.contains(&(*k, callee))));
        if !decided_by_the_analysis {
            l.in_proc(f, s);
            l.p.direct_call.push((s, callee));
        }
    }
    drop(critical);
    drop(cha_target);

    // The send's intent is one of its call's actuals.
    let mut intent: HashMap<(InsnId, FormalIndex), Option<FlowVertex>> = intent_send
        .iter()
        .map(|(_, _, insn, arg, _)| ((*insn, *arg), None))
        .collect();
    let mut unpassed: HashSet<(Stmt, Var, Path)> = receivers.iter().copied().collect();
    for (site, i, vertex) in actual_param {
        let s = l.stmt(&site);
        if let Some(slot) = intent.get_mut(&(s, i)) {
            *slot = Some(vertex);
        }
        let FlowVertex(v, p) = vertex;
        if *i >= 0 {
            if *i == RECV_SLOT {
                unpassed.remove(&(s, v, p));
            }
            l.p.actual_arg.push((s, *i, v, p));
        } else {
            assert!(
                p.is_empty(),
                "{}: the result {} is bound at the path {}",
                l.show_stmt(s),
                -*i - 1,
                p.show(l.cx())
            );
            l.p.bind_ret.push((s, -*i - 1, v));
        }
    }
    for r in receivers {
        if unpassed.contains(&r) {
            l.p.actual_arg.push((r.0, RECV_SLOT, r.1, r.2));
        }
    }
    drop(unpassed);
    for (f, bridge, insn, arg, kind) in intent_send {
        l.in_proc(f, bridge);
        l.p.intent_send.push((bridge, kind));
        match intent[&(insn, arg)] {
            Some(FlowVertex(v, p)) => l.p.actual_arg.push((bridge, INTENT_SLOT, v, p)),
            None => log::warn!(
                "{}: the intent send has no actual at {}",
                l.show_stmt(bridge),
                *arg
            ),
        }
    }
    drop(intent);
    l.p.intent_component = intent_component;
    l.p.intent_filter = intent_filter;

    l.p.assign.reserve(assign.len());
    for (site, FlowVertex(y, d), FlowVertex(x, src)) in assign {
        let s = l.stmt(&site);
        assert!(
            path_kind(d) != PathKind::Address,
            "{}: the assign destination {}{} is an address",
            l.show_stmt(s),
            y.show(l.cx()),
            d.show(l.cx())
        );
        l.p.assign.push((s, y, d, x, src));
    }

    let mut tags = HashSet::new();
    for (site, FlowVertex(v, p), t) in call_target_assign {
        let s = l.stmt(&site);
        let v = l.local_at(s, v, p);
        l.p.alloc.push((s, v, t));
        if tags.insert(t) {
            l.p.alloc_type.push((t, t));
        }
    }
    drop(tags);
    for (site, FlowVertex(v, p), c) in const_str_assign {
        let s = l.stmt(&site);
        let v = l.local_at(s, v, p);
        l.p.const_assign.push((s, v, c));
    }

    let rest = Rest {
        summary,
        deep_summary,
        external_function,
        globals,
        global_flow,
    };
    (l.p, rest)
}

/// The program as it is built, and the statements it has placed.
#[derive(Default)]
struct Loader {
    p: Program,
    /// The statements with an `in_proc` row.
    placed: HashSet<Stmt>,
    /// The next line of each function.
    lines: HashMap<FunctionId, Line>,
    /// The temporaries made at each statement.
    temps: HashMap<Stmt, usize>,
}

impl Loader {
    /// The statement at `site`, placed in its function.
    fn stmt(&mut self, site: &ctadl_index::facts::PackedInsnSiteId) -> Stmt {
        let InsnSiteId { func_id, insn_id } = unpack_site(site);
        self.in_proc(func_id, insn_id);
        insn_id
    }

    /// Gives `s` its `in_proc` row in `f`, the next line of `f`, unless it has one.
    fn in_proc(&mut self, f: FunctionId, s: Stmt) {
        if self.placed.insert(s) {
            let n = self.lines.entry(f).or_default();
            self.p.in_proc.push((s, f, *n));
            *n += 1;
        }
    }

    /// The local an allocation or a constant at statement `s` goes into, to reach `v.p`: `v`
    /// itself when it is a local and `p` is empty, otherwise a new temporary that `s` stores
    /// into `v.p`.
    fn local_at(&mut self, s: Stmt, v: Var, p: Path) -> Var {
        if p.is_empty() && !v.is_global() {
            return v;
        }
        let n = self.temps.entry(s).or_default();
        let t = FlowVariable::local(Str::from(format!("<tmp:{}:{n}>", s.id)));
        *n += 1;
        let empty = Path::empty();
        assert!(
            path_kind(p) != PathKind::Address,
            "{}: the destination {}{} is an address",
            self.show_stmt(s),
            v.show(self.cx()),
            p.show(self.cx())
        );
        self.p.assign.push((s, v as Root, p, t, empty));
        t
    }

    fn cx(&self) -> Cx<'static> {
        names::cx(GLOBAL_FRAME)
    }

    fn show_stmt(&self, s: Stmt) -> String {
        names::names().statement_name(s).into_owned()
    }
}
