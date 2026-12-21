/*!
Computes a compositional, global data flow graph.

# Input

[`IndexFacts`] is the input format. It is a flat, relational format. Generating this input format
requires mapping function names and instructions into instruction sites. An instruction site is a
globally unique ID for each instruction. It is composed of a function ID and an instruction ID
packed into a 64-bit integer. Instruction sites may also be associated with source info.
Generating facts is typically done with a mutable reference to [`IndexFacts`]. Generating IDs is
done with the help of the [`source_info::IndexSourceInfo`] API. The source info may be persisted,
but it is not used during indexing (only for fact generation).

The engine is the crate `ctadl-index-simple`, a port of the simple Hybrid Inlining design;
`ctadl_ascent::index_engine` calls it with an [`EngineInput`].

# Interned values

`Path`, `Str`, `CallTargetObject` and `CallDispatchKey` are 4-byte handles into process-wide
interners that never free. Before the fixpoint starts, building an index interns every `Path`,
`Str`, `CallTargetObject` and `CallDispatchKey` the rules can produce: the path set's members and
their splits ([`path_set`]) and `CallDispatchKey::c()`. The fixpoint only reads them, without a
lock. `profile.json` reports each interner's size, and how much they grew during the fixpoint.

*/

use std::path;
use std::sync::{Arc, LazyLock};

use ascent::ascent_run;
use ctadl_ir::cir::PathSegment;
use derive_builder::Builder;
use hashbrown::hash_map::HashMap;
use packed_struct::prelude::*;
use streaming_iterator::StreamingIterator;

use crate::error::{Error, ErrorContext};
use crate::facts::{
    CallDispatchKey, CallTargetObject, FlowVariable, FlowVariableKind, FlowVertex, FormalIndex,
    FormalType, FunctionId, GlobalId, IdMap, ImportId, InsnId, InsnSiteId, IntentKind,
    IntentPairKind, PackedInsnSiteId, Path, Root, Str,
};
use crate::index_engine::path_set::{PathSet, PathSetRef};

pub mod deep_counts;
pub mod dump;
pub mod path_set;
pub mod profile;
pub mod site;
pub mod source_info;
pub mod stop;

/// An assignment statement. The order is destination vertex then source vertex.
pub type AssignFlow = (PackedInsnSiteId, FlowVertex, FlowVertex);
/// A function's flow from root `src.p2` to root `dst.p1`: `(f, dst, p1, src, p2)`.
pub type FunctionSummary = (FunctionId, Root, Path, Root, Path);
/// A program-level flow between two global paths: `(dst, p1, src, p2)`.
pub type GlobalFlow = (GlobalId, Path, GlobalId, Path);

/// Program facts for indexing.
#[derive(Default, Debug, Clone, Builder)]
pub struct IndexFacts {
    /// A formal parameter is a parameter in the function's signature.
    #[builder(default)]
    pub formal_param: Vec<(FunctionId, FlowVariable, FormalType)>,
    /// An actual parameter is the value passed for an argument at a call site
    #[builder(default)]
    pub actual_param: Vec<(PackedInsnSiteId, FormalIndex, FlowVertex)>,
    /// Stores the call graph as a relation of call site to target function
    #[builder(default)]
    pub call: Vec<(PackedInsnSiteId, FunctionId)>,
    /// Assignments from source to destination vertices
    #[builder(default)]
    pub assign: Vec<AssignFlow>,
    /// A call target ([`CallTargetObject`]) stored at a vertex by an assignment.
    #[builder(default)]
    pub call_target_assign: Vec<(PackedInsnSiteId, FlowVertex, CallTargetObject)>,
    /// A string constant stored at a vertex by an assignment, store, or call argument.
    #[builder(default)]
    pub const_str_assign: Vec<(PackedInsnSiteId, FlowVertex, Str)>,
    /// Observed Java call sites: declared class, simple method name, descriptor.
    #[builder(default)]
    pub android_call_site: Vec<(PackedInsnSiteId, Str, Str, Str)>,
    /// An indirect / virtual call site awaiting resolution
    #[builder(default)]
    pub callee_info: Vec<(PackedInsnSiteId, FlowVertex, CallDispatchKey)>,
    /// How a stored call target ([`CallTargetObject`]) resolves, under a given
    /// [`CallDispatchKey`], to a concrete callee.
    #[builder(default)]
    pub callee_resolvents: Vec<(CallTargetObject, CallDispatchKey, FunctionId)>,
    #[builder(default)]
    pub summary: Vec<FunctionSummary>,
    /// Deep summaries `(f, dst, p1, src, p2)`: `dst.p1` gets the labels of every location
    /// under `src.p2`. Never part of `summary`.
    #[builder(default)]
    pub deep_summary: Vec<FunctionSummary>,
    #[builder(default)]
    pub paths: Vec<(Path,)>,
    #[builder(default)]
    pub intent_send: Vec<(FunctionId, InsnId, InsnId, FormalIndex, IntentKind)>,
    #[builder(default)]
    pub intent_filter: Vec<(Str, Str, IntentKind, FunctionId)>,
    #[builder(default)]
    pub intent_component: Vec<(Str, IntentKind, FunctionId)>,
    #[builder(default)]
    pub external_function: Vec<(FunctionId,)>,
    /// The project's globals, as [`crate::facts::schema::globals::Record`] rows.
    #[builder(default)]
    pub globals: Vec<(GlobalId, ImportId, Option<::source_info::FileSpanId>)>,
    /// Program-level flows between global paths loaded from a `--summary` project, seeded
    /// as edges of [`crate::facts::GLOBAL_FRAME`].
    #[builder(default)]
    pub global_flow: Vec<GlobalFlow>,
}

impl IndexFacts {
    /// Saves the `formal_param`, `actual_param`, `call`, `call_target_assign`, `callee_info`,
    /// `callee_resolvents`, `external_function` and `globals` members. The others aren't saved because
    /// they are computed as part of an [`IndexResult`].
    ///
    /// Borrows `self`: only the tuples serialized here are cloned, and the rest of the fact
    /// base (dominated by `assign`, which isn't written) is not copied.
    pub fn try_save<P: AsRef<path::Path>>(&self, dir: P) -> Result<(), Error> {
        use crate::facts::schema::*;
        formal_param::try_save(
            &dir,
            self.formal_param.iter().map(|(func_id, var, ty)| {
                let Some(i) = var.as_formal() else {
                    panic!("formal_param variable is not a formal")
                };
                (*func_id, i, *ty)
            }),
        )?;
        actual_param::try_save(
            &dir,
            self.actual_param
                .iter()
                .map(|(site_id, formal_index, vertex)| {
                    let InsnSiteId { func_id, insn_id } =
                        InsnSiteId::unpack_from_slice(&**site_id).unwrap();
                    let FlowVertex(variable, path, ..) = vertex;
                    (func_id, insn_id, *formal_index, *variable, *path)
                }),
        )?;
        call::try_save(
            &dir,
            self.call.iter().map(|(site_id, target)| {
                let InsnSiteId { func_id, insn_id } =
                    InsnSiteId::unpack_from_slice(&**site_id).unwrap();
                (func_id, insn_id, *target)
            }),
        )?;
        call_target_assign::try_save(
            &dir,
            self.call_target_assign
                .iter()
                .map(|(site_id, vertex, target)| {
                    let InsnSiteId { func_id, insn_id } =
                        InsnSiteId::unpack_from_slice(&**site_id).unwrap();
                    let FlowVertex(variable, path, ..) = vertex;
                    (func_id, insn_id, *variable, *path, *target)
                }),
        )?;
        callee_info::try_save(
            &dir,
            self.callee_info
                .iter()
                .map(|(site_id, vertex, dispatch_key)| {
                    let InsnSiteId { func_id, insn_id } =
                        InsnSiteId::unpack_from_slice(&**site_id).unwrap();
                    let FlowVertex(variable, path, ..) = vertex;
                    (func_id, insn_id, *variable, *path, *dispatch_key)
                }),
        )?;
        callee_resolvents::try_save(&dir, self.callee_resolvents.iter().cloned())?;
        external_function::try_save(&dir, self.external_function.iter().copied())?;
        globals::try_save(&dir, self.globals.iter().copied())?;
        Ok(())
    }

