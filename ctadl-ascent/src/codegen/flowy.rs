/*! Check flowy programs

This module provides a function, [`check`], to check the assertions in a Flowy program. The
*import* half lives in [`ctadl_frontends::flowy`], which needs no engine; see there for why.
*/
use std::path::Path;

use crate::codegen::{CallResolutionStrategy, codegen_program};
use crate::error::{Error, ErrorContext};
use crate::facts as fx;
use crate::index_engine::{
    IndexConfig, IndexFacts, IndexResult, source_info::IndexSourceInfo, taint_index_with_config,
};
use crate::models::portcullis::QuerySpec;
use crate::project::ArtifactImport;
use crate::query_engine::{QueryEndpoint, QueryFacts, QueryResult, taint_analysis};
use ctadl_flowy as flowy;
use ctadl_flowy::{EndpointRequires, FlowSpec, Port, PortBase, SummaryRequires, SummarySpec};
use ctadl_ir::cir::Variable;
use ctadl_ir::index::idx::Idx;
use internment::ArcIntern;

/// Loads flowy requirements for an import.
fn load_requirements(
    import: &ArtifactImport,
) -> Result<(SummaryRequires, EndpointRequires), Error> {
    let path = import.requirements_path();
    let data =
        std::fs::read(&path).err_context(|| format!("reading requirements: {}", path.display()))?;
    let reqs: (SummaryRequires, EndpointRequires) = bitcode::deserialize(&data)
        .err_context(|| format!("decoding requirements: {}", path.display()))?;
    Ok(reqs)
}

fn index_check_summaries(
    index_result: &IndexResult,
    summary_requires: SummaryRequires,
    sites: &fx::IdMap,
) -> Result<(usize, usize), Error> {
    let mut pass_count = 0;
    let mut fail_count = 0;

    for (func_name, flow_specs) in summary_requires.requires {
        for flow_spec in flow_specs.iter() {
            let has = match index_has_flow(index_result, sites, &func_name, flow_spec) {
                Ok(Some(has)) => has,
                Ok(None) => {
                    log::warn!("Function {func_name} not found in index");
                    fail_count += 1;
                    continue;
                }
                Err(e) => {
                    log::warn!("{e}");
                    continue;
                }
            };
            match flow_spec.flow {
                FlowSpec::FlowPresent => {
                    if !has {
                        fail_count += 1;
                        log::warn!(
                            "Function {func_name} required summary flow is absent: {flow_spec}"
                        );
                    } else {
                        pass_count += 1
                    }
                }
                FlowSpec::FlowAbsent => {
                    if has {
                        fail_count += 1;
                        log::warn!(
                            "Function {func_name} forbidden summary flow is present: {flow_spec}"
                        );
                    } else {
                        pass_count += 1;
                    }
                }
            }
        }
    }
    Ok((pass_count, fail_count))
}

/// Whether the index's summaries of `function` have the flow of the entry `spec`, its deep
/// summaries for a deep entry; `None` when the index has no such function.
fn index_has_flow(
    index_result: &IndexResult,
    sites: &fx::IdMap,
    function: &ArcIntern<str>,
    spec: &SummarySpec,
) -> anyhow::Result<Option<bool>> {
    let (dst, dst_path) = port_to_index(&spec.dest)?;
    let (src, src_path) = port_to_index(&spec.source)?;
    let Some(func_id) = sites.get_function_id(function.clone().into()) else {
        return Ok(None);
    };
    let record = (func_id, dst, dst_path, src, src_path);
    let summaries = if spec.deep {
        &index_result.deep_summary
    } else {
        &index_result.summary
    };
    Ok(Some(summaries.contains(&record)))
}

/// Checks summary requirements for a flowy import.
pub fn index_check(
    import: &ArtifactImport,
    index_result: &IndexResult,
    sites: &fx::IdMap,
) -> Result<(usize, usize), Error> {
    let (summary_requires, _) = load_requirements(import)?;
    index_check_summaries(index_result, summary_requires, sites)
}

