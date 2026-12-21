/*! Taint analysis on the index graph

Taint analysis is a matter of following direct intraprocedural flow and stitching edges
between calls and returns.

The query ([`search`]) is a demand-driven graph search directly over the program tables. The
run's query ([`QueryFacts::query`]) says which sources and sinks it is about and how many paths
it asks for, and [`taint_analysis`] answers it with explicit paths ([`QueryPath`]): one in all,
or one per source, per sink, or per connected pair. Only the states a search reaches exist at
all. [`reach_projection`] computes instead everything each source reaches; it is measured
against the reference implementation of the IR's semantics (`ctadl_ir::semantics`) by
`tests/integration/reference_parity.rs`.
*/

use derive_builder::Builder;

use crate::facts::{
    FlowEdge, FlowVariable, FlowVertex, FormalIndex, FormalType, FunctionId, IdMap,
    PackedInsnSiteId, Path, TaintState, schema,
};
use crate::index_engine::{func_name, vertex_str};
use crate::models::portcullis::QuerySpec;

pub use crate::facts::{QueryEndpoint, QueryEndpointDisplay};

#[derive(Default, Debug, Clone, Builder)]
pub struct QueryFacts {
    #[builder(default)]
    pub formal_param: Vec<(FunctionId, FlowVariable, FormalType)>,
    #[builder(default)]
    pub actual_param: Vec<(PackedInsnSiteId, FormalIndex, FlowVertex)>,
    #[builder(default)]
    pub call: Vec<(PackedInsnSiteId, FunctionId)>,
    /// The bodiless callees of `call`, those with no body and no model
    /// ([`IndexResult::bodiless_callees`](crate::index_engine::IndexResult::bodiless_callees)).
    /// Empty unless the query names `absorbing`.
    #[builder(default)]
    pub bodiless: Vec<(FunctionId,)>,
    #[builder(default)]
    pub assign: Vec<(FunctionId, FlowVariable, Path, FlowVariable, Path)>,
    #[builder(default)]
    pub paths: Vec<(Path,)>,
    /// Deep reads `(f, y, d, x, key)`: `y.d` gets the labels of every access path under `x.key`.
    #[builder(default)]
    pub deep_assign: Vec<(FunctionId, FlowVariable, Path, FlowVariable, Path)>,
    /// The index's conditional flows
    /// ([`IndexResult::cond_edge`](crate::index_engine::IndexResult::cond_edge)).
    #[builder(default)]
    pub cond_edge: Vec<schema::cond_edge::Record>,
    /// The index's conditional call decisions
    /// ([`IndexResult::cond_call`](crate::index_engine::IndexResult::cond_call)).
    #[builder(default)]
    pub cond_call: Vec<schema::cond_call::Record>,
    /// The guards of the conditions `cond_edge`, `cond_call` and `settle` name
    /// ([`IndexResult::cond_guard`](crate::index_engine::IndexResult::cond_guard)).
    #[builder(default)]
    pub cond_guard: Vec<schema::cond_guard::Record>,
    /// How each call meets its callee's guards
    /// ([`IndexResult::settle`](crate::index_engine::IndexResult::settle)).
    #[builder(default)]
    pub settle: Vec<schema::settle::Record>,

    /// Sources and sinks for query. Data flow is followed forward from sources and backward from
    /// sinks
    #[builder(default)]
    pub endpoints: Vec<(QueryEndpoint,)>,
    /// The wildcard sinks, each also in `endpoints`: sinks that match a taint at any extension
    /// of their port's access path, not only at the port.
    #[builder(default)]
    pub wildcard_sinks: Vec<(QueryEndpoint,)>,
    /// The query the run answers: which of `endpoints` are its sources and sinks.
    #[builder(default)]
    pub query: QuerySpec,
    /// The sanitizer sites: the call sites whose output at a port the query treats as safe.
    #[builder(default)]
    pub sanitizers: Vec<SanitizerSite>,
}