    /// Loads the members saved by [`IndexFacts::try_save`].
    pub fn try_load<P: AsRef<path::Path>>(dir: P) -> Result<Self, Error> {
        use crate::facts::schema::*;
        let mut builder = IndexFactsBuilder::default();
        builder
            .formal_param(
                formal_param::try_load(&dir)?
                    .into_iter()
                    .map(|(func_id, i, ty)| {
                        let var = FlowVariable::formal_index(i);
                        (func_id, var, ty)
                    })
                    .collect(),
            )
            .actual_param(
                actual_param::try_load(&dir)?
                    .into_iter()
                    .map(|(func_id, insn_id, formal_index, variable, path)| {
                        let site_id = InsnSiteId { func_id, insn_id };
                        (
                            site_id.try_into().expect("error packing site_id"),
                            formal_index,
                            FlowVertex::new(variable, path),
                        )
                    })
                    .collect(),
            )
            .call(
                call::try_load(&dir)?
                    .into_iter()
                    .map(|(func_id, insn_id, target)| {
                        let site_id = InsnSiteId { func_id, insn_id };
                        (site_id.try_into().expect("error packing site_id"), target)
                    })
                    .collect(),
            )
            .call_target_assign(
                call_target_assign::try_load(&dir)?
                    .into_iter()
                    .map(|(func_id, insn_id, variable, path, target)| {
                        let site_id = InsnSiteId { func_id, insn_id };
                        (
                            site_id.try_into().expect("error packing site_id"),
                            FlowVertex::new(variable, path),
                            target,
                        )
                    })
                    .collect(),
            )
            .callee_info(
                callee_info::try_load(&dir)?
                    .into_iter()
                    .map(|(func_id, insn_id, variable, path, context)| {
                        let site_id = InsnSiteId { func_id, insn_id };
                        (
                            site_id.try_into().expect("error packing site_id"),
                            FlowVertex::new(variable, path),
                            context,
                        )
                    })
                    .collect(),
            )
            .callee_resolvents(callee_resolvents::try_load(&dir)?)
            .external_function(external_function::try_load(&dir)?)
            .globals(globals::try_load(&dir)?);
        Ok(builder.build().unwrap())
    }

    /// The number of globals each import declares, and the globals more than one import
    /// declares.
    pub fn global_declarations(
        &self,
    ) -> (
        std::collections::BTreeMap<ImportId, usize>,
        Vec<(GlobalId, Vec<ImportId>)>,
    ) {
        let mut per_import: std::collections::BTreeMap<ImportId, usize> = Default::default();
        let mut by_global: HashMap<GlobalId, Vec<ImportId>> = HashMap::new();
        for (g, import, _) in &self.globals {
            let imports = by_global.entry(*g).or_default();
            if !imports.contains(import) {
                imports.push(*import);
                *per_import.entry(*import).or_default() += 1;
            }
        }
        let mut shared: Vec<_> = by_global.into_iter().filter(|(_, i)| i.len() > 1).collect();
        shared.sort_unstable_by(|a, b| a.0.content_cmp(&b.0));
        (per_import, shared)
    }

    /// Computes the number of parameters for each function found
    pub fn compute_num_params(&self) -> HashMap<FunctionId, i16> {
        let mut func_num_params: HashMap<FunctionId, i16> = HashMap::new();
        for (func, var, _) in self.formal_param.iter() {
            let i: i16 = match var.kind() {
                FlowVariableKind::Formal(i) => *i,
                _ => continue,
            };
            func_num_params
                .entry(*func)
                .and_modify(|m| *m = (*m).max(i + 1))
                .or_insert(i + 1);
        }
        func_num_params
    }

    /// Like [`Self::compute_num_params`], but widens each function's arity to the
    /// maximum *actual* argument index passed at any of its call sites (unioned
    /// with the declared formals). This lets `AnyArgument` ("*") range over the
    /// arguments actually passed -- including variadic arguments, which have no
    /// declared formal -- rather than the callee's fixed signature. Matching on
    /// actuals (not formals) is what makes a model like `sprintf: Argument(*) ->
    /// Argument(0)` cover the variadic command-string pieces.
    pub fn compute_arg_arity(&self) -> HashMap<FunctionId, i16> {
        let mut arity = self.compute_num_params();
        // call site -> target function
        let mut target: HashMap<PackedInsnSiteId, FunctionId> = HashMap::new();
        for (site, func) in self.call.iter() {
            target.insert(*site, *func);
        }
        for (site, idx, _) in self.actual_param.iter() {
            let i: i16 = **idx;
            if i < 0 {
                // negative indices are sentinels (globals/return), not arg positions
                continue;
            }
            if let Some(func) = target.get(site) {
                arity
                    .entry(*func)
                    .and_modify(|m| *m = (*m).max(i + 1))
                    .or_insert(i + 1);
            }
        }
        arity
    }
}

#[derive(Debug, Clone, Default, Builder, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct IndexConfig {
    /// When set, every program path `p` also admits `p.deref`, as if a loaded summary mentioned
    /// `.deref`.
    pub deref_paths: bool,
    /// The fixpoint's wall-clock limit. `None` falls back to `CTADL_INDEX_TIMEOUT_SECS`, and
    /// without it the fixpoint runs to the end. See [`EngineInput::new`].
    pub index_timeout: Option<std::time::Duration>,
    /// A limit in bytes on the process's memory footprint ([`footprint_bytes`]), checked where
    /// the time limit is, between iterations. A run stops at the first check at or over it, so
    /// this bounds where the fixpoint stops, not the run's peak. `None` is no limit.
    pub index_memory_limit: Option<u64>,
    /// Test only: a run that reaches its fixpoint is treated as stopped, so it counts each
    /// function's `points` rows, and a function needs only this many rows to be heavy. See
    /// [`heavy_functions`].
    #[doc(hidden)]
    pub force_partial: Option<usize>,
    /// The engine that runs the fixpoint. Its default is read from [`Engine::ENV_VAR`].
    pub engine: Engine,
    /// The threads the fixpoint runs on. `0` or `1` runs it serially; more runs it on
    /// Ascent's parallel backend.
    pub fixpoint_threads: usize,
    /// How the engine represents the conditions under which a fact holds.
    pub cond_mode: CondMode,
}

/// How the index engine represents the conditions under which a fact holds (`--conds`).
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CondMode {
    /// Every minimal alternative, a disjunction of conjunctions of guards: exact.
    #[default]
    Dnf,
    /// At most one conjunction per fact, alternatives merged into it: an over-approximation
    /// that loses correlations between guards, so it can derive flows DNF does not.
    Cartesian,
}

impl CondMode {
    /// The mode's name, as `--conds` spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            CondMode::Dnf => "dnf",
            CondMode::Cartesian => "cartesian",
        }
    }
}

impl std::fmt::Display for CondMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The index engine that runs the fixpoint. The simple engine is the only one.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum Engine {
    Simple,
}

impl Engine {
    /// The variable that sets the default engine: `simple`, its only value.
    pub const ENV_VAR: &'static str = "CTADL_INDEX_ENGINE";