/// Returns query endpoints for a flowy import.
pub fn get_endpoints(
    import: &ArtifactImport,
    sites: &fx::IdMap,
    call: &[(fx::PackedInsnSiteId, fx::FunctionId)],
) -> Result<Vec<(QueryEndpoint,)>, Error> {
    let (_, endpoint_requires) = load_requirements(import)?;
    let endpoints = endpoint_requires
        .requires
        .iter()
        .flat_map(|(_k, v)| v.iter().map(|(ep, _)| ep))
        .flat_map(|e| {
            from_flowy_endpoint(sites, call, e)
                .into_iter()
                .map(|ep| (ep,))
        })
        .collect();
    Ok(endpoints)
}

/// The query a flowy check runs: one path for each connected source and sink, the nearest to
/// what its declarations assert.
fn check_query() -> QuerySpec {
    let program =
        crate::models::portcullis::parse::parse_program("query(each source -> each sink);")
            .expect("the check's query parses");
    QuerySpec::from_query(&program.queries[0])
}

/// How many paths of `result` the declared endpoint `endpoint`, resolved to `qes`, is on.
///
/// In the flowy test language `sink(x, L)` asserts that source kind `L` reaches `x`, so a
/// declared source and sink pair shares a kind, and a path counts only when the other end has an
/// endpoint of the declared one's kind. That rule is the test language's: a query reports paths
/// between the sources and sinks it selects, whatever their kinds. The taint graph is
/// kind-agnostic, so a path from a `Hit` source can end on a vertex that is *also* an `Extra`
/// sink; such a path is not the flow a declared pair names, and leaving it out is what lets an
/// `errsink` on a variable that rightly sinks *another* kind still read as absent.
fn paths_on(result: &QueryResult, endpoint: &fx::TaintEndpoint, qes: &[QueryEndpoint]) -> usize {
    // Every endpoint has a seed row.
    let endpoints: Vec<&QueryEndpoint> = result
        .taint
        .iter()
        .map(|r| &r.4)
        .filter(|ep| ep.labels.contains(&endpoint.labels[0]))
        .collect();
    result
        .paths
        .iter()
        .filter(|p| match endpoint.direction {
            fx::TaintDirection::Forward => {
                qes.iter().any(|qe| p.starts_at(qe)) && endpoints.iter().any(|ep| p.ends_at(ep))
            }
            fx::TaintDirection::Backward => {
                qes.iter().any(|qe| p.ends_at(qe)) && endpoints.iter().any(|ep| p.starts_at(ep))
            }
        })
        .count()
}

/// Checks that each declared endpoint is on a path, or on none, as its declaration says.
fn query_check_endpoints(
    query_result: &QueryResult,
    endpoint_requires: &EndpointRequires,
    sites: &fx::IdMap,
    call: &[(fx::PackedInsnSiteId, fx::FunctionId)],
) -> (usize, usize) {
    let mut pass_count = 0;
    let mut fail_count = 0;
    for (func_name, flow_specs) in &endpoint_requires.requires {
        for (endpoint, flow_spec) in flow_specs.iter() {
            let fx_endpoint = taint_endpoint(endpoint);
            let func_id = sites.get_function_id(func_name.clone().into());
            if func_id.is_none() {
                log::warn!("Function {func_name} not found in query results");
                fail_count += 1;
                continue;
            };

            let qes = from_flowy_endpoint(sites, call, endpoint);
            let present = paths_on(query_result, &fx_endpoint, &qes) > 0;

            match flow_spec {
                FlowSpec::FlowPresent => {
                    if !present {
                        fail_count += 1;
                        log::warn!("Required endpoint not found: {}", fx_endpoint.reversed());
                    } else {
                        pass_count += 1;
                    }
                }
                FlowSpec::FlowAbsent => {
                    if present {
                        fail_count += 1;
                        log::warn!("Forbidden endpoint is present: {}", fx_endpoint.reversed());
                    } else {
                        pass_count += 1;
                    }
                }
            }
        }
    }
    (pass_count, fail_count)
}

