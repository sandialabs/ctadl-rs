/*! Phase 2 of codegen: turning [`ProgramModelMatches`] into facts.

Codegen runs in two phases. Phase 1 is what codegen has always done -- lower one import's IR into
facts, once per import. Phase 2 runs **after every import has been codegen'd** and emits the
facts for all the models at once.

Two things depend on that ordering and are improved by it:

- **`Argument(*)` expansion** consults `compute_arg_arity`, which takes the maximum arity over
  actual parameters *and call sites*. Running per import, as summary codegen used to,
  under-expands a function whose call sites span imports; running here sees all of them.
- **A bridge** pins matches in two different programs, so both sides' functions have to be in
  one [`crate::facts::IdMap`] before either can be resolved to an id.

Nothing here modifies the IR. One thing here synthesizes a function: a matched `find:
"dispatch"` model's summary hangs off a `ctadl$dispatch$…` function that phase 1 interned and
pointed the call site at. A bridge, by contrast, is one `call` row, one temporary per mapped
callee index, and one `assign` row per port direction; everything downstream is ordinary summary
instantiation, and no inference rule knows a bridge or a dispatch model was involved.
*/

use hashbrown::hash_map::HashMap;
use hashbrown::hash_set::HashSet;

use crate::codegen::RETURN_INDEX;
use crate::facts::{
    self, FlowVariable, FlowVertex, FormalIndex, FormalType, FunctionId, PackedInsnSiteId, Root,
};
use crate::index_engine::IndexFacts;
use crate::index_engine::source_info::IndexSourceInfo;
use crate::models::matches::{Disposition, ModelPort, PropagationMatch};
use crate::models::spec::{PortPair, ResolvedBridge};
use crate::models::{FormalIndexTypeTag, ProgramModelMatches};

/// What phase 2 did with one bridge generator, for the unconditional `info` line.
///
/// A bridge that fired on nothing produces an analysis with fewer flows rather than an error,
/// and a bridge-only generator appears on no other diagnostic surface: it declares no endpoint,
/// so it has no `endpoint_stats` entry and can never raise `CTADL0004`. This line is the only
/// place it shows up, which makes it load-bearing rather than cosmetic. It also covers the
/// *mis-paired* case -- wrong slot, wrong path, wrong function matched -- which warn-on-empty
/// cannot see.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct BridgeStats {
    /// `file:generator-index`.
    pub provenance: String,
    pub from_matched: usize,
    pub to_matched: usize,
    /// Pairs emitted: the full cross product, minus any pair whose two halves were not both in
    /// the fact base.
    pub pairs: usize,
}

impl std::fmt::Display for BridgeStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: {} from, {} to, {} pair(s) bridged",
            self.provenance, self.from_matched, self.to_matched, self.pairs
        )
    }
}

/// What phase 2 emitted, in total.
#[derive(Debug, Clone, Default)]
pub struct ModelCodegenReport {
    pub summaries: usize,
    /// Propagation rows left out because their destination is no output of the formal they
    /// write.
    pub not_out: usize,
    /// Rows pushed to `deep_summary`, from deep reads in propagations and dispatch models.
    pub deep_summaries: usize,
    pub declared_paths: usize,
    pub bridges: Vec<BridgeStats>,
}