    /// The engine's name, as `--index-engine` and [`Engine::ENV_VAR`] spell it.
    pub fn as_str(self) -> &'static str {
        match self {
            Engine::Simple => "simple",
        }
    }

    /// The engine [`Engine::ENV_VAR`] names, `simple` when it is unset or empty.
    ///
    /// # Errors
    ///
    /// If the variable is set to anything else, or is not Unicode.
    pub fn from_env() -> Result<Engine, String> {
        match std::env::var(Self::ENV_VAR) {
            Err(std::env::VarError::NotPresent) => Ok(Engine::Simple),
            Err(std::env::VarError::NotUnicode(v)) => {
                Err(format!("{}: expected `simple`, not {v:?}", Self::ENV_VAR))
            }
            Ok(v) if v.is_empty() => Ok(Engine::Simple),
            Ok(v) => v
                .parse()
                .map_err(|e: String| format!("{}: {e}", Self::ENV_VAR)),
        }
    }
}

/// [`Engine::from_env`].
///
/// # Panics
///
/// If [`Engine::ENV_VAR`] names no engine.
impl Default for Engine {
    fn default() -> Self {
        Engine::from_env().unwrap_or_else(|e| panic!("{e}"))
    }
}

impl std::str::FromStr for Engine {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "simple" => Ok(Engine::Simple),
            _ => Err(format!("expected `simple`, not {s:?}")),
        }
    }
}

impl std::fmt::Display for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What an index run derived, by count. The `*_points` fields count the engine's points-to
/// relation, `points`.
#[derive(Debug, Clone, Default)]
pub struct IndexStats {
    pub profile: profile::IndexProfile,
    pub initial_assign: usize,
    /// The rows of the saved `assign` table.
    pub final_assign_like: usize,
    pub initial_formals: usize,
    /// The points-to rows that hold always.
    pub final_points: usize,
    pub initial_call_target_assign: usize,
    pub initial_callee_info: usize,
    pub final_resolved_call: usize,
    pub initial_summary: usize,
    pub final_summary: usize,
    /// The rows of `resolve`, `demand` and `raw`: the engine's decisions, demanded paths and
    /// raw facts.
    pub final_resolve: usize,
    pub final_demand: usize,
    pub final_raw: usize,
    pub num_functions: usize,
    pub num_variables: usize,
    /// Distinct `(function, variable)` that are the subject of a points-to row that holds
    /// always. Bounded above by `num_variables`.
    pub reached_variables: usize,
    /// The rows of `edge`, `points` and `pub_edge` (the source of `summary`) that hold only
    /// under a condition, not always.
    pub conditional_edge: usize,
    pub conditional_points: usize,
    pub conditional_summary: usize,
    /// The functions holding the most points-to rows when the run stopped. Empty when it reached
    /// its fixpoint. See [`heavy_functions`].
    pub heavy_functions: Vec<HeavyFunction>,
    /// Every points-to row when the run stopped, the global frame's included; 0 when it reached
    /// its fixpoint.
    pub points_total: usize,
    /// The largest share of the points-to rows one function held when the run stopped, in
    /// percent rounded down. `None` when it reached its fixpoint, or no function but the global
    /// frame had a row.
    pub top_share_percent: Option<u32>,
}

/// A function that held a large share of the points-to rows when the run stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeavyFunction {
    pub function: FunctionId,
    pub name: String,
    pub rows: usize,
}

/// The least share of the points-to rows, in percent, that makes a function heavy.
pub const HEAVY_SHARE_PERCENT: usize = 25;
/// The fewest points-to rows that make a function heavy.
pub const HEAVY_MIN_ROWS: usize = 1_000_000;
/// The most heavy functions reported. At a quarter share no more than four can be heavy.
pub const MAX_HEAVY_FUNCTIONS: usize = 5;

/// The `points` rows of each function.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FunctionRows {
    /// Indexed by function id, which [`IdMap`] hands out densely.
    by_id: Vec<usize>,
    /// The rows of [`GLOBAL_FRAME`](crate::facts::GLOBAL_FRAME), whose id is the largest a
    /// function can have and too large to index `by_id`.
    global_frame: usize,
}

impl FunctionRows {
    /// No rows, with room for the ids below `functions`.
    pub fn with_functions(functions: usize) -> Self {
        Self {
            by_id: vec![0; functions],
            global_frame: 0,
        }
    }

    pub fn add(&mut self, f: FunctionId, rows: usize) {
        if f == crate::facts::GLOBAL_FRAME {
            self.global_frame += rows;
            return;
        }
        let i = f.id as usize;
        if i >= self.by_id.len() {
            self.by_id.resize(i + 1, 0);
        }
        self.by_id[i] += rows;
    }

    /// Every row, the global frame's included.
    pub fn total(&self) -> usize {
        self.by_id.iter().sum::<usize>() + self.global_frame
    }
}

/// What [`heavy_functions`] finds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeavyFunctions {
    /// Most rows first, then lowest id.
    pub functions: Vec<(FunctionId, usize)>,
    /// The largest share one function holds, in percent rounded down; `None` when no function
    /// but the global frame has a row.
    pub top_share_percent: Option<u32>,
}

/// The functions holding at least [`HEAVY_SHARE_PERCENT`] of all `rows` and at least `min_rows`
/// rows, at most [`MAX_HEAVY_FUNCTIONS`] of them. The global frame counts in the total but is
/// never reported: no model can skip it.
pub fn heavy_functions(rows: &FunctionRows, min_rows: usize) -> HeavyFunctions {
    let total = rows.total();
    let percent = |n: usize| (n as u128 * 100 / total as u128) as u32;
    let mut by_rows: Vec<(FunctionId, usize)> = rows
        .by_id
        .iter()
        .enumerate()
        .filter(|&(_, &n)| n > 0)
        .map(|(i, &n)| (FunctionId::new(i as u32), n))
        .collect();
    by_rows.sort_unstable_by_key(|&(f, n)| (std::cmp::Reverse(n), f.id));
    let top_share_percent = by_rows.first().map(|&(_, n)| percent(n));
    by_rows.retain(|&(_, n)| {
        n >= min_rows && n as u128 * 100 >= total as u128 * HEAVY_SHARE_PERCENT as u128
    });
    by_rows.truncate(MAX_HEAVY_FUNCTIONS);
    HeavyFunctions {
        functions: by_rows,
        top_share_percent,
    }
}

impl IndexStats {
    pub fn log(&self) {
        let ratio =
            |final_val: usize, initial_val: usize| (final_val as f64) / (initial_val.max(1) as f64);

        log::debug!(
            "relation increase: assign: {:.2} ({}/{})",
            ratio(self.final_assign_like, self.initial_assign),
            self.final_assign_like,
            self.initial_assign
        );
        log::debug!(
            "relation increase: points: {}, {} formals, {:.2} reached per formal, {:.1}% of variables reached ({}/{}), {:.2} rows per variable",
            self.final_points,
            self.initial_formals,
            ratio(self.final_points, self.initial_formals),
            100.0 * ratio(self.reached_variables, self.num_variables),
            self.reached_variables,
            self.num_variables,
            ratio(self.final_points, self.num_variables)
        );
        log::debug!(
            "call resolution: {} (site, target) pair(s) over {} indirect call site(s)",
            self.final_resolved_call,
            self.initial_callee_info
        );
        log::debug!(
            "relation increase: summary: {:.2} ({}/{}) (ratio over num_functions)",
            ratio(self.final_summary, self.num_functions),
            self.final_summary,
            self.num_functions
        );
        log::debug!(
            "hybrid inlining: resolve: {}, demand: {}, raw: {}, conditional edge: {}, conditional points: {:.2} ({}/{}) (ratio over final points), conditional pub_edge: {}",
            self.final_resolve,
            self.final_demand,
            self.final_raw,
            self.conditional_edge,
            ratio(self.conditional_points, self.final_points),
            self.conditional_points,
            self.final_points,
            self.conditional_summary
        );
        let w = &self.profile.conds_work;
        log::debug!(
            "conds work: and: {} calls, memo {} hits, {} misses, {} lost stores; joins: {}; cartesian merges: {}",
            w.and_calls,
            w.and_memo_hits,
            w.and_memo_misses,
            w.and_memo_lost_stores,
            w.joins,
            w.cartesian_merges
        );
    }
}