/// Checks the number of paths each declared endpoint is on.
///
/// A flow that is required to be present (`FlowSpec::FlowPresent`, i.e. `source`/`sink`) must
/// be on a path, on exactly as many as it declares when it declares a count (the trailing
/// integer on `source`/`sink`). A flow that is forbidden (`FlowSpec::FlowAbsent`, i.e.
/// `errsource`/`errsink`) must be on none. These are the paths `format_sarif` writes one
/// result each.
fn check_sarif_paths(
    query_result: &QueryResult,
    endpoint_requires: &EndpointRequires,
    sites: &fx::IdMap,
    call: &[(fx::PackedInsnSiteId, fx::FunctionId)],
) -> (usize, usize) {
    use flowy::EndpointDirection;

    let mut pass_count = 0;
    let mut fail_count = 0;
    for flow_specs in endpoint_requires.requires.values() {
        for (endpoint, flow_spec) in flow_specs {
            // Skip a declaration whose function never made it into the index --
            // `query_check_endpoints` already reports that as a failure.
            if sites
                .get_function_id(endpoint.infunc.clone().into())
                .is_none()
            {
                continue;
            }
            let qes = from_flowy_endpoint(sites, call, endpoint);
            let path_hits = paths_on(query_result, &taint_endpoint(endpoint), &qes);
            let kind = match endpoint.direction {
                EndpointDirection::Source => "source",
                EndpointDirection::Sink => "sink",
            };
            let on_path = path_hits > 0;
            match flow_spec {
                FlowSpec::FlowPresent => {
                    if let Some(expected) = endpoint.path_count {
                        // The endpoint declared an exact number of paths to find.
                        if path_hits == expected {
                            pass_count += 1;
                        } else {
                            fail_count += 1;
                            log::warn!(
                                "SARIF paths: expected {expected} path(s) for {kind} endpoint \
                                 but found {path_hits}: {endpoint}"
                            );
                        }
                    } else if on_path {
                        pass_count += 1;
                    } else {
                        fail_count += 1;
                        log::warn!(
                            "SARIF paths: no path found for required {kind} endpoint: {endpoint}"
                        );
                    }
                }
                FlowSpec::FlowAbsent => {
                    if on_path {
                        fail_count += 1;
                        log::warn!(
                            "SARIF paths: forbidden {kind} endpoint appears on a path: {endpoint}"
                        );
                    } else {
                        pass_count += 1;
                    }
                }
            }
        }
    }
    (pass_count, fail_count)
}

