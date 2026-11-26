/*! The steps inside native code that a summarized call on a path hides.

A path crosses a call by one of two means: a call edge into the callee's body and a return edge
out of it, or one edge that is the callee's summary applied at the call site. The search takes
the summary when it is shorter, which it always is, so a path from Java through a JNI method
into the native library and back shows nothing of the library: its code flow names the Java
call and nothing below it.

After the path is chosen, [`NativeSteps::expand_path`] looks again at each step that crosses a
call on a summary edge, when the callee leads into native code. It searches the callee's body
for a flow from the formal the tainted actual binds to the vertex the summary edge reached,
using the body's own edges and the summaries of the calls inside it, never a call or a return
edge, and reports the call-argument vertices that flow passes. A call inside the body that is
itself crossed by a summary into native code is expanded the same way, in place. Nothing here
changes a path, which paths are found, or what is reached: the result only adds steps to a code
flow.
*/

use std::hash::BuildHasherDefault;
use std::rc::Rc;

use rustc_hash::FxHasher;

use ctadl_ir::graph::{LazyAnnotation, LazySuccessors, Visit, find_annotated_paths_from_set};

use super::search::{ObjectScope, TaintNode, TaintSearchGraph, TaintVertex};
use crate::facts::{
    CallArgId, FlowEdge, FlowVariable, FunctionId, GLOBAL_FRAME, InsnSiteId, PackedInsnSiteId,
    TaintLevel,
};

type HashMap<K, V> = hashbrown::HashMap<K, V, BuildHasherDefault<FxHasher>>;
type HashSet<T> = hashbrown::HashSet<T, BuildHasherDefault<FxHasher>>;

/// The call site an edge `from -> to` stands for when it is a callee's summary applied there:
/// both ends are actuals of one call, or one end is an actual and the other a global (a global is
/// its own vertex at every call). `None` for a call or return edge, and for any other edge.
fn summary_site(edge: &FlowEdge, from: &TaintVertex, to: &TaintVertex) -> Option<InsnSiteId> {
    if !matches!(edge, FlowEdge::Intra | FlowEdge::Global) {
        return None;
    }
    let actual = |v: &TaintVertex| {
        v.1.as_call_arg()
            .and_then(|c| CallArgId::try_from(c).ok())
            .map(|c| InsnSiteId::new(v.0, c.insn_id))
    };
    match (actual(from), actual(to)) {
        (Some(a), Some(b)) if a == b => Some(a),
        (Some(a), None) if to.1.is_global() => Some(a),
        (None, Some(b)) if from.1.is_global() => Some(b),
        _ => None,
    }
}

/// Where an end of a summary edge at a call is in the callee: an actual is the formal it binds,
/// at the same path; a global is itself.
fn in_callee(callee: FunctionId, v: &TaintVertex) -> TaintVertex {
    match v.1.as_call_arg().and_then(|c| CallArgId::try_from(c).ok()) {
        Some(c) => (callee, FlowVariable::formal_index(c.formal()), v.2),
        None => *v,
    }
}

/// The search graph cut down to one function's body: its own edges and the global frame's,
/// without call or return edges.
struct Body<'g> {
    graph: &'g TaintSearchGraph,
    func: FunctionId,
}

impl LazySuccessors for Body<'_> {
    type Node = TaintNode;
    type Label = FlowEdge;

    fn labeled_successors(&self, node: &TaintNode) -> Vec<(TaintNode, FlowEdge)> {
        let mut out = self.graph.labeled_successors(node);
        out.retain(|(n, e)| {
            matches!(e, FlowEdge::Intra | FlowEdge::Global)
                && (n.0 == self.func || n.0 == GLOBAL_FRAME)
        });
        out
    }
}

/// A body search carries no call/return state: it never takes a call or a return edge.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct NoCalls;

impl<'g> LazyAnnotation<Body<'g>> for NoCalls {
    fn start() -> Self {
        NoCalls
    }

    fn expand(&self, _: &Body<'g>, _: &TaintNode, _: &FlowEdge, _: &TaintNode) -> Option<Self> {
        Some(NoCalls)
    }
}