#[derive(Debug, Clone)]
/// What an index engine derives that the index saves, and how the run went.
pub struct IndexResult {
    /// Summary goes from formal parameter index to formal ret index.
    pub summary: Vec<FunctionSummary>,
    pub assign_like: Vec<(FunctionId, FlowVariable, Path, FlowVariable, Path)>,
    pub resolved_call: Vec<(FunctionId, InsnId, FunctionId)>,
    pub intent_pair: Vec<(FunctionId, InsnId, FunctionId, IntentPairKind)>,
    pub paths: Vec<(Path,)>,
    pub external_function: Vec<(FunctionId,)>,
    pub global_flow: Vec<GlobalFlow>,
    /// The deep summaries, the input ones and the derived ones. Distinct.
    pub deep_summary: Vec<FunctionSummary>,
    /// The deep sites without their ids, `(f, y, d, x, key)`: `y.d` gets the labels of every
    /// location under `x.key`. Distinct.
    pub deep_assign: Vec<AssignLikeRow>,
    /// The flows that hold only under a condition, a row per disjunct.
    pub cond_edge: Vec<crate::facts::schema::cond_edge::Record>,
    /// The call decisions that hold only under a condition, a row per disjunct.
    pub cond_call: Vec<crate::facts::schema::cond_call::Record>,
    /// The guards of every condition the other three tables name.
    pub cond_guard: Vec<crate::facts::schema::cond_guard::Record>,
    /// How each call meets its callee's guards.
    pub settle: Vec<crate::facts::schema::settle::Record>,
    pub stats: IndexStats,
}

impl IndexResult {
    pub fn try_save<P: AsRef<path::Path>>(self, dir: P) -> Result<(), Error> {
        use crate::facts::schema::*;
        // `[mem cp]` around each table's serialize: the fixpoint's own checkpoints stop at
        // `ascent_run returned`, but on path-heavy targets the true peak is
        // here, in the parquet writer, not in the fixpoint. Report row counts too so peak
        // bytes can be attributed to a specific table.
        log::debug!(
            "[mem cp] result.try_save start (summary={} assign_like={} paths={} ext={} deep_summary={} deep_assign={}): {:.1} MB",
            self.summary.len(),
            self.assign_like.len(),
            self.paths.len(),
            self.external_function.len(),
            self.deep_summary.len(),
            self.deep_assign.len(),
            phys_footprint_mb()
        );
        summary::try_save(&dir, self.summary)?;
        log::debug!(
            "[mem cp]   after summary::try_save: {:.1} MB",
            phys_footprint_mb()
        );
        let assign_like_rows = self.assign_like.len();
        assign::try_save(&dir, self.assign_like)?;
        log::debug!(
            "[mem cp]   after assign::try_save ({} rows): {:.1} MB",
            assign_like_rows,
            phys_footprint_mb()
        );
        let paths_rows = self.paths.len();
        paths::try_save(&dir, self.paths)?;
        log::debug!(
            "[mem cp]   after paths::try_save ({} rows): {:.1} MB",
            paths_rows,
            phys_footprint_mb()
        );
        external_function::try_save(&dir, self.external_function)?;
        global_flow::try_save(&dir, self.global_flow)?;
        resolved_call::try_save(&dir, self.resolved_call)?;
        intent_pair::try_save(&dir, self.intent_pair)?;
        // Written even when empty: the directory is not cleared between runs, so a skipped
        // write could leave an earlier run's rows behind.
        deep_summary::try_save(&dir, self.deep_summary)?;
        deep_assign::try_save(&dir, self.deep_assign)?;
        cond_edge::try_save(&dir, self.cond_edge)?;
        cond_call::try_save(&dir, self.cond_call)?;
        cond_guard::try_save(&dir, self.cond_guard)?;
        settle::try_save(&dir, self.settle)?;
        // After the tables, so the sizes include anything writing them interned.
        let mut profile = self.stats.profile;
        profile.memory.read_interned();
        profile.peak_footprint_bytes = peak_footprint_bytes();
        let profile_path = dir.as_ref().join(profile::PROFILE_FILE);
        let file = std::fs::File::create(&profile_path)
            .err_context(|| format!("creating {}", profile_path.display()))?;
        serde_json::to_writer_pretty(std::io::BufWriter::new(file), &profile)
            .err_context(|| format!("writing {}", profile_path.display()))?;
        log::debug!(
            "[mem cp] result.try_save done: {:.1} MB",
            phys_footprint_mb()
        );
        Ok(())
    }

    pub fn try_load<P: AsRef<path::Path>>(dir: P) -> Result<Self, Error> {
        use crate::facts::schema::*;
        let summary = summary::try_load(&dir)?;
        let assign_like = assign::try_load(&dir)?;
        let paths = paths::try_load(&dir)?;
        let external_function = external_function::try_load(&dir)?;
        let resolved_call = resolved_call::try_load(&dir)?;
        let intent_pair = intent_pair::try_load(&dir)?;
        let global_flow = global_flow::try_load(&dir)?;
        let deep_summary = deep_summary::try_load_or_empty(&dir)?;
        let deep_assign = deep_assign::try_load_or_empty(&dir)?;
        let cond_edge = cond_edge::try_load(&dir)?;
        let cond_call = cond_call::try_load(&dir)?;
        let cond_guard = cond_guard::try_load(&dir)?;
        let settle = settle::try_load(&dir)?;
        let result = IndexResult {
            summary,
            assign_like,
            resolved_call,
            intent_pair,
            paths,
            external_function,
            global_flow,
            deep_summary,
            deep_assign,
            cond_edge,
            cond_call,
            cond_guard,
            settle,
            stats: IndexStats::default(),
        };
        result.check_conditions()?;
        Ok(result)
    }

    /// Checks design D1's invariants on the conditional tables: every condition id that
    /// `cond_edge`, `cond_call` or `settle` names has `cond_guard` rows, so a missing row is an
    /// error and never `true` (written only as a null `settle.cond_id`); a condition's `guard`
    /// numbers are `0..n`; and the rows of one guard agree on its function, kind and access
    /// path, differing only in their outcomes.
    pub fn check_conditions(&self) -> Result<(), Error> {
        use crate::facts::CondId;
        use crate::facts::schema::*;
        use hashbrown::hash_map::Entry;
        let corrupt = |column: &str, what: String| Error::CorruptColumn {
            column: column.to_string(),
            what: format!(
                "{what}\nthis index was written by an incompatible build; re-run `ctadl index`"
            ),
        };
        let mut guards: HashMap<CondId, HashMap<u32, (FunctionId, _, FlowVariable, Path)>> =
            HashMap::new();
        for &(f, c, g, kind, var, path, ..) in &self.cond_guard {
            match guards.entry(c).or_default().entry(g) {
                Entry::Occupied(o) if *o.get() != (f, kind, var, path) => {
                    return Err(corrupt(
                        "guard",
                        format!(
                            "guard {g} of condition {} in {} is over two access paths",
                            c.0,
                            cond_guard::FILENAME
                        ),
                    ));
                }
                Entry::Occupied(_) => {}
                Entry::Vacant(v) => {
                    v.insert((f, kind, var, path));
                }
            }
        }
        for (c, gs) in &guards {
            if let Some(g) = (0..gs.len() as u32).find(|g| !gs.contains_key(g)) {
                return Err(corrupt(
                    "guard",
                    format!(
                        "condition {} in {} has {} guards but no guard {g}",
                        c.0,
                        cond_guard::FILENAME,
                        gs.len()
                    ),
                ));
            }
        }
        let named = self
            .cond_edge
            .iter()
            .map(|r| (r.5, cond_edge::FILENAME))
            .chain(self.cond_call.iter().map(|r| (r.3, cond_call::FILENAME)))
            .chain(self.settle.iter().flat_map(|r| {
                [Some(r.2), r.3, r.4]
                    .into_iter()
                    .flatten()
                    .map(|c| (c, settle::FILENAME))
            }));
        for (c, table) in named {
            if !guards.contains_key(&c) {
                return Err(corrupt(
                    "cond_id",
                    format!(
                        "condition {}, named in {table}, is not in {}",
                        c.0,
                        cond_guard::FILENAME
                    ),
                ));
            }
        }
        Ok(())
    }
}