/// Emits every matched model into the fact base.
///
/// Call once, after the import loop and before the facts are saved.
pub fn codegen_model_matches(
    matches: &ProgramModelMatches,
    facts: &mut IndexFacts,
    source_info: &mut IndexSourceInfo,
) -> ModelCodegenReport {
    // Both arity snapshots are taken up front, before this phase pushes a single row.
    //
    // `arg_arity` is what `Argument(*)` expands over, and taking it here is what makes the
    // expansion see call sites from every import. `num_params` is what the bridge arity warning
    // compares against, so it must report what the *frontend* recovered rather than what the
    // bridge is about to synthesize. Neither may observe this phase's own output: a bridge's
    // actual parameters would otherwise widen a wildcard on the function it targets.
    let arg_arity = facts.compute_arg_arity();
    let num_params = facts.compute_num_params();

    // A deep read is not a copy, so it goes to `deep_summary`, never to `summary`.
    let mut propagations: Vec<PropagationMatch> = matches.propagations.clone();
    let mut deep: Vec<PropagationMatch> = matches
        .deep_propagations
        .iter()
        .map(|d| PropagationMatch {
            function: d.function,
            dst: d.dst,
            src: d.src,
        })
        .collect();
    for (propagation, is_deep) in dispatch_propagations(matches) {
        if is_deep {
            deep.push(propagation);
        } else {
            propagations.push(propagation);
        }
    }
    let (summaries, copy_not_out) =
        codegen_propagations(&propagations, Read::Copy, &arg_arity, facts, source_info);
    let (deep_summaries, deep_not_out) =
        codegen_propagations(&deep, Read::Deep, &arg_arity, facts, source_info);
    ModelCodegenReport {
        summaries,
        deep_summaries,
        not_out: copy_not_out + deep_not_out,
        declared_paths: codegen_declared_paths(matches, facts),
        bridges: codegen_bridges(matches, &num_params, facts, source_info),
    }
}

/// A matched dispatch model's propagations, against the synthetic function phase 1 named, each
/// with whether it is a deep read.
///
/// Phase 1 and phase 2 agree on that function by *name*, and `get_or_add_function` interns one
/// name to one id from either side. A signature phase 1 did not model -- because the strategy
/// is not `mixed`, because the source/sink guard refused it, or because it appears in no
/// import -- has no such function in the fact base, and `codegen_propagations` skips a function
/// it cannot find, so nothing else has to know which keys were used.
fn dispatch_propagations(
    matches: &ProgramModelMatches,
) -> impl Iterator<Item = (PropagationMatch, bool)> + '_ {
    matches.dispatch.iter().flat_map(|(key, model)| {
        let (Disposition::Model(ports) | Disposition::Inline(ports)) = &model.disposition else {
            return Vec::new();
        };
        let function = facts::Str::from(
            crate::codegen::synthetic_dispatch_function(&(
                key.0.as_ref().into(),
                key.1.as_ref().into(),
                key.2.as_ref().into(),
            ))
            .as_str(),
        );
        ports
            .iter()
            .map(|pair| {
                let propagation = PropagationMatch {
                    function,
                    dst: pair.dst,
                    src: pair.src,
                };
                (propagation, pair.deep)
            })
            .collect()
    })
}

// ---------------------------------------------------------------------------
// Propagations
// ---------------------------------------------------------------------------

/// Which summary table a propagation lands in.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Read {
    /// An ordinary copy, to `facts.summary`.
    Copy,
    /// A deep read, to `facts.deep_summary`.
    Deep,
}