/// Check a flowy program, running the ctadl index and query steps, and print errors.
pub fn check<P: AsRef<Path>>(
    file: P,
    dump_index_graph: Option<&Path>,
    models: &[std::path::PathBuf],
) -> anyhow::Result<()> {
    let file = file.as_ref();
    let program = flowy::compile_program(file)?;
    let mut pass_count = 0;
    let mut fail_count = 0;

    // Models are loaded before `codegen_program`, which consumes the `ProgramInfo`. A flowy
    // import has `Dispatch::Unknown` and names each function by its IR name, so a generator
    // matches by the IR function name directly and gets no default models of its own. That
    // makes flowy the cheapest place to pin what a *model port* means, which is what
    // `port_semantics/` uses it for.
    let match_index = crate::models::ProgramMatchIndex::new(
        &program.program_info,
        crate::models::ImportScope {
            language: Some(crate::project::ArtifactLanguage::Flowy),
            import: None,
        },
    );
    // One accumulator across every model file, and one phase-2 run over it below. A flowy
    // check has a single program and no import loop, so there is no ordering hazard here --
    // but `Argument(*)` still expands over `compute_arg_arity` when phase 2 runs, and running
    // it once is what keeps that the same expansion the index path performs.
    let mut model_matches = crate::models::ProgramModelMatches::default();
    for model_path in models {
        crate::models::try_load_models(&match_index, model_path, &mut model_matches)?;
    }
    drop(match_index);

    let mut index_facts = IndexFacts::default();
    let mut source_info = IndexSourceInfo::default();
    codegen_program(
        program.program_info,
        &mut index_facts,
        &mut source_info,
        CallResolutionStrategy::Mixed,
        crate::codegen::CallPolicy::default(),
        &model_matches,
    );
    crate::codegen::model_matches::codegen_model_matches(
        &model_matches,
        &mut index_facts,
        &mut source_info,
    );
    log::debug!("Function ID to Name mapping:");
    for (id, name) in source_info.sites.functions() {
        log::debug!("{}: {}", id.id, name.0);
    }
    log::trace!("requirements: {}", program.requirements);
    crate::cli::inspect_index_facts(&index_facts, Some(&source_info.sites))?;
    let index_result = taint_index_with_config(
        index_facts.clone(),
        IndexConfig::default(),
        Some(&source_info.sites),
    );
    let final_call = index_result.final_call(&index_facts.call);
    let mut endpoints = program
        .requirements
        .endpoint_requires
        .requires
        .iter()
        .flat_map(|(_k, v)| v.iter().map(|(ep, _)| ep))
        .flat_map(|e| {
            from_flowy_endpoint(&source_info.sites, &final_call, e)
                .into_iter()
                .map(|ep| (ep,))
        })
        .collect();
    crate::query_engine::merge_endpoints(&mut endpoints);
    // The sanitizers come from the sibling models, as `ctadl query` builds them.
    let sanitizers = crate::query_engine::build_sanitizer_sites(
        &model_matches.sanitizers,
        &source_info.sites,
        &index_facts.compute_arg_arity().into_iter().collect(),
        &final_call,
        &index_facts.actual_param,
    )
    .sites;

    if let Some(dot_path) = dump_index_graph {
        let mut file = std::fs::File::create(dot_path)
            .err_context(|| format!("creating dot file: {}", dot_path.display()))?;
        crate::graphviz::render_index_graph(
            &index_result.assign_like,
            &source_info.sites,
            &mut file,
        )
        .err_context(|| format!("rendering index graph: {}", dot_path.display()))?;
        log::info!("Wrote index graph to '{}'", dot_path.display());
    }

    // `#value` is terminal (`ctadl_ir::cir::PathSegment::Value`).
    for (p,) in &index_result.paths {
        let segments: Vec<_> = p.iter().collect();
        if let Some(i) = segments.iter().position(|s| s.is_value())
            && i + 1 != segments.len()
        {
            log::warn!("admissible path with a segment after #value: {p}");
            fail_count += 1;
        }
    }

    let (ipass, ifail) = index_check_summaries(
        &index_result,
        program.requirements.summary_requires,
        &source_info.sites,
    )?;
    pass_count += ipass;
    fail_count += ifail;

    let query_facts = QueryFacts {
        formal_param: index_facts.formal_param,
        actual_param: index_facts.actual_param,
        // Cloned: the call graph is also needed below to resolve declared
        // endpoints to their call-site-anchored forms during the query check.
        call: final_call.clone(),
        bodiless: Vec::new(),
        assign: index_result.assign_like,
        deep_assign: index_result.deep_assign,
        paths: index_result.paths,
        cond_edge: index_result.cond_edge,
        cond_call: index_result.cond_call,
        cond_guard: index_result.cond_guard,
        settle: index_result.settle,
        endpoints,
        wildcard_sinks: Vec::new(),
        query: check_query(),
        sanitizers,
    };
    let query_result = taint_analysis(query_facts, Some(&source_info.sites));

    let endpoint_requires = &program.requirements.endpoint_requires;
    let (ipass, ifail) = query_check_endpoints(
        &query_result,
        endpoint_requires,
        &source_info.sites,
        &final_call,
    );
    pass_count += ipass;
    fail_count += ifail;

    let (hpass, hfail) = check_sarif_paths(
        &query_result,
        endpoint_requires,
        &source_info.sites,
        &final_call,
    );
    pass_count += hpass;
    fail_count += hfail;

    if fail_count > 0 {
        anyhow::bail!(
            "Flowy program verification failed: {} checks passed, {} failed",
            pass_count,
            fail_count
        );
    }
    println!("{} checks passed, {} failed", pass_count, fail_count);
    Ok(())
}