impl std::fmt::Display for IndexResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.display(None).fmt(f)
    }
}

/// The name of `f` in `id_map`, or `"unknown"` when there is no map or `f` is not in it.
pub fn func_name(id_map: Option<&IdMap>, f: FunctionId) -> &str {
    id_map
        .and_then(|m| m.get_function(f))
        .map(|f| f.0.as_ref())
        .unwrap_or("unknown")
}

/// `v` followed by `p` in dot notation, with a local variable shown by its name.
pub fn vertex_str(v: &FlowVariable, p: &Path) -> String {
    let var_str = if let Some(name) = v.as_local() {
        name.to_string()
    } else {
        format!("{}", v)
    };
    format!("{}{}", var_str, p.to_dot_string())
}

pub struct IndexResultDisplay<'a> {
    result: &'a IndexResult,
    id_map: Option<&'a IdMap>,
}

impl<'a> std::fmt::Display for IndexResultDisplay<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "Summary:")?;
        for s in &self.result.summary {
            if let Some(id_map) = self.id_map {
                writeln!(f, "{}({}): {:?}", func_name(Some(id_map), s.0), s.0.id, s)?;
            } else {
                writeln!(f, "{:?}", s)?;
            }
        }
        writeln!(f, "\nAssign-like:")?;
        for (func_id, dest_var, dest_path, src_var, src_path) in &self.result.assign_like {
            let dest_str = vertex_str(dest_var, dest_path);
            let src_str = vertex_str(src_var, src_path);

            let name = func_name(self.id_map, *func_id);

            writeln!(f, "{}({}): {} = {}", name, func_id.id, dest_str, src_str)?;
        }
        writeln!(f, "\nPaths:")?;
        for (p,) in &self.result.paths {
            writeln!(f, "{}", p)?;
        }
        Ok(())
    }
}

impl IndexResult {
    /// The final call graph: `call`, the pre-fixpoint relation codegen emitted, plus every call
    /// the fixpoint resolved or derived (virtual dispatch, Android intent pairings).
    pub fn final_call(
        &self,
        call: &[(PackedInsnSiteId, FunctionId)],
    ) -> Vec<(PackedInsnSiteId, FunctionId)> {
        call.iter()
            .copied()
            .chain(self.resolved_call.iter().map(|(func_id, insn_id, target)| {
                (
                    PackedInsnSiteId::try_from_parts(*func_id, *insn_id).unwrap(),
                    *target,
                )
            }))
            .collect()
    }

    /// The callees in `final_call` with neither a body nor a model. A function has no body when
    /// it is declared without one (`external_function`) or not declared at all (`declared` holds
    /// the functions with a `formal_param` row); it has no model when it has neither a `summary`
    /// nor a `deep_summary` row.
    pub fn bodiless_callees(
        &self,
        final_call: &[(PackedInsnSiteId, FunctionId)],
        declared: &std::collections::BTreeSet<FunctionId>,
    ) -> std::collections::BTreeSet<FunctionId> {
        let external: std::collections::BTreeSet<FunctionId> =
            self.external_function.iter().map(|(f,)| *f).collect();
        let summarized: std::collections::BTreeSet<FunctionId> = self
            .summary
            .iter()
            .chain(&self.deep_summary)
            .map(|(f, ..)| *f)
            .collect();
        final_call
            .iter()
            .map(|(_, callee)| *callee)
            .filter(|callee| {
                (external.contains(callee) || !declared.contains(callee))
                    && !summarized.contains(callee)
            })
            .collect()
    }

    pub fn display<'a>(&'a self, id_map: Option<&'a IdMap>) -> IndexResultDisplay<'a> {
        IndexResultDisplay {
            result: self,
            id_map,
        }
    }
}

/// One relation's rows, streamed.
pub trait Rows<Row> {
    fn len(&self) -> usize;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Stream the rows, each borrowed for as long as it is looked at.
    fn stream(&self) -> Box<dyn StreamingIterator<Item = Row> + '_>;
}

impl<Row> Rows<Row> for Vec<Row> {
    fn len(&self) -> usize {
        self.as_slice().len()
    }

    fn stream(&self) -> Box<dyn StreamingIterator<Item = Row> + '_> {
        Box::new(streaming_iterator::convert_ref(self.as_slice().iter()))
    }
}

/// The rows of `rows`, each once, in their first order: Ascent keeps a seeded relation's field as
/// given, and a lattice row seeded twice stays twice.
pub fn distinct_seed<Row: Copy + Eq + std::hash::Hash>(
    rows: impl Iterator<Item = Row>,
) -> Vec<Row> {
    let mut seen = hashbrown::HashSet::new();
    rows.filter(move |r| seen.insert(*r)).collect()
}

/// The edges of the global frame: the program-level flows between global paths.
pub fn global_flow_rows(assign_like: &[AssignLikeRow]) -> Vec<GlobalFlow> {
    assign_like
        .iter()
        .filter(|(f, ..)| *f == crate::facts::GLOBAL_FRAME)
        .filter_map(|(_, v1, p1, v2, p2)| Some((v1.as_global()?, *p1, v2.as_global()?, *p2)))
        .collect()
}

/// The rows of `rows`, each once: a seeded relation keeps a row given twice.
pub fn distinct_rows<'a, T: Copy + Eq + std::hash::Hash + 'a>(
    rows: impl Iterator<Item = &'a T>,
) -> Vec<T> {
    let rows: hashbrown::HashSet<T> = rows.copied().collect();
    rows.into_iter().collect()
}

/// The largest number of distinct sites, deep-read destinations `y.d`, in one function.
pub fn max_sites_per_function<'a>(deep_assign: impl Iterator<Item = &'a AssignLikeRow>) -> usize {
    let mut per: HashMap<FunctionId, hashbrown::HashSet<(FlowVariable, Path)>> = HashMap::new();
    for &(f, y, d, ..) in deep_assign {
        per.entry(f).or_default().insert((y, d));
    }
    per.values().map(|s| s.len()).max().unwrap_or(0)
}

pub type AssignLikeRow = (FunctionId, FlowVariable, Path, FlowVariable, Path);

/// Reads this process's current memory footprint in bytes: on macOS its `phys_footprint` (the
/// same number Activity Monitor's "Memory" column and `footprint(1)` report), on Linux its
/// anonymous memory plus swap (`anon_plus_swap_bytes`). Neither counts file-backed pages. `None`
/// on other platforms or on error.
/// Every reading also raises [`peak_footprint_bytes`].
pub fn footprint_bytes() -> Option<u64> {
    let bytes = read_footprint_bytes()?;
    PEAK_FOOTPRINT.fetch_max(bytes, std::sync::atomic::Ordering::Relaxed);
    Some(bytes)
}