/// Turns matched propagation models into `facts.summary` rows, or `facts.deep_summary` rows
/// for deep reads, and returns how many it emitted and how many it left out.
///
/// This is where a propagation's port paths enter `model_paths` -- the bucket that
/// concatenates with every program path -- so the port semantics documented for `propagation`
/// depend on the rows landing here rather than in `facts.paths`.
///
/// A row obeys the formal type of the parameter it writes, as a summary derived from a body does
/// (`isout`): one whose destination is no output of that formal is left out, so a write to the
/// whole value or the `#value` of a `SharedFields` formal does not reach the caller. A formal the
/// front end did not declare, such as a synthetic dispatch function's, is `Shared`.
fn codegen_propagations(
    propagations: &[PropagationMatch],
    read: Read,
    arg_arity: &HashMap<FunctionId, i16>,
    facts: &mut IndexFacts,
    source_info: &mut IndexSourceInfo,
) -> (usize, usize) {
    // The front end's types, before this function adds any; the last row of a key wins, as in
    // the query's `CompactGraph`.
    let declared: HashMap<(FunctionId, FlowVariable), FormalType> = facts
        .formal_param
        .iter()
        .map(|(f, v, ty)| ((*f, *v), *ty))
        .collect();
    let formal_type = |func_id: FunctionId, root: &Root| {
        root.as_formal().map(|i| {
            declared
                .get(&(func_id, FlowVariable::formal_index(i)))
                .copied()
                .unwrap_or(FormalType::Shared)
        })
    };
    let mut emitted = 0usize;
    let mut not_out = 0usize;
    for prop in propagations {
        log::trace!("{read:?} {prop:?}");
        let Some(func_id) = source_info
            .sites
            .get_function_id(facts::Function(prop.function))
        else {
            // Skip functions that don't occur in the facts. A model file names functions that
            // may or may not be in this project; that is not an error.
            continue;
        };
        let dst_roots = expand_port(&prop.dst, func_id, arg_arity);
        let src_roots = expand_port(&prop.src, func_id, arg_arity);
        // Ensure formal_param exists for the formals used in summaries: `locals` is seeded
        // from formals and the summary rule joins on them, so without these rows a modelled
        // function is silently lost. A global is no formal: it is a root by itself (S15).
        for root in dst_roots.iter().chain(&src_roots) {
            if let Some(i) = root.as_formal() {
                let v = FlowVariable::formal_index(i);
                if !declared.contains_key(&(func_id, v)) {
                    facts.formal_param.push((func_id, v, FormalType::Shared));
                }
            }
        }
        for dst_root in &dst_roots {
            let out =
                formal_type(func_id, dst_root).is_none_or(|ty| dst_root.isout(ty, &prop.dst.path));
            for src_root in &src_roots {
                // Only the identity copy is a no-op; `arg(0).f <- arg(0).g` is a real flow, and
                // so is `arg(0) <-* arg(0)`, which reads every path under `arg(0)`.
                if read == Read::Copy && dst_root == src_root && prop.dst.path == prop.src.path {
                    continue;
                }
                if !out {
                    log::debug!(
                        "model propagation {}: {}{} <- {}{} left out, no output of its formal",
                        prop.function,
                        dst_root,
                        prop.dst.path,
                        src_root,
                        prop.src.path
                    );
                    not_out += 1;
                    continue;
                }
                let row = (func_id, *dst_root, prop.dst.path, *src_root, prop.src.path);
                match read {
                    Read::Copy => facts.summary.push(row),
                    Read::Deep => facts.deep_summary.push(row),
                }
                emitted += 1;
            }
        }
    }
    (emitted, not_out)
}

/// The roots one model port denotes. `Argument(*)` is the only one that fans out, and it is
/// why this cannot run before every import is codegen'd.
fn expand_port(
    port: &ModelPort,
    func_id: FunctionId,
    arg_arity: &HashMap<FunctionId, i16>,
) -> Vec<Root> {
    use FormalIndexTypeTag::*;
    match port.tag {
        Index => vec![port.index.expect("an Index port carries one").into()],
        Return => vec![RETURN_INDEX.into()],
        Global(g) => vec![g.into()],
        AnyArgument => arg_arity
            .get(&func_id)
            .map(|n| (0..*n).map(|i| i.into()).collect())
            .unwrap_or_default(),
        // A local port (`Variable(name)`, `local(L)`) is valid only on a source or sink: the
        // JSON validator and the DSL checker both reject it on a propagation.
        Local => unreachable!("Variable(name) is not valid on a propagation port"),
    }
}

// ---------------------------------------------------------------------------
// Declared paths
// ---------------------------------------------------------------------------

/// Seeds user-declared paths (`access_paths`) into the initial indexer paths.
///
/// This registry exists because path *composition* past a bridge seam is exact-match only: a
/// pathful bridge composes with its callee's derived summary only where the summary's endpoints
/// land exactly on the port's `to_path`. The residues a deeper summary produces are fixpoint
/// output, so nothing can enumerate them -- but a user who knows the callee's summary shape can
/// name them by hand. Flows needing residues nobody declared are dropped, silently.
fn codegen_declared_paths(matches: &ProgramModelMatches, facts: &mut IndexFacts) -> usize {
    for path in &matches.declared_paths {
        facts.paths.push((*path,));
    }
    matches.declared_paths.len()
}

// ---------------------------------------------------------------------------
// Bridges
// ---------------------------------------------------------------------------