/// The observable the index and the query compute for a flowy program, with no models: each sink
/// its own label reaches, as `function: name <- label`, named as
/// [`flowy::FlowyProgram::named_sinks`] names it. The reference implementation's observable,
/// restricted to each sink's own label, is the same set modulo the approximations register in
/// `docs/limitations.md`; `tests/integration/reference_parity.rs` measures the difference.
/// A file of several programs ([`flowy::split_programs`]) is indexed as one project.
pub fn engine_observable<P: AsRef<Path>>(
    file: P,
    config: IndexConfig,
) -> anyhow::Result<std::collections::BTreeSet<String>> {
    Ok(engine_run(file, config)?.observable)
}

/// The observable of the reference implementation of the IR's semantics (`docs/ir.md`) for the
/// compiled flowy programs `programs`, each sink restricted to its own label, as
/// `function: sink <- label`: what [`engine_observable`] computes with the index and the query.
/// The programs of one file ([`flowy::compile_programs`]) are evaluated as one project.
pub fn reference_observable(
    programs: &[flowy::FlowyProgram],
) -> std::collections::BTreeSet<String> {
    reference_run(programs).0
}

/// The [`reference_observable`] of `programs`, and the flows of their `summaries` entries that
/// the reference checks ([`flowy::FlowyProgram::reference_summary_flows`]) and finds, by
/// [`flowy::SummarySpec::flow_name`]: what [`EngineRun::summaries`] lists for the index.
pub fn reference_run(
    programs: &[flowy::FlowyProgram],
) -> (
    std::collections::BTreeSet<String>,
    std::collections::BTreeSet<String>,
) {
    use ctadl_ir::cir::Symbol;
    use ctadl_ir::semantics::{Config, Observer, Ports, Seed, evaluate_programs};
    let mut ports = Ports::default();
    let mut own_label = std::collections::HashMap::new();
    for prog in programs {
        for (function, endpoint) in prog.sources() {
            ports.seeds.push(Seed {
                function: Symbol::from(function.as_str()),
                path: endpoint.port.clone(),
                label: Symbol::from(endpoint.label.as_str()),
            });
        }
        for sink in prog.named_sinks() {
            let function = Symbol::from(sink.function.as_str());
            let name = Symbol::from(sink.name.as_str());
            own_label.insert(
                (function.clone(), name.clone()),
                Symbol::from(sink.endpoint.label.as_str()),
            );
            ports.observers.push(Observer {
                function,
                path: sink.endpoint.port.clone(),
                name,
            });
        }
        let (flows, _) = prog.reference_summary_flows();
        ports
            .summary_flows
            .extend(flows.into_iter().map(|(flow, _)| flow));
    }
    let programs: Vec<&ctadl_ir::cir::Program> =
        programs.iter().map(|p| &p.program_info.program).collect();
    let outcome = evaluate_programs(&programs, &ports, &Config::default());
    let observable = outcome
        .observed
        .into_iter()
        .filter(|o| own_label.get(&(o.function.clone(), o.site.clone())) == Some(&o.label))
        .map(|o| o.to_string())
        .collect();
    let summaries = outcome
        .summary_flows
        .into_iter()
        .map(|name| name.to_string())
        .collect();
    (observable, summaries)
}

/// The sinks (`function: sink`) of the compiled flowy programs `programs` that a source of their
/// own label is on. The reference evaluator observes such a sink at once, by the source itself,
/// and cannot tell that from a route back to it, which is all the engines report; so a comparison
/// with the reference leaves those sinks out.
pub fn sinks_on_own_source(programs: &[flowy::FlowyProgram]) -> std::collections::BTreeSet<String> {
    let mut on_own = std::collections::BTreeSet::new();
    for prog in programs {
        let sources = prog.sources();
        for sink in prog.named_sinks() {
            if sources.iter().any(|(_, source)| {
                source.label == sink.endpoint.label && source.on_same_vertex(sink.endpoint)
            }) {
                on_own.insert(format!("{}: {}", sink.function, sink.name));
            }
        }
    }
    on_own
}