/// Expands the summarized calls of paths into the native code below them; see the module docs.
/// Each summary edge is expanded once, however many paths cross it.
pub(crate) struct NativeSteps<'g> {
    graph: &'g TaintSearchGraph,
    /// The functions of the native code.
    native: HashSet<FunctionId>,
    /// The native functions and every function that calls one, directly or through others.
    reaches_native: HashSet<FunctionId>,
    /// The steps of each summary edge already expanded. An edge being expanded maps to no
    /// steps, so a recursive call does not expand itself again.
    done: HashMap<(TaintVertex, TaintVertex), Rc<[TaintVertex]>>,
}

impl<'g> NativeSteps<'g> {
    pub(crate) fn new(graph: &'g TaintSearchGraph, native: &[(FunctionId,)]) -> Self {
        let native: HashSet<FunctionId> = native.iter().map(|(f,)| *f).collect();
        let mut reaches_native = native.clone();
        let mut work: Vec<FunctionId> = native.iter().copied().collect();
        while let Some(f) = work.pop() {
            for site in graph.callers_by_callee.get(&f).into_iter().flatten() {
                let caller = InsnSiteId::try_from(site).unwrap().func_id;
                if reaches_native.insert(caller) {
                    work.push(caller);
                }
            }
        }
        NativeSteps {
            graph,
            native,
            reaches_native,
            done: HashMap::default(),
        }
    }

    /// For a path from `start` through `steps`, each `(edge, vertex)` the edge taken and the vertex
    /// it reaches: the call-argument vertices inside native code that each step hides, keyed by
    /// the step's position. A step is expanded when it crosses a call, outside native code, on a
    /// summary edge into a callee that leads into native code, and a flow through the callee's
    /// body is found that passes a call in native code. Positions are increasing; a step with
    /// nothing to add is left out.
    pub(crate) fn expand_path(
        &mut self,
        start: TaintVertex,
        steps: &[(FlowEdge, TaintVertex)],
    ) -> Vec<(usize, Vec<TaintVertex>)> {
        let mut out = Vec::new();
        if self.native.is_empty() {
            return out;
        }
        let mut prev = start;
        for (i, (edge, v)) in steps.iter().enumerate() {
            if let Some(site) = summary_site(edge, &prev, v)
                && !self.native.contains(&site.func_id)
            {
                let body = self.expand_edge(site, prev, *v);
                if body.iter().any(|b| self.native.contains(&b.0)) {
                    out.push((i, body.to_vec()));
                }
            }
            prev = *v;
        }
        out
    }

    /// The call-argument vertices of a flow through the body of a callee at `site` that leads into
    /// native code, from where `from` binds to where `to` binds; empty when there is none.
    fn expand_edge(
        &mut self,
        site: InsnSiteId,
        from: TaintVertex,
        to: TaintVertex,
    ) -> Rc<[TaintVertex]> {
        if let Some(done) = self.done.get(&(from, to)) {
            return done.clone();
        }
        self.done.insert((from, to), Rc::from([]));
        let packed = PackedInsnSiteId::try_from(site).unwrap();
        let callees: Vec<FunctionId> = self
            .graph
            .callee_by_site
            .get(&packed)
            .into_iter()
            .flatten()
            .copied()
            .filter(|c| self.reaches_native.contains(c))
            .collect();
        let mut steps: Vec<TaintVertex> = Vec::new();
        for callee in callees {
            let (entry, exit) = (in_callee(callee, &from), in_callee(callee, &to));
            if entry.1.as_formal().is_some()
                && !self.graph.formal_ty.contains_key(&(callee, entry.1))
            {
                continue;
            }
            if let Some(flow) = self.body_flow(callee, entry, exit) {
                steps = self.steps_of(callee, &flow);
                break;
            }
        }
        let steps: Rc<[TaintVertex]> = Rc::from(steps);
        self.done.insert((from, to), steps.clone());
        steps
    }