/// Emits the bridges the DSL engine grounded, and reports each.
///
/// Both sides are function names already: a DSL rule is grounded before its heads are
/// instantiated.
fn codegen_bridges(
    matches: &ProgramModelMatches,
    num_params: &HashMap<FunctionId, i16>,
    facts: &mut IndexFacts,
    source_info: &mut IndexSourceInfo,
) -> Vec<BridgeStats> {
    let mut stats = Vec::with_capacity(matches.resolved_bridges.len());
    for bridge in &matches.resolved_bridges {
        let (Some(a), Some(b)) = (
            source_info
                .sites
                .get_function_id(facts::Function(bridge.from)),
            source_info
                .sites
                .get_function_id(facts::Function(bridge.to)),
        ) else {
            log::warn!(
                "bridge {}: '{}' or '{}' is not in the fact base, so this pair is not bridged",
                bridge.provenance,
                bridge.from,
                bridge.to
            );
            stats.push(BridgeStats {
                provenance: bridge.provenance.clone(),
                from_matched: 1,
                to_matched: 1,
                pairs: 0,
            });
            continue;
        };
        // A bridge is a call (S15): it maps the written ports and nothing for globals, which
        // both sides already share (G5, G7).
        emit_bridge(bridge, a, b, num_params, facts, source_info);
        stats.push(BridgeStats {
            provenance: bridge.provenance.clone(),
            from_matched: 1,
            to_matched: 1,
            pairs: 1,
        });
    }
    stats
}