/// An observable (`function: sink <- label`) of the compiled flowy programs `programs` without
/// their [`sinks_on_own_source`].
pub fn without_sinks_on_own_source(
    programs: &[flowy::FlowyProgram],
    observable: &std::collections::BTreeSet<String>,
) -> std::collections::BTreeSet<String> {
    let skipped = sinks_on_own_source(programs);
    observable
        .iter()
        .filter(|o| {
            let (sink, _) = o
                .rsplit_once(" <- ")
                .expect("an observation names its label");
            !skipped.contains(sink)
        })
        .cloned()
        .collect()
}

/// Whether a register row's deviation adds flows or loses them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    Adds,
    Loses,
}

/// The rows of the approximations register that the engines can show on a flowy program, by the
/// name a `// parity:` line of `tests/integration/reference_parity.rs` uses, with their
/// direction. The register in `docs/limitations.md` is the authority; this mirrors it.
pub const ROWS: &[(&str, Direction)] = &[
    ("admissible paths", Direction::Loses),
    ("callee cells merge", Direction::Adds),
    ("conditional global stores", Direction::Adds),
    ("global-to-global summaries", Direction::Loses),
    ("resolution ladder", Direction::Adds),
    ("backward alias rule", Direction::Loses),
    ("shared formals", Direction::Adds),
    ("object hop", Direction::Adds),
    ("copy_prop", Direction::Adds),
    ("mem2reg window", Direction::Loses),
    ("mem2reg full", Direction::Loses),
];

/// What the index and the query compute for a flowy program with no models, and how the index run
/// went.
pub struct EngineRun {
    /// The observable, as [`engine_observable`] gives it.
    pub observable: std::collections::BTreeSet<String>,
    /// Which limit of the [`IndexConfig`] stopped the index run; `None` when it reached its
    /// fixpoint.
    pub stop_reason: Option<crate::index_engine::stop::StopReason>,
    /// The admissible paths the index ran with ([`IndexResult::paths`]).
    pub admissible: Vec<(fx::Path,)>,
    /// The flows of the `summaries` entries the reference checks
    /// ([`flowy::FlowyProgram::reference_summary_flows`]) that the index's summaries have, by
    /// [`flowy::SummarySpec::flow_name`]. An entry's requirement plays no part: a forbidden flow
    /// the index has is listed.
    pub summaries: std::collections::BTreeSet<String>,
}

/// Compiles, indexes and queries a flowy file with no models (several programs are one project):
/// its [`engine_observable`], and the index run's stop reason and admissible paths.
pub fn engine_run<P: AsRef<Path>>(file: P, config: IndexConfig) -> anyhow::Result<EngineRun> {
    let FlowyQueryFacts {
        facts: query_facts,
        sinks,
        sites,
        final_call,
        stop_reason,
        summaries,
    } = flowy_query_facts(file, config)?;
    let reach = crate::query_engine::reach_projection(&query_facts);
    let mut observable = std::collections::BTreeSet::new();
    for (function, name, endpoint) in sinks {
        let label = fx::Label(endpoint.label.clone().into());
        let qes = from_flowy_endpoint(&sites, &final_call, &endpoint);
        let reached = reach.iter().any(|r| {
            r.4.labels.contains(&label)
                && r.4.direction == fx::TaintDirection::Forward
                && qes
                    .iter()
                    .any(|qe| r.0 == qe.infunc && r.2 == qe.vertex.0 && r.3 == qe.vertex.1)
        });
        if reached {
            observable.insert(format!("{function}: {name} <- {}", endpoint.label));
        }
    }
    Ok(EngineRun {
        observable,
        stop_reason,
        admissible: query_facts.paths,
        summaries,
    })
}