#[cfg(target_os = "macos")]
fn read_footprint_bytes() -> Option<u64> {
    // SAFETY: `proc_pid_rusage` fills a caller-provided `rusage_info_v2` for our own pid. The C
    // API takes `rusage_info_t *` (== `void **`); per the header contract we pass our struct
    // pointer reinterpret-cast to that type (NOT the address of a local `void*` — that double
    // indirection writes past the stack and leaves the struct zeroed).
    unsafe {
        let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
        let rc = libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V2,
            info.as_mut_ptr() as *mut libc::rusage_info_t,
        );
        (rc == 0).then(|| info.assume_init().ri_phys_footprint)
    }
}
#[cfg(target_os = "linux")]
fn read_footprint_bytes() -> Option<u64> {
    anon_plus_swap_bytes(&std::fs::read_to_string("/proc/self/status").ok()?)
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn read_footprint_bytes() -> Option<u64> {
    None
}

/// [`footprint_bytes`] in MB, or -1.0 where there is none. Used for the `[mem cp]` derivation
/// checkpoints so we can attribute the pre-fixpoint memory spike to the individual transient
/// buffers in-process (an external sampler can't see sub-second phases).
pub fn phys_footprint_mb() -> f64 {
    footprint_bytes().map_or(-1.0, |bytes| bytes as f64 / (1024.0 * 1024.0))
}

/// The highest [`footprint_bytes`] reading so far; 0 before the first.
static PEAK_FOOTPRINT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How often the thread that [`watch_peak_footprint`] starts reads the footprint.
const PEAK_FOOTPRINT_PERIOD: std::time::Duration = std::time::Duration::from_millis(50);

/// Starts, once per process, a thread that reads the footprint every [`PEAK_FOOTPRINT_PERIOD`]
/// until the process exits, so [`peak_footprint_bytes`] sees what happens between the readings
/// the code takes itself. Starts nothing where there is no reading.
pub fn watch_peak_footprint() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        if footprint_bytes().is_some() {
            std::thread::Builder::new()
                .name("peak-footprint".into())
                .spawn(|| {
                    loop {
                        footprint_bytes();
                        std::thread::sleep(PEAK_FOOTPRINT_PERIOD);
                    }
                })
                .expect("spawning the peak-footprint thread");
        }
    });
}

/// The highest footprint read since the process started watching it ([`watch_peak_footprint`]),
/// including a reading taken now. It covers every index this process has built. `None` where
/// there is no reading.
pub fn peak_footprint_bytes() -> Option<u64> {
    footprint_bytes()?;
    Some(PEAK_FOOTPRINT.load(std::sync::atomic::Ordering::Relaxed))
}

/// `RssAnon` plus `VmSwap` of a `/proc/<pid>/status` text, in bytes: the anonymous pages
/// resident and swapped out. `None` if either line is missing (`RssAnon` is Linux 4.5 and later).
#[cfg(any(target_os = "linux", test))]
fn anon_plus_swap_bytes(status: &str) -> Option<u64> {
    let kb = |field: &str| {
        status.lines().find_map(|line| {
            line.strip_prefix(field)?
                .strip_prefix(':')?
                .trim()
                .strip_suffix("kB")?
                .trim_end()
                .parse::<u64>()
                .ok()
        })
    };
    Some((kb("RssAnon")? + kb("VmSwap")?) * 1024)
}

/// `<action>`, the path of an intent's action.
pub static ACTION_PATH: LazyLock<Path> = LazyLock::new(|| Path::from_symbol_names(["<action>"]));

/// Computes `paths`, the admissible paths: the syntactic program paths, the paths the
/// input summaries mention, and each one-level concatenation of the two. Its own small
/// fixpoint, run BEFORE the main ascent, so the main program takes `paths` as a plain input
/// and can also hold it as a [`PathSet`] for lookups that never build a path.
///
/// With `deref_paths`, `deref` ([`PathSegment::Deref`](ctadl_ir::cir::PathSegment::Deref)) is also a model
/// path, so every program path gains its `.deref` extension.
fn compute_paths(
    program_paths: Vec<(Path,)>,
    mut model_paths: Vec<(Path,)>,
    deref_paths: bool,
) -> Vec<(Path,)> {
    if deref_paths {
        let deref = (Path::from_accesses(std::iter::once(PathSegment::Deref)),);
        if !model_paths.contains(&deref) {
            model_paths.push(deref);
        }
    }
    let pre = ascent_run! {
        relation program_paths(Path) = program_paths;
        relation model_paths(Path) = model_paths;
        relation paths(Path);
        paths(p) <-- program_paths(p);
        paths(p) <-- model_paths(p);
        // Combine model paths with program paths (one level only to ensure termination)
        paths(p1.concat(p2)) <-- model_paths(p1), program_paths(p2);
        paths(p2.concat(p1)) <-- program_paths(p2), model_paths(p1);
    };
    with_value_paths(pre.paths)
}

/// Closes `paths` under the terminal [`PathSegment::Value`](ctadl_ir::cir::PathSegment::Value): `p·#value` is
/// admissible for every admissible `p` and the empty path, and no path has a segment after
/// `#value`. A program that never mentions `#value` keeps its paths as they are.
///
/// Because every [`Path`] is normal, the closure is under the equations of `ctadl_ir::cir::path`
/// too: `p.[k].#value` is the member `p.#value`, and no member is void.
///
/// With [`PathSet::concat`] absorbing `#value` and its adjacent offsets, that is all the index rules need to
/// treat a value-derived fact as weaker than a copy: a row `t.#value <- a.q` cannot be extended
/// by a suffix, so a read of `t.deref` never turns it into `t.deref <- a.q.deref`, and the suffix
/// rules carry `#value` through copies, stores, summaries and call sites as the last segment of
/// the rest.
fn with_value_paths(paths: Vec<(Path,)>) -> Vec<(Path,)> {
    let is_value = |s: &PathSegment| s.is_value();
    if !paths.iter().any(|(p,)| p.iter().any(is_value)) {
        return paths;
    }
    let mut base: Vec<Path> = vec![Path::empty()];
    for (p,) in paths {
        let segments: Vec<PathSegment> = p.iter().cloned().collect();
        match segments.iter().position(is_value) {
            None => base.push(p),
            Some(i) if i + 1 == segments.len() => {
                base.push(Path::from_accesses(segments[..i].iter().cloned()))
            }
            // `#value·rest`: never admissible.
            Some(_) => {}
        }
    }
    base.sort_unstable();
    base.dedup();
    let value = Path::from_accesses([PathSegment::Value]);
    // `p·#value` is `head · (tail·#value)`, so each path's is one segment prepended onto its
    // tail's, which `with_value` keeps for the paths sharing that tail.
    let mut with_value: HashMap<Path, Path> = HashMap::new();
    with_value.insert(Path::EMPTY, value);
    let mut out: Vec<(Path,)> = Vec::with_capacity(2 * base.len());
    let mut todo = Vec::new();
    for p in base {
        let mut q = p;
        while !with_value.contains_key(&q) {
            todo.push(q);
            q = q.tail();
        }
        while let Some(s) = todo.pop() {
            let (head, tail) = s.uncons().expect("the empty path is in `with_value`");
            let v = crate::facts::prepend_segment(head, with_value[&tail]);
            with_value.insert(s, v);
        }
        out.push((p,));
        out.push((with_value[&p],));
    }
    // `p.[k]·#value` and `p·#value` are one path.
    out.sort_unstable();
    out.dedup();
    out
}