    /// A shortest flow from `entry` to `exit` through `func`'s body, as the edges taken and the
    /// vertices they reach, from a plain taint or else a saturating one.
    fn body_flow(
        &self,
        func: FunctionId,
        entry: TaintVertex,
        exit: TaintVertex,
    ) -> Option<Vec<(FlowEdge, TaintVertex)>> {
        let body = Body {
            graph: self.graph,
            func,
        };
        for level in [TaintLevel::Plain, TaintLevel::Saturating] {
            let start: TaintNode = (entry.0, entry.1, entry.2, level, ObjectScope::All);
            let search = find_annotated_paths_from_set(&body, [start], |n, _: &NoCalls| {
                let hit = (n.0, n.1, n.2) == exit;
                Visit {
                    target: hit,
                    stop: hit,
                }
            });
            if let Some(&t) = search.targets.first() {
                let flow = search.path_to(t)[1..]
                    .iter()
                    .map(|&i| {
                        let st = &search.states[i as usize];
                        (st.edge.unwrap(), (st.node.0, st.node.1, st.node.2))
                    })
                    .collect();
                return Some(flow);
            }
        }
        None
    }

    /// The call-argument vertices a flow through `func`'s body passes, with the steps of each
    /// summarized call in it that leads into native code spliced in after the actual it enters by.
    fn steps_of(&mut self, func: FunctionId, flow: &[(FlowEdge, TaintVertex)]) -> Vec<TaintVertex> {
        let mut out = Vec::new();
        let mut prev: Option<TaintVertex> = None;
        for (edge, v) in flow {
            if let Some(p) = prev
                && let Some(site) = summary_site(edge, &p, v)
                && site.func_id == func
            {
                out.extend(self.expand_edge(site, p, *v).iter().copied());
            }
            if v.0 == func && v.1.as_call_arg().is_some() {
                out.push(*v);
            }
            prev = Some(*v);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{FormalIndex, FormalType, GlobalId, InsnId, Path, QueryEndpoint};
    use crate::query_engine::QueryFacts;
    use crate::query_engine::search::tests::{sink, source};

    fn actual(insn: u64, n: i16) -> FlowVariable {
        FlowVariable::call_actual(InsnId::new(insn), FormalIndex::new(n))
    }

    fn formal(n: i16) -> FlowVariable {
        FlowVariable::formal_index(FormalIndex::new(n))
    }

    fn site(f: u32, insn: u64) -> PackedInsnSiteId {
        PackedInsnSiteId::try_from_parts(FunctionId::new(f), InsnId::new(insn)).unwrap()
    }

    fn v(f: u32, var: FlowVariable) -> TaintVertex {
        (FunctionId::new(f), var, Path::empty())
    }

    /// A Java caller (function 0) calls a JNI method (function 1, `wrap`) at insn 10 and passes
    /// its argument 0; `wrap` passes it on to a native function (function 2, `impl`) at insn 20
    /// as argument 2; `impl` calls `keep` (function 3, native) at insn 30 and returns what `keep`
    /// returns. Each call is crossed by its callee's summary, argument to return, as the index
    /// applies it. The caller's path is `call-arg(10, 0) -> call-arg(10, -1)` on that summary.
    fn jni_facts() -> QueryFacts {
        let f = FunctionId::new;
        let mut formal_param = vec![];
        for (func, n) in [(1, 0), (1, -1), (2, 2), (2, -1), (3, 0), (3, -1)] {
            formal_param.push((f(func), formal(n), FormalType::Shared));
        }
        let e = Path::empty;
        let assign = vec![
            // The applied summaries: `call-arg(i, -1) = call-arg(i, n)`.
            (f(0), actual(10, -1), e(), actual(10, 0), e()),
            (f(1), actual(20, -1), e(), actual(20, 2), e()),
            (f(2), actual(30, -1), e(), actual(30, 0), e()),
            // The bodies: the formals into the call, the call's return out.
            (f(1), actual(20, 2), e(), formal(0), e()),
            (f(1), formal(-1), e(), actual(20, -1), e()),
            (f(2), actual(30, 0), e(), formal(2), e()),
            (f(2), formal(-1), e(), actual(30, -1), e()),
            (f(3), formal(-1), e(), formal(0), e()),
        ];
        let call = vec![
            (site(0, 10), f(1)),
            (site(1, 20), f(2)),
            (site(2, 30), f(3)),
        ];
        let endpoints: Vec<(QueryEndpoint,)> = vec![
            (source(0, actual(10, 0), false),),
            (sink(0, actual(10, -1)),),
        ];
        QueryFacts {
            formal_param,
            call,
            assign,
            paths: vec![(Path::empty(),)],
            endpoints,
            ..Default::default()
        }
    }

    /// A summarized call into a JNI method whose body calls native code gives the native call
    /// inside it, below the JNI method's own call into the library.
    #[test]
    fn a_summarized_call_into_native_code_gives_the_native_steps() {
        let facts = jni_facts();
        let graph = TaintSearchGraph::new(&facts);
        let native = [(FunctionId::new(2),), (FunctionId::new(3),)];
        let mut ns = NativeSteps::new(&graph, &native);
        let steps = [(FlowEdge::Intra, v(0, actual(10, -1)))];
        let got = ns.expand_path(v(0, actual(10, 0)), &steps);
        assert_eq!(
            got,
            vec![(
                0,
                vec![
                    v(1, actual(20, 2)),
                    v(2, actual(30, 0)),
                    v(2, actual(30, -1)),
                    v(1, actual(20, -1)),
                ]
            )]
        );
    }

    /// The same call with no native code below it gives nothing.
    #[test]
    fn a_summarized_call_into_other_code_gives_no_steps() {
        let facts = jni_facts();
        let graph = TaintSearchGraph::new(&facts);
        let mut ns = NativeSteps::new(&graph, &[]);
        let steps = [(FlowEdge::Intra, v(0, actual(10, -1)))];
        assert!(ns.expand_path(v(0, actual(10, 0)), &steps).is_empty());
        // Native code elsewhere in the program, not below the call, gives nothing either.
        let mut ns = NativeSteps::new(&graph, &[(FunctionId::new(9),)]);
        assert!(ns.expand_path(v(0, actual(10, 0)), &steps).is_empty());
    }

    /// When no flow through the body is found, the step gains nothing.
    #[test]
    fn a_body_with_no_flow_gives_no_steps() {
        let mut facts = jni_facts();
        // `impl` no longer passes its argument to `keep`.
        facts
            .assign
            .retain(|(f, d, ..)| !(*f == FunctionId::new(2) && *d == actual(30, 0)));
        let graph = TaintSearchGraph::new(&facts);
        let native = [(FunctionId::new(2),), (FunctionId::new(3),)];
        let mut ns = NativeSteps::new(&graph, &native);
        let steps = [(FlowEdge::Intra, v(0, actual(10, -1)))];
        assert!(ns.expand_path(v(0, actual(10, 0)), &steps).is_empty());
    }

    /// A call made from native code is not expanded: the steps are below a call from outside it.
    #[test]
    fn a_call_from_native_code_is_not_expanded() {
        let facts = jni_facts();
        let graph = TaintSearchGraph::new(&facts);
        let native = [
            (FunctionId::new(0),),
            (FunctionId::new(2),),
            (FunctionId::new(3),),
        ];
        let mut ns = NativeSteps::new(&graph, &native);
        let steps = [(FlowEdge::Intra, v(0, actual(10, -1)))];
        assert!(ns.expand_path(v(0, actual(10, 0)), &steps).is_empty());
    }

    /// A summary into a global: the taint leaves the native body through the global, which is
    /// the same vertex at the call and in the body.
    #[test]
    fn a_summary_into_a_global_is_expanded_to_the_global() {
        let f = FunctionId::new;
        let g = FlowVariable::global(GlobalId("g_slot".into()));
        let e = Path::empty;
        let facts = QueryFacts {
            formal_param: vec![(f(2), formal(0), FormalType::Shared)],
            call: vec![(site(0, 10), f(2)), (site(2, 30), f(3))],
            assign: vec![
                (f(0), g, e(), actual(10, 0), e()),
                (f(2), actual(30, 0), e(), formal(0), e()),
                (f(2), g, e(), actual(30, -1), e()),
                (f(2), actual(30, -1), e(), actual(30, 0), e()),
            ],
            paths: vec![(Path::empty(),)],
            ..Default::default()
        };
        let graph = TaintSearchGraph::new(&facts);
        let mut ns = NativeSteps::new(&graph, &[(f(2),), (f(3),)]);
        let steps = [(FlowEdge::Global, (GLOBAL_FRAME, g, e()))];
        assert_eq!(
            ns.expand_path(v(0, actual(10, 0)), &steps),
            vec![(0, vec![v(2, actual(30, 0)), v(2, actual(30, -1))])]
        );
    }
}