/// The query facts of a flowy file with no models (several programs are one project), as
/// [`engine_observable`] answers them: its declared endpoints over the index's tables.
pub fn query_facts<P: AsRef<Path>>(file: P, config: IndexConfig) -> anyhow::Result<QueryFacts> {
    Ok(flowy_query_facts(file, config)?.facts)
}

/// The index's input facts for compiled flowy programs, indexed as one project, and the source
/// info that names their functions: the code generation half of [`engine_run`].
pub fn flowy_index_facts(programs: &[flowy::FlowyProgram]) -> (IndexFacts, IndexSourceInfo) {
    let mut index_facts = IndexFacts::default();
    let mut source_info = IndexSourceInfo::default();
    let model_matches = crate::models::ProgramModelMatches::default();
    for program in programs {
        codegen_program(
            program.program_info.clone(),
            &mut index_facts,
            &mut source_info,
            CallResolutionStrategy::Mixed,
            crate::codegen::CallPolicy::default(),
            &model_matches,
        );
    }
    (index_facts, source_info)
}

/// The query facts of a flowy file with no models, as [`engine_observable`] answers them, and what
/// it needs to name the sinks.
pub(crate) struct FlowyQueryFacts {
    pub facts: QueryFacts,
    /// Each named sink: `(function, name, endpoint)`.
    pub sinks: Vec<(String, String, flowy::Endpoint)>,
    pub sites: fx::IdMap,
    pub final_call: Vec<(fx::PackedInsnSiteId, fx::FunctionId)>,
    /// The index run's [`EngineRun::stop_reason`].
    pub stop_reason: Option<crate::index_engine::stop::StopReason>,
    /// [`EngineRun::summaries`].
    pub summaries: std::collections::BTreeSet<String>,
}

/// Compiles and indexes a flowy file (several programs are one project) and builds the query
/// facts of its declared endpoints.
pub(crate) fn flowy_query_facts<P: AsRef<Path>>(
    file: P,
    config: IndexConfig,
) -> anyhow::Result<FlowyQueryFacts> {
    let programs = flowy::compile_programs(file.as_ref())?;
    let (index_facts, source_info) = flowy_index_facts(&programs);
    let mut sinks: Vec<(String, String, flowy::Endpoint)> = Vec::new();
    let mut endpoint_requires = Vec::new();
    let mut summary_specs = Vec::new();
    for program in &programs {
        let (flows, _) = program.reference_summary_flows();
        summary_specs.extend(
            flows
                .into_iter()
                .map(|(flow, spec)| (flow.function, flow.name, spec.clone())),
        );
    }
    for program in programs {
        sinks.extend(
            program
                .named_sinks()
                .into_iter()
                .map(|s| (s.function, s.name, s.endpoint.clone())),
        );
        endpoint_requires.extend(
            program
                .requirements
                .endpoint_requires
                .requires
                .into_values()
                .flatten()
                .map(|(ep, _)| ep),
        );
    }
    let index_result =
        taint_index_with_config(index_facts.clone(), config, Some(&source_info.sites));
    let final_call = index_result.final_call(&index_facts.call);
    let stop_reason = index_result.stats.profile.stop_reason;
    let mut summaries = std::collections::BTreeSet::new();
    for (function, name, spec) in &summary_specs {
        if index_has_flow(&index_result, &source_info.sites, function, spec)? == Some(true) {
            summaries.insert(name.to_string());
        }
    }
    let mut endpoints = endpoint_requires
        .iter()
        .flat_map(|e| {
            from_flowy_endpoint(&source_info.sites, &final_call, e)
                .into_iter()
                .map(|ep| (ep,))
        })
        .collect();
    crate::query_engine::merge_endpoints(&mut endpoints);
    let facts = QueryFacts {
        formal_param: index_facts.formal_param,
        actual_param: index_facts.actual_param,
        call: final_call.clone(),
        assign: index_result.assign_like,
        deep_assign: index_result.deep_assign,
        paths: index_result.paths,
        cond_edge: index_result.cond_edge,
        cond_call: index_result.cond_call,
        cond_guard: index_result.cond_guard,
        settle: index_result.settle,
        endpoints,
        ..Default::default()
    };
    Ok(FlowyQueryFacts {
        facts,
        sinks,
        sites: source_info.sites,
        final_call,
        stop_reason,
        summaries,
    })
}