/// A call site where a sanitizer applies, and its port there: the call-argument variable of
/// `formal` at `site`, at `path` and every extension of it. A step that carries the call's
/// output onto that vertex is not taken.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SanitizerSite {
    /// The function the call is in.
    pub caller: FunctionId,
    /// The call instruction.
    pub site: PackedInsnSiteId,
    /// The port: the return or an argument.
    pub formal: FormalIndex,
    /// The port's access path.
    pub path: Path,
    /// The variable the call wires to the port, from `actual_param`; `None` when there is none
    /// (a return the caller drops).
    pub actual: Option<FlowVariable>,
}

/// Every relation is in content order, never handle order: the formatter numbers graph nodes
/// and orders results by row order.
#[derive(Default, Debug, Clone)]
pub struct QueryResult {
    /// A seed row per endpoint, and for every state on a reported path one row tagged with a
    /// source of the path and one tagged with a sink of it. It is bounded by the graph, not by
    /// the number of paths.
    pub taint: Vec<(FunctionId, TaintState, FlowVariable, Path, QueryEndpoint)>,
    /// Edges of the taint graph, in execution / data-flow order (source-then-destination):
    /// `(edge, src_func, src_var, src_path, dst_func, dst_var, dst_path)`. `edge` is the
    /// [`FlowEdge`] classifying the step as `Intra`, `Call`, or `Return`; call/return edges
    /// carry the call instruction that anchors them. The union of the edges of `paths`.
    pub taint_edge: Vec<(
        FlowEdge,
        FunctionId,
        FlowVariable,
        Path,
        FunctionId,
        FlowVariable,
        Path,
    )>,
    /// The answer to the run's query, sorted by content: each path from a source to a sink the
    /// query selects.
    pub paths: Vec<QueryPath>,
}

impl QueryResult {
    pub fn display<'a>(&'a self, id_map: Option<&'a IdMap>) -> QueryResultDisplay<'a> {
        QueryResultDisplay {
            result: self,
            id_map,
        }
    }
}

impl std::fmt::Display for QueryResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.display(None).fmt(f)
    }
}

pub struct QueryResultDisplay<'a> {
    result: &'a QueryResult,
    id_map: Option<&'a IdMap>,
}

impl<'a> std::fmt::Display for QueryResultDisplay<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (func_id, taint_state, flow_var, path, endpoint) in &self.result.taint {
            let var_path_str = vertex_str(flow_var, path);

            let name = func_name(self.id_map, *func_id);

            let taint_state_str = format!("{:?}", taint_state);
            writeln!(
                f,
                "{}({}): {:<10} {} <-- {}",
                name,
                func_id.id,
                taint_state_str,
                var_path_str,
                endpoint.display(self.id_map),
            )?;
        }
        Ok(())
    }
}

/// Runs the query-phase taint analysis: answers the run's query with the demand-driven graph
/// search ([`search::answer_query`]), with aliasing followed directionally along the copy graph
/// (see [`search::ObjectScope`]).
pub fn taint_analysis(facts: QueryFacts, id_map: Option<&IdMap>) -> QueryResult {
    search::answer_query(facts, id_map)
}

mod answer;
mod compact;
mod endpoints;
pub mod formatter;
#[doc(hidden)]
pub mod path_oracle;
pub mod search;

pub use answer::{Absorbed, QueryPath};
pub use endpoints::{
    BuiltEndpoints, BuiltSanitizers, SiteCallee, SkipReason, build_query_endpoints,
    build_sanitizer_sites, merge_endpoints, sanitizer_rule_reason,
};
pub use search::reach_projection;

struct DisplayTaint<'a> {
    taint: &'a [(FunctionId, TaintState, FlowVariable, Path, QueryEndpoint)],
    id_map: Option<&'a IdMap>,
}

impl<'a> std::fmt::Display for DisplayTaint<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Taint output")?;
        for (func_id, ts, var, path, endpoint) in self.taint {
            let name = func_name(self.id_map, *func_id);

            writeln!(
                f,
                "  {}({}) {:?} {}{} <- {}",
                name,
                func_id.id,
                ts,
                var,
                path.to_dot_string(),
                endpoint.display(self.id_map),
            )?;
        }
        Ok(())
    }
}