/// Emits the facts for one bridged pair `(a, b)`.
///
/// Read a port as *"the caller's `from` vertex is the callee's `to` vertex"*, and the emission
/// as the three steps that make that true: name the callee's parameter locally, wire the
/// caller's port to it, pass it.
fn emit_bridge(
    bridge: &ResolvedBridge,
    a: FunctionId,
    b: FunctionId,
    num_params: &HashMap<FunctionId, i16>,
    facts: &mut IndexFacts,
    source_info: &mut IndexSourceInfo,
) {
    let ports = &bridge.ports;
    let provenance = &bridge.provenance;
    // A *fresh* site. Call-argument pseudo-variables are keyed on the instruction id, so
    // reusing an existing site's id would alias its argument n to this bridge's argument n --
    // a spurious bidirectional flow between two unrelated arguments.
    //
    // The site gets no `source_map` entry: a synthetic site has no span, and the SARIF step
    // emitter returns early for a location-less site rather than inventing one. Attributing the
    // crossing to the stub's own declaration span is a scoped follow-up.
    let site = source_info.add_insn_site(a);
    let site: PackedInsnSiteId = site.try_into().expect("packing a fresh bridge site");
    facts.call.push((site, b));

    // A callee index collapses to a direct `actual_param` only when it carries exactly one
    // port, that port names the callee's parameter as a whole (`to_path` empty), and it flows
    // both ways. That is every JNI port, and the special case is what keeps the shipped JNI
    // fact shape byte-identical. Requiring the index to be *sole* matters: the temporary and a
    // direct row would both bind the same call-argument pseudo-variable whole, re-aliasing the
    // ports the temporary exists to keep apart.
    let mut port_count: HashMap<i16, usize> = HashMap::new();
    for port in ports {
        *port_count.entry(*port.to.index).or_default() += 1;
    }
    let collapses = |port: &PortPair| {
        port.to.path.is_empty()
            && port.direction == crate::models::Direction::Both
            && port_count.get(&*port.to.index).copied() == Some(1)
    };

    let mut temp_made: HashSet<i16> = HashSet::new();
    for port in ports {
        // Both sides get a `formal_param` row for every mapped port, trusting the model over
        // the recovered prototype. A bodyless stub has no formals at all; Ghidra gives a
        // function with no recovered prototype zero parameters. Emitting the row asserts the
        // parameter the model names, so an argument that crosses the bridge lands in the
        // callee's `Argument(n)` whatever the disassembler recovered. Side B's rows are a
        // cross-function emission: this loop walks side A's bridge and writes against `b` too.
        //
        // A synthesized formal nothing in the body reads is inert -- it produces a `locals`
        // seed and no flow beyond it -- which is precisely what withholding the row already
        // produces. The one visible side effect is that rows past `b`'s real arity feed
        // `compute_num_params`/`compute_arg_arity`, so a later `Argument(*)` source/sink model
        // on `b` expands over phantom parameters. Accepted as noise; the arity warning below is
        // what tells the author the prototype needs recovering.
        facts.formal_param.push((
            a,
            FlowVariable::formal_index(port.from.index),
            FormalType::Shared,
        ));
        facts.formal_param.push((
            b,
            FlowVariable::formal_index(port.to.index),
            FormalType::Shared,
        ));

        if collapses(port) {
            facts.actual_param.push((
                site,
                port.to.index,
                FlowVertex::new(FlowVariable::formal_index(port.from.index), port.from.path),
            ));
            continue;
        }

        // One temporary per distinct callee index, standing for that parameter as the callee
        // sees it. `actual_param` has one vertex column and no second path, so it cannot say
        // that the caller's port corresponds to a *sub-path* of the callee's parameter; the
        // temporary is what expresses it. Ports sharing a callee index are then separated by
        // field-sensitivity instead of collapsing onto one pseudo-variable and aliasing.
        let t = temp_for(bridge, port.to.index);
        if temp_made.insert(*port.to.index) {
            // The temporary IS the callee's parameter, so it is passed whole. It needs no
            // `formal_param` row of its own: `locals` seeds from formals and a temporary is a
            // conduit, not a source.
            facts.actual_param.push((
                site,
                port.to.index,
                FlowVertex::new(t, facts::Path::empty()),
            ));
        }

        // Every path here is literal: `from_path` on the caller's formal, `to_path` on the
        // temporary. Nothing is concatenated, so `program_paths` -- seeded from both endpoints
        // of every `assign` and every `actual_param` vertex -- registers them for free. There
        // is no `facts.paths` push anywhere in a bridge.
        let caller = FlowVertex::new(FlowVariable::formal_index(port.from.index), port.from.path);
        let callee = FlowVertex::new(t, port.to.path);
        // `assign` is keyed on the packed instruction site, from which the function is derived.
        // (The function-keyed shape is the persisted parquet form only.)
        if port.direction.inward() {
            facts.assign.push((site, callee, caller));
        }
        if port.direction.outward() {
            facts.assign.push((site, caller, callee));
        }
    }

    // An incomplete prototype is worth reporting -- as a warning, never as the reason a fact is
    // missing. The taint edge is emitted either way; this is what says how far it will actually
    // travel.
    let expected = ports
        .iter()
        .map(|p| *p.to.index)
        .filter(|i| *i >= 0)
        .max()
        .map_or(0, |highest| highest + 1);
    let recovered = num_params.get(&b).copied().unwrap_or(0);
    if recovered < expected {
        log::warn!(
            "bridge {provenance}: the callee has {recovered} recovered parameter(s) but the port \
             map names {expected}; the prototype is incomplete, so some argument(s) will not \
             flow past it"
        );
    }
}

/// The local standing for callee parameter `index` of `bridge`.
///
/// Keyed on the bridge's content, `(rule, callee, index)`, with no function or instruction id,
/// so two indexes of one program name it alike. A local is scoped to its caller, and the
/// emitter merges every port of one rule for one `(caller, callee)` into one bridge, so
/// `(rule, callee)` tells apart the bridges of one caller; the index tells apart its ports.
/// Two model files with one file name and a rule label in common, bridging the same pair,
/// share their temporaries, which merges their flows: less precise, never missing a flow.
fn temp_for(bridge: &ResolvedBridge, index: FormalIndex) -> FlowVariable {
    FlowVariable::local(facts::Str::from(
        format!("$bridge[{}]{}#{}", bridge.rule_name, bridge.to, *index).as_str(),
    ))
}

/// Unpacks a site the way the fact base does, for tests.
#[cfg(test)]
pub(crate) fn site_function(site: PackedInsnSiteId) -> FunctionId {
    crate::facts::InsnSiteId::try_from(site).unwrap().func_id
}

#[cfg(test)]
mod tests;