fn taint_endpoint(e: &flowy::Endpoint) -> fx::TaintEndpoint {
    use flowy::*;
    use fx::*;
    let vertex = {
        let port = &e.port;
        FlowVertex::new(
            (&port.base).try_into().unwrap(),
            Path::from_accesses(port.segments.iter().cloned()),
        )
    };
    TaintEndpoint {
        infunc: Function(e.infunc.clone().into()),
        vertex,
        labels: vec![Label(e.label.clone().into())],
        direction: match e.direction {
            EndpointDirection::Source => TaintDirection::Forward,
            EndpointDirection::Sink => TaintDirection::Backward,
        },
    }
}

/// Builds the function-anchored query endpoint a flowy `source`/`sink` declares, before any
/// call-site fanning.
fn flowy_endpoint_base(sites: &fx::IdMap, endpoint: &flowy::Endpoint) -> QueryEndpoint {
    use flowy::*;
    use fx::*;
    let infunc = sites
        .get_function_id(endpoint.infunc.clone().into())
        .unwrap();
    let vertex = {
        let port = &endpoint.port;
        FlowVertex::new(
            (&port.base).try_into().unwrap(),
            Path::from_accesses(port.segments.iter().cloned()),
        )
    };
    QueryEndpoint {
        infunc,
        vertex,
        labels: vec![Label(endpoint.label.clone().into())],
        direction: match endpoint.direction {
            EndpointDirection::Source => TaintDirection::Forward,
            EndpointDirection::Sink => TaintDirection::Backward,
        },
        call_site: None,
        // Flowy sources do not (yet) declare saturation.
        saturating: false,
    }
}

/// Resolves a flowy `source`/`sink` declaration to the query endpoints it seeds and checks
/// against. A declaration on a parameter fans out to one endpoint per call site of its function
/// in `call` (so flows that differ only by call site stay distinct); a declaration on a local
/// (e.g. a `source`'s returned value), a global, or a function with no callers stays
/// function-anchored. `call` is the final call graph, so a function reached only through a
/// resolved indirect call is anchored at that call site. The parameter index is taken from
/// `endpoint.formal` (resolved by the flowy front-end), since the port may be a copy of the
/// parameter. The same set is used for both seeding and requirement checking, so a path's endpoint
/// compares equal to a declared one.
fn from_flowy_endpoint(
    sites: &fx::IdMap,
    call: &[(fx::PackedInsnSiteId, fx::FunctionId)],
    endpoint: &flowy::Endpoint,
) -> Vec<QueryEndpoint> {
    let base = flowy_endpoint_base(sites, endpoint);
    match endpoint.formal {
        Some(formal) => base.anchored_at_callsites(fx::FormalIndex::from(formal), call),
        None => vec![base],
    }
}

fn port_to_index(port: &Port) -> anyhow::Result<(fx::Root, fx::Path)> {
    let Port { base, fields } = port;
    let path = fx::Path::from_accesses(fields.iter().cloned());
    match base {
        // Return j is the formal index -(j+1), as a call's results are.
        PortBase::Return(j) => Ok(((-1 - i16::from(j.unwrap_or(0))).into(), path)),
        PortBase::Var(v) => match &v.variable {
            Variable::Param(idx) => Ok((fx::FormalIndex::try_from(idx.index())?.into(), path)),
            Variable::Local(_) => {
                panic!("summary requires refers to local")
            }
            Variable::Global(_) => {
                unreachable!("flowy names a global port by name, `PortBase::Global`")
            }
        },
        PortBase::Global(name) => Ok((fx::GlobalId(fx::Str::from(name.clone())).into(), path)),
    }
}