pub fn mime_matches(filter: &str, actual: &str) -> bool {
    if filter == actual || filter == "*/*" {
        return true;
    }
    let Some((filter_top, filter_sub)) = filter.split_once('/') else {
        return false;
    };
    let Some((actual_top, _actual_sub)) = actual.split_once('/') else {
        return false;
    };
    filter_sub == "*" && filter_top == actual_top
}

/// What one run of the index engine starts from: the facts, plus what is derived from them
/// before the fixpoint. The engine crate's `run` takes it.
pub struct EngineInput<'a> {
    pub facts: IndexFacts,
    /// `facts.call`, unpacked into `(caller, insn, callee)`.
    pub call: Vec<(FunctionId, InsnId, FunctionId)>,
    pub config: IndexConfig,
    /// The admissible paths, as rows and as a set.
    pub paths: Vec<(Path,)>,
    pub path_set: PathSetRef,
    pub index_timeout: std::time::Duration,
    pub index_memory_limit: Option<u64>,
    pub id_map: Option<&'a IdMap>,
    pub num_functions: usize,
    pub num_variables: usize,
}

impl<'a> EngineInput<'a> {
    pub fn new(facts: IndexFacts, config: IndexConfig, id_map: Option<&'a IdMap>) -> Self {
        watch_peak_footprint();
        use hashbrown::hash_set::HashSet;
        let num_functions = facts
            .formal_param
            .iter()
            .map(|(f, _, _)| *f)
            .chain(facts.external_function.iter().map(|(f,)| *f))
            .collect::<HashSet<_>>()
            .len();

        let num_variables = facts
            .formal_param
            .iter()
            .map(|(f, v, _)| (*f, *v))
            .chain(facts.assign.iter().flat_map(|(site, v1, v2)| {
                let InsnSiteId { func_id, .. } = InsnSiteId::unpack_from_slice(&**site).unwrap();
                [(func_id, v1.0), (func_id, v2.0)]
            }))
            .collect::<HashSet<_>>()
            .len();

        log::debug!(
            "[mem cp] entry (facts loaded): {:.1} MB | assign={} summary={} formals={}",
            phys_footprint_mb(),
            facts.assign.len(),
            facts.summary.len(),
            facts.formal_param.len()
        );

        // The assign-derived paths and `facts.paths` overlap heavily, so unify them
        // in a set to drop duplicates before they seed the `program_paths` relation.
        let mut program_paths: HashSet<_> = facts
            .assign
            .iter()
            .flat_map(|(_, dst, src)| std::iter::once(dst.1).chain(std::iter::once(src.1)))
            .map(|p| (p,))
            .collect();
        // Codegen's paths are syntactic program paths too, including composed ones that no single
        // `assign` edge carries (a field read through a pointer is lowered to a chain of loads through
        // temporaries, so only the per-hop paths land on edges). Dropping them under-approximates the
        // propagation gate and silently kills flows.
        program_paths.extend(facts.paths.iter().cloned());
        log::debug!(
            "[mem cp] + program_paths ({} rows): {:.1} MB",
            program_paths.len(),
            phys_footprint_mb()
        );
        // Model paths = paths introduced by summaries ONLY. Do NOT fold `facts.paths` in here:
        // those are program paths (already in `program_paths`), and the one-level concat rules below
        // combine `model_paths` with `program_paths`. Adding `facts.paths` makes model_paths ≈
        // program_paths, turning that concat into a program×program self-join (|facts.paths|² rows).
        // A deep summary's ports are model paths too, closed the same way.
        let summary_paths: HashSet<_> = facts
            .summary
            .iter()
            .chain(&facts.deep_summary)
            .flat_map(|(_, _, p1, _, p2)| [(*p1,), (*p2,)])
            .collect();
        log::debug!(
            "[mem cp] + summary_paths ({} rows): {:.1} MB",
            summary_paths.len(),
            phys_footprint_mb()
        );
        let call: Vec<_> = facts
            .call
            .iter()
            .map(|(site, target)| {
                let InsnSiteId { func_id, insn_id } =
                    InsnSiteId::unpack_from_slice(&**site).unwrap();
                (func_id, insn_id, *target)
            })
            .collect();
        let deref_paths = config.deref_paths;

        let mut all_program_paths = program_paths;
        all_program_paths.extend(
            facts
                .actual_param
                .iter()
                .map(|(_, _, FlowVertex(_, p, ..))| (*p,)),
        );
        // The receiver's path in an indirect / virtual call is also a syntactic program path.
        // Registering it lets `points` carry a stored target across an SSA version of the
        // receiver (the rules that extend a path gate on the path set). Without this, a
        // second store into the same aggregate (`o.a = id; o.b = id; o.a(s)` or
        // `fps[0]=id; fps[1]=id; fps[0](s)`) creates a new receiver version whose call path was
        // never an `actual_param`, so the binding fails to reach the call and taint is dropped.
        all_program_paths.extend(
            facts
                .callee_info
                .iter()
                .map(|(_, FlowVertex(_, p, ..), _)| (*p,)),
        );
        let paths = compute_paths(
            all_program_paths.into_iter().collect(),
            summary_paths.into_iter().collect(),
            deref_paths,
        );
        let path_set = PathSetRef(Arc::new(PathSet::from_paths(paths.iter().map(|(p,)| *p))));
        debug_assert!(
            path_set.len() == paths.len() && paths.iter().all(|(p,)| path_set.contains(p)),
            "the paths relation and the path set differ"
        );
        log::debug!(
            "[mem cp] + paths ({} rows): {:.1} MB",
            paths.len(),
            phys_footprint_mb()
        );

        // The limits are checked between iterations, so a run stops at the first iteration
        // boundary past one and keeps what it derived, marked partial. No time limit is
        // `Duration::MAX`.
        let index_memory_limit = config.index_memory_limit;
        let index_timeout = config
            .index_timeout
            .or_else(|| {
                std::env::var("CTADL_INDEX_TIMEOUT_SECS")
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok())
                    .map(std::time::Duration::from_secs)
            })
            .unwrap_or(std::time::Duration::MAX);

        EngineInput {
            facts,
            call,
            config,
            paths,
            path_set,
            index_timeout,
            index_memory_limit,
            id_map,
            num_functions,
            num_variables,
        }
    }
}

/// The function and instruction of a packed site, without `packed_struct`'s traits in scope.
pub fn unpack_site(site: &PackedInsnSiteId) -> InsnSiteId {
    InsnSiteId::unpack_from_slice(&**site).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A condition id a table names with no `cond_guard` row is an error, never `true`, as is a
    /// gap in a condition's guard numbers or a guard over two access paths. A null
    /// `settle.cond_id` is `true` and needs no row.
    #[test]
    fn loading_checks_every_condition_has_its_guards() {
        use crate::facts::{CallTargetObjectKind, CondId, GuardKind};
        let (f, x) = (
            FunctionId::new(1),
            FlowVariable::formal_index(FormalIndex::new(0)),
        );
        let row = |c, g, t| {
            let target = CallTargetObjectKind::FunctionId(FunctionId::new(t)).into();
            (
                f,
                CondId(c),
                g,
                GuardKind::Class,
                x,
                Path::empty(),
                Some(target),
                None,
            )
        };
        let result = |cond_guard, settle| IndexResult {
            summary: vec![],
            assign_like: vec![],
            resolved_call: vec![],
            intent_pair: vec![],
            paths: vec![],
            external_function: vec![],
            global_flow: vec![],
            deep_summary: vec![],
            deep_assign: vec![],
            cond_edge: vec![(f, x, Path::empty(), x, Path::empty(), CondId(1))],
            cond_call: vec![],
            cond_guard,
            settle,
            stats: IndexStats::default(),
        };
        let discharge = vec![(f, InsnId::new(5), CondId(1), None, None)];
        // Condition 1 is `x:A ∧ x:B`, two guards on one access path.
        let ok = vec![row(1, 0, 9), row(1, 1, 10)];
        result(ok.clone(), discharge.clone())
            .check_conditions()
            .unwrap();

        let err = |r: IndexResult| r.check_conditions().unwrap_err().to_string();
        let e = err(result(vec![], discharge.clone()));
        assert!(e.contains("condition 1, named in cond_edge"), "{e}");
        let e = err(result(
            ok.clone(),
            vec![(f, InsnId::new(5), CondId(1), None, Some(CondId(2)))],
        ));
        assert!(e.contains("condition 2, named in settle"), "{e}");
        let e = err(result(vec![row(1, 0, 9), row(1, 2, 10)], discharge.clone()));
        assert!(e.contains("no guard 1"), "{e}");
        let mut over_two = ok;
        over_two[1].2 = 0;
        over_two[1].5 = ".f".parse().unwrap();
        let e = err(result(over_two, discharge));
        assert!(e.contains("over two access paths"), "{e}");
    }

    #[test]
    fn anon_plus_swap_reads_proc_status() {
        let status = "Name:\tctadl\nVmRSS:\t  300000 kB\nRssAnon:\t  204800 kB\n\
                      RssFile:\t   95200 kB\nVmSwap:\t    1024 kB\n";
        assert_eq!(anon_plus_swap_bytes(status), Some(201 << 20));
        assert_eq!(anon_plus_swap_bytes("RssAnon:\t1024 kB\n"), None);
        assert_eq!(anon_plus_swap_bytes("VmSwap:\t0 kB\n"), None);
    }

    /// The reading counts memory the process allocates and touches, and the peak keeps it once
    /// the memory is freed. The bound is loose because tests running beside this one allocate
    /// and free too.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn footprint_grows_with_touched_allocation() {
        const BYTES: usize = 256 << 20;
        let before = footprint_bytes().expect("footprint unavailable");
        let block = std::hint::black_box(vec![1u8; BYTES]);
        let with_block = footprint_bytes().unwrap();
        drop(block);
        let grown = with_block.saturating_sub(before);
        assert!(
            grown > BYTES as u64 / 2,
            "footprint grew {grown} bytes after touching {BYTES}"
        );
        assert!(peak_footprint_bytes().unwrap() >= with_block);
    }

    /// With `deref_paths` (a native-language import), `compute_paths` mints `<program
    /// path>.deref` on its own. The store `o->p = b` carries the pointee only onto `p.deref`,
    /// which no single frame spells; with no summary loaded there is no model path to
    /// concatenate, so without the flag the flow through a pointer stored in a field is lost
    /// (`ctadl-ascent/tests/c/ptrfield.c`).
    #[test]
    fn compute_paths_admits_deref_of_every_program_path_for_native_imports() {
        let p = |s: &str| (Path::parse(s).unwrap(),);
        let program = vec![(Path::empty(),), p(".p"), p(".q")];
        let paths = compute_paths(program.clone(), vec![], true);
        assert!(paths.contains(&p(".p.deref")), "{paths:?}");
        assert!(paths.contains(&p(".q.deref")), "{paths:?}");

        // Off (a Java or Lua import): nothing is invented, the path set is unchanged.
        let paths = compute_paths(program.clone(), vec![], false);
        assert_eq!(paths.len(), program.len(), "{paths:?}");
        assert!(!paths.contains(&p(".p.deref")));

        // A loaded summary that already mentions `.deref` makes the flag a no-op.
        let with_model = compute_paths(program.clone(), vec![p(".deref")], false);
        let with_flag = compute_paths(program, vec![], true);
        assert_eq!(with_model, with_flag);
    }

    /// `#value` is terminal: once a program mentions it, every admissible path (and the empty
    /// path) gains a `#value` extension, and no admissible path has a segment after it, not even
    /// one the model-path concatenation builds.
    #[test]
    fn compute_paths_closes_under_terminal_value() {
        let p = |s: &str| (Path::parse(s).unwrap(),);
        let value = (Path::from_accesses([PathSegment::Value]),);
        let program = vec![(Path::empty(),), p(".f"), value];
        let paths = compute_paths(program, vec![], true);
        for want in [".f", ".deref", ".f.deref"] {
            let (q,) = p(want);
            let qv = (q.concat(&value.0),);
            assert!(paths.contains(&qv), "{want}.#value missing: {paths:?}");
        }
        assert!(paths.contains(&value));
        for (q,) in &paths {
            let segs: Vec<_> = q.iter().collect();
            if let Some(i) = segs.iter().position(|s| s.is_value()) {
                assert_eq!(i + 1, segs.len(), "a segment after #value: {q}");
            }
        }
        // A program that never mentions `#value` keeps its paths.
        let plain = vec![(Path::empty(),), p(".f")];
        assert_eq!(compute_paths(plain.clone(), vec![], false), plain);
    }

    /// A function is heavy at a quarter of all rows and the row floor, exactly; the global frame
    /// counts in the total but is never reported; ties order by id.
    #[test]
    fn heavy_functions_by_share_and_rows() {
        let f = FunctionId::new;
        let counts = |rows: &[(FunctionId, usize)]| {
            let mut r = FunctionRows::with_functions(2);
            for &(id, n) in rows {
                r.add(id, n);
            }
            r
        };
        let heavy =
            |rows: &[(FunctionId, usize)], min_rows| heavy_functions(&counts(rows), min_rows);

        // 25% and 1M exactly.
        let at = heavy(&[(f(0), 1_000_000), (f(1), 3_000_000)], HEAVY_MIN_ROWS);
        assert_eq!(at.functions, [(f(1), 3_000_000), (f(0), 1_000_000)]);
        assert_eq!(at.top_share_percent, Some(75));
        // Just under the share, and just under the floor.
        let share = heavy(&[(f(0), 1_000_000), (f(1), 3_000_001)], HEAVY_MIN_ROWS);
        assert_eq!(share.functions, [(f(1), 3_000_001)]);
        let floor = heavy(&[(f(0), 999_999), (f(1), 2_999_997)], HEAVY_MIN_ROWS);
        assert_eq!(floor.functions, [(f(1), 2_999_997)]);

        // The global frame at 90%: not reported, but it shrinks the others' shares.
        let global = heavy(
            &[(crate::facts::GLOBAL_FRAME, 9_000_000), (f(0), 1_000_000)],
            HEAVY_MIN_ROWS,
        );
        assert!(global.functions.is_empty());
        assert_eq!(global.top_share_percent, Some(10));

        // Six at 1/6 each are not heavy, and give the top share; four at 25% each, the most a
        // quarter share allows, all are, ties in id order.
        let six: Vec<_> = (0..6).map(|i| (f(i), 10)).collect();
        let spread = heavy(&six, 1);
        assert!(spread.functions.is_empty());
        assert_eq!(spread.top_share_percent, Some(16));
        let four: Vec<_> = [3, 0, 2, 1].map(|i| (f(i), 10)).to_vec();
        assert_eq!(
            heavy(&four, 1).functions,
            [(f(0), 10), (f(1), 10), (f(2), 10), (f(3), 10)]
        );

        // Only the global frame, or no rows at all: nothing to report, and no division by zero.
        let only_global = heavy(&[(crate::facts::GLOBAL_FRAME, 5)], 1);
        assert_eq!(only_global, HeavyFunctions::default());
        assert_eq!(heavy(&[], 1), HeavyFunctions::default());
    }
}
