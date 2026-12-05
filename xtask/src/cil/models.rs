//! `cil:models`: the default .NET models (`ctadl-ascent/src/models/defaults/cil-index.ctadl`)
//! checked against what .NET does.
//!
//! **Which methods.** Every class a rule names as a `parent` is listed by `model-run`
//! (`frontends/ctadl-cil/tools/ModelRun`), which spells each public method and constructor by
//! reflection as the CIL frontend spells it. Those rows become a
//! `VirtualMethodTable::new(Dispatch::Cil)`, and the shipped file is run against it as
//! `ctadl index` runs it, so the methods checked are exactly the overloads the rules select, and
//! the ports are the ones the engine emits. A class that does not load, or lives in another
//! assembly than the one named (the frontend canonicalizes through forwarders), fails, as does a
//! rule that selects nothing. A `dispatch` rule is matched against a `callvirt` of every listed
//! method, so it is held to the same spellings, but nothing calls it: it names a contract, not a
//! method, and the `propagation` rules it repeats are the ones checked by calling.
//!
//! **What they do.** `model-run` calls each selected method with marked arguments, many times,
//! and reports two things: a *flow*, a marker from input `(i, p)` found at output `(j, q)` that
//! was not there before the call; and a *dependence*, input `i` redrawn alone changed output
//! `j`. Paths are the models' abstraction: `[]` an element, `deref` a pointee, and a library
//! object's insides are the object.
//!
//! **Comparison.** A flow is covered by a modeled pair `(i, p') -> (j, q')` with `p = p'·s` and
//! `q = q'·s`, as in `cil:taint`, so a model of the whole object covers its elements. A deep
//! read `(j, q') <-* (i, p')` covers a flow from any `p` under `p'` to `q'` itself, or to `q'`
//! without a trailing `#value`, since a string result is its own value. An
//! uncovered flow fails, unless an entry of `xtask/cil-models-known.json5` accepts it. A modeled
//! pair that covers no flow and has no dependence behind it in any trial is *unconfirmed*: it is
//! listed, not failed, since a pair may be right and only out of the runner's reach (an index
//! the trials never hit, a lambda that drops its argument). A method no trial could call is
//! listed with the reason.
//!
//! Everything is written under `<work>/cil-models/`: the listing, the selected methods with
//! their modeled pairs, `model-run`'s rows, and `report.txt`, one block per method.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use ctadl_ascent::facts::{FormalIndex, RETURN_INDEX};
use ctadl_ascent::models::portcullis::ast::{BodyItem, Literal, Rhs, Rule, Term};
use ctadl_ascent::models::{
    DEFAULT_DSL_MODELS, DispatchKeys, FormalIndexTypeTag, ImportScope, ModelLoadReport, ModelPort,
    PortcullisFile, PortcullisMatcher, PortcullisModelSet, PortcullisPhase, ProgramMatchIndex,
    ProgramModelMatches,
};
use ctadl_ir::cir::builder::FunctionBuilder;
use ctadl_ir::cir::call::{
    CallStyle, CilClass, CilMethod, CilSignature, CilSimpleName, Dispatch, FunctionNames,
    VirtualMethodTable,
};
use ctadl_ir::cir::{
    BasicBlockData, Exp, FunctionData, Functions, ParameterType, PathSegment, Program, ProgramInfo,
    Statement, StatementKind,
};
use serde::Deserialize;

use crate::regression::Outcome;

/// A `model-run` launcher to use instead of looking on PATH.
pub const MODEL_RUN_ENV: &str = "CTADL_MODEL_RUN";
pub const KNOWN_FILE: &str = "cil-models-known.json5";

/// The default model file this check holds to .NET.
const DEFAULT_FILE: &str = "cil-index.ctadl";
const TRIALS: u32 = 32;
const SEED: u32 = 1;
/// Failures listed in the outcome before the rest are counted.
const MAX_LISTED: usize = 12;

/// A port and a path: `Argument(n)` is `n`, `Return` is [`RETURN_INDEX`].
type Loc = (FormalIndex, Vec<PathSegment>);

/// A modeled pair: a copy `src -> dst`, or, if `deep`, a read of `src` and every path under it
/// into `dst`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Pair {
    src: Loc,
    dst: Loc,
    deep: bool,
}

impl Pair {
    /// Whether this pair covers the flow `f -> t`.
    fn covers(&self, f: &Loc, t: &Loc) -> bool {
        if self.deep {
            covers_deep(&self.src, &self.dst, f, t)
        } else {
            covers(&self.src, &self.dst, f, t)
        }
    }

    fn show(&self) -> String {
        let arrow = if self.deep { "*->" } else { "->" };
        format!("{} {arrow} {}", show(&self.src), show(&self.dst))
    }
}

#[derive(Deserialize)]
struct Row {
    cls: String,
    fid: Option<String>,
    simple: Option<String>,
    desc: Option<String>,
    arity: Option<usize>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct Run {
    fid: String,
    #[serde(default)]
    ran: u32,
    #[serde(default)]
    threw: BTreeMap<String, u32>,
    skip: Option<String>,
    #[serde(default)]
    flows: Vec<Flow>,
    #[serde(default)]
    depends: Vec<(FormalIndex, FormalIndex)>,
}

#[derive(Deserialize)]
struct Flow {
    #[serde(deserialize_with = "wire_locs")]
    from: Vec<Loc>,
    #[serde(deserialize_with = "wire_loc")]
    to: Loc,
}

/// A location as `model-run` writes it, the path in the path grammar: `[0, ".deref.\\[]"]`.
type WireLoc = (FormalIndex, String);

fn wire_loc<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Loc, D::Error> {
    from_wire(WireLoc::deserialize(d)?)
}

fn wire_locs<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Loc>, D::Error> {
    Vec::<WireLoc>::deserialize(d)?
        .into_iter()
        .map(from_wire)
        .collect()
}

fn from_wire<E: serde::de::Error>((port, path): WireLoc) -> Result<Loc, E> {
    let path = ctadl_ir::cir::path_syntax::parse_path(&path)
        .map_err(|e| E::custom(format!("path `{path}`: {e}")))?;
    Ok((port, path))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Known {
    /// Classes `model-run` cannot load because they are not part of .NET.
    #[serde(default)]
    unavailable: Vec<Unavailable>,
    /// Flows .NET shows that the models leave out on purpose.
    #[serde(default)]
    flows: Vec<KnownFlow>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Unavailable {
    cls: String,
    why: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KnownFlow {
    /// A regex over the function id.
    fid: String,
    /// `src -> dst` in port spelling, `Argument(0).\[] -> Return`; `src` is any of the flow's
    /// alternatives.
    flow: String,
    why: String,
}

/// The `model-run` command: a launcher, or `dotnet` and the built `ModelRun.dll`.
pub fn locate_model_run(xtask_dir: &Path, work: &Path) -> Result<Option<Vec<OsString>>> {
    if let Some(path) = std::env::var_os(MODEL_RUN_ENV) {
        return Ok(Some(vec![path]));
    }
    if let Some(path) = crate::exec::which("model-run") {
        return Ok(Some(vec![path.into_os_string()]));
    }
    // Outside the dev shell's launcher, build it, as long as there is a `dotnet` to build with.
    let Some(dotnet) = crate::exec::which("dotnet") else {
        return Ok(None);
    };
    let source = xtask_dir.join("../frontends/ctadl-cil/tools/ModelRun");
    if !source.join("ModelRun.csproj").is_file() {
        return Ok(None);
    }
    let out = work.join("model-run-build");
    let mut cmd = Command::new(&dotnet);
    cmd.current_dir(&source)
        .args([
            "build",
            "-c",
            "Release",
            "--nologo",
            "-v",
            "q",
            "-p:UseAppHost=false",
            "-o",
        ])
        .arg(&out)
        .env("DOTNET_NOLOGO", "1")
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .env("DOTNET_SKIP_FIRST_TIME_EXPERIENCE", "1");
    crate::exec::run_checked(cmd, "dotnet build ModelRun")?;
    Ok(Some(vec![
        dotnet.into_os_string(),
        out.join("ModelRun.dll").into_os_string(),
    ]))
}

/// Runs `model-run` in `sandbox`, an empty directory: a library call given a marker for a file
/// name must not leave it anywhere that matters, and what it leaves there fails the check.
fn model_run(
    cmd: &[OsString],
    args: &[&str],
    input: &Path,
    out: &Path,
    sandbox: &Path,
) -> Result<String> {
    let input = std::path::absolute(input)?;
    let output = Command::new(&cmd[0])
        .current_dir(sandbox)
        .args(&cmd[1..])
        .args(args)
        .arg(input)
        .env("DOTNET_NOLOGO", "1")
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .output()
        .context("running model-run")?;
    std::fs::write(out, &output.stdout)?;
    std::fs::write(out.with_extension("stderr"), &output.stderr)?;
    if !output.status.success() {
        bail!(
            "model-run {} failed ({}): {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim_end()
        );
    }
    Ok(String::from_utf8(output.stdout)?)
}

pub fn run(xtask_dir: &Path, work: &Path) -> Result<Outcome> {
    let dir = work.join("cil-models");
    std::fs::create_dir_all(&dir)?;
    let Some(cmd) = locate_model_run(xtask_dir, &dir)? else {
        return Ok(Outcome::Skip(format!(
            "`model-run` not on PATH, ${MODEL_RUN_ENV} unset, and no `dotnet` to build it with; \
             enter the dev shell"
        )));
    };
    let known_path = xtask_dir.join(KNOWN_FILE);
    let known: Known = json5::from_str(
        &std::fs::read_to_string(&known_path)
            .with_context(|| format!("reading CIL known exceptions {}", known_path.display()))?,
    )
    .with_context(|| format!("parsing {}", known_path.display()))?;
    let unavailable: BTreeSet<&str> = known.unavailable.iter().map(|u| u.cls.as_str()).collect();
    for u in &known.unavailable {
        if u.why.trim().is_empty() {
            bail!("{}: `{}` has no `why`", known_path.display(), u.cls);
        }
    }
    let known_flows = known
        .flows
        .iter()
        .map(|k| {
            if k.why.trim().is_empty() {
                bail!("{}: `{}` has no `why`", known_path.display(), k.flow);
            }
            Ok((regex::Regex::new(&k.fid)?, k))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut failures: Vec<String> = Vec::new();

    // ---- which methods
    let (name, source) = DEFAULT_DSL_MODELS
        .iter()
        .find(|(name, _)| *name == DEFAULT_FILE)
        .with_context(|| format!("no {DEFAULT_FILE} among the default models"))?;
    let file =
        PortcullisFile::from_text(*name, *source).map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
    let rules = file.program.rules.clone();
    let classes: BTreeSet<String> = rules.iter().flat_map(parents).collect();
    let classes_file = dir.join("classes.txt");
    std::fs::write(
        &classes_file,
        classes.iter().map(|c| format!("{c}\n")).collect::<String>(),
    )?;
    let sandbox = dir.join("sandbox");
    if sandbox.exists() {
        std::fs::remove_dir_all(&sandbox)?;
    }
    std::fs::create_dir_all(&sandbox)?;
    let listing = model_run(
        &cmd,
        &["list"],
        &classes_file,
        &dir.join("listing.jsonl"),
        &sandbox,
    )?;
    let mut rows = Vec::new();
    for line in listing.lines() {
        let row: Row = serde_json::from_str(line).context("a model-run list row")?;
        if let Some(error) = &row.error {
            if !unavailable.contains(row.cls.as_str()) {
                failures.push(format!("{}: {error}", row.cls));
            }
            continue;
        }
        rows.push(row);
    }
    for cls in &unavailable {
        if !listing.contains(&format!("\"cls\":{}", serde_json::to_string(cls)?)) {
            failures.push(format!(
                "{KNOWN_FILE}: unavailable class {cls} is not modeled"
            ));
        }
    }

    // ---- what the loader matches
    let arity: BTreeMap<&str, usize> = rows
        .iter()
        .map(|r| (r.fid.as_deref().unwrap(), r.arity.unwrap_or(0)))
        .collect();
    let program_info = program(&rows);
    let dispatch_keys = DispatchKeys::from_program(&program_info.program);
    let index = ProgramMatchIndex::new_with_dispatch(
        &program_info,
        ImportScope::unknown(),
        Some(&dispatch_keys),
    );
    let mut matches = ProgramModelMatches::default();
    let set = PortcullisModelSet { files: vec![file] };
    let mut matcher = PortcullisMatcher::new(&set, PortcullisPhase::All);
    matcher.observe_import(&index, &mut matches);
    let report = matcher
        .finish(&mut matches)
        .map(ModelLoadReport::from_portcullis)
        .map_err(|e| anyhow::anyhow!("{name} does not load: {e:?}"))?;
    for rule in &rules {
        let live = report.matched.get(&rule.index).is_some_and(|m| m.total > 0);
        let only_unavailable = parents(rule)
            .iter()
            .all(|c| unavailable.contains(c.as_str()));
        if !live && !only_unavailable {
            let (line, _) = rule.span.line_col(source);
            let text = &source[rule.span.start..rule.span.end];
            failures.push(format!("{name}:{line}: rule selects no method: {text}"));
        }
    }
    let mut modeled: BTreeMap<String, BTreeSet<Pair>> = BTreeMap::new();
    let copies = matches
        .propagations
        .iter()
        .map(|p| (&p.function, &p.src, &p.dst, false));
    let deep = matches
        .deep_propagations
        .iter()
        .map(|p| (&p.function, &p.src, &p.dst, true));
    for (function, src_port, dst_port, deep) in copies.chain(deep) {
        let fid = function.to_string();
        let n = arity.get(fid.as_str()).copied().unwrap_or(0);
        for src in expand(src_port, n) {
            for dst in expand(dst_port, n) {
                modeled.entry(fid.clone()).or_default().insert(Pair {
                    src: src.clone(),
                    dst,
                    deep,
                });
            }
        }
    }
    let mut selected = String::new();
    for (fid, pairs) in &modeled {
        let _ = writeln!(selected, "{fid}");
        for pair in pairs {
            let _ = writeln!(selected, "    {}", pair.show());
        }
    }
    std::fs::write(dir.join("modeled.txt"), selected)?;

    // ---- what .NET does
    let fids_file = dir.join("fids.txt");
    std::fs::write(
        &fids_file,
        modeled.keys().map(|f| format!("{f}\n")).collect::<String>(),
    )?;
    let runs = model_run(
        &cmd,
        &[
            "run",
            "--trials",
            &TRIALS.to_string(),
            "--seed",
            &SEED.to_string(),
        ],
        &fids_file,
        &dir.join("runs.jsonl"),
        &sandbox,
    )?;
    let litter: Vec<String> = std::fs::read_dir(&sandbox)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    if !litter.is_empty() {
        failures.push(format!(
            "model-run wrote {} file(s) into its working directory, e.g. {:?}; a generated \
             argument reached the file system",
            litter.len(),
            &litter[..litter.len().min(3)]
        ));
    }

    // ---- comparison
    let mut known_hits = vec![0usize; known_flows.len()];
    let mut text = String::new();
    let (mut checked, mut unexercised, mut unconfirmed, mut confirmed, mut missing) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut skips: BTreeMap<String, usize> = BTreeMap::new();
    for line in runs.lines() {
        let run: Run = serde_json::from_str(line).context("a model-run run row")?;
        let pairs = &modeled[&run.fid];
        let _ = writeln!(text, "{}", run.fid);
        if run.ran == 0 {
            unexercised += 1;
            let why = run.skip.clone().unwrap_or_else(|| {
                format!(
                    "every trial threw: {}",
                    run.threw
                        .iter()
                        .map(|(e, n)| format!("{e} x{n}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            });
            let _ = writeln!(text, "  unexercised: {why}");
            *skips
                .entry(why.split(':').next().unwrap().to_string())
                .or_default() += 1;
            continue;
        }
        checked += 1;
        let _ = writeln!(text, "  ran {} of {} trials", run.ran, TRIALS);
        let mut used: BTreeSet<&Pair> = BTreeSet::new();
        for flow in &run.flows {
            let covering: Vec<&Pair> = pairs
                .iter()
                .filter(|pair| flow.from.iter().any(|f| pair.covers(f, &flow.to)))
                .collect();
            if !covering.is_empty() {
                used.extend(covering);
                continue;
            }
            let rendered: Vec<String> = flow
                .from
                .iter()
                .map(|f| format!("{} -> {}", show(f), show(&flow.to)))
                .collect();
            let accepted = known_flows
                .iter()
                .position(|(rx, k)| rx.is_match(&run.fid) && rendered.contains(&k.flow));
            match accepted {
                Some(i) => {
                    known_hits[i] += 1;
                    let _ = writeln!(text, "  known:   {}", rendered.join(" | "));
                }
                None => {
                    missing += 1;
                    let _ = writeln!(text, "  MISSING: {}", rendered.join(" | "));
                    failures.push(format!(
                        "{}: {} is not modeled",
                        run.fid,
                        rendered.join(" | ")
                    ));
                }
            }
        }
        for pair in pairs {
            let (s, d) = (&pair.src, &pair.dst);
            let n = arity.get(run.fid.as_str()).copied().unwrap_or(0);
            let beyond = |l: &Loc| usize::try_from(*l.0).is_ok_and(|i| i >= n);
            if beyond(s) || beyond(d) {
                continue;
            }
            if used.contains(pair) || run.depends.contains(&(s.0, d.0)) {
                confirmed += 1;
                let _ = writeln!(text, "  ok:          {}", pair.show());
            } else {
                unconfirmed += 1;
                let _ = writeln!(text, "  unconfirmed: {}", pair.show());
            }
        }
    }
    for (i, (_, k)) in known_flows.iter().enumerate() {
        if known_hits[i] == 0 {
            failures.push(format!(
                "{KNOWN_FILE}: `{}` on `{}` matches no unmodeled flow (XPASS); remove it",
                k.flow, k.fid
            ));
        }
    }
    let summary = format!(
        "{} methods selected; {checked} called, {unexercised} not ({}); modeled pairs: \
         {confirmed} confirmed, {unconfirmed} unconfirmed; {missing} flows unmodeled",
        modeled.len(),
        skips
            .iter()
            .map(|(k, n)| format!("{k}: {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    std::fs::write(dir.join("report.txt"), format!("{summary}\n\n{text}"))?;
    println!(
        "cil:models: {summary} (see {})",
        dir.join("report.txt").display()
    );
    if failures.is_empty() {
        return Ok(Outcome::Pass);
    }
    let n = failures.len();
    let mut why = failures
        .into_iter()
        .take(MAX_LISTED)
        .collect::<Vec<_>>()
        .join("\n");
    if n > MAX_LISTED {
        let _ = write!(why, "\n... and {} more", n - MAX_LISTED);
    }
    let _ = write!(why, "\n{summary}; see {}", dir.join("report.txt").display());
    Ok(Outcome::Fail(why))
}

/// The classes a rule's `parent = ...` and `parent in {...}` constraints name, under any
/// negation or disjunction.
fn parents(rule: &Rule) -> Vec<String> {
    fn walk(item: &BodyItem, out: &mut Vec<String>) {
        match item {
            BodyItem::Atom(atom) => {
                for attr in atom.attrs.iter().filter(|a| a.name == "parent") {
                    match &attr.rhs {
                        Rhs::Term(Term::Lit(Literal::Str(s))) => out.push(s.clone()),
                        Rhs::Set(items) => out.extend(items.iter().filter_map(|l| match l {
                            Literal::Str(s) => Some(s.clone()),
                            _ => None,
                        })),
                        Rhs::Term(_) => {}
                    }
                }
            }
            BodyItem::Not(inner) => walk(inner, out),
            BodyItem::And(items) | BodyItem::Or(items) => {
                items.iter().for_each(|i| walk(i, out));
            }
        }
    }
    let mut out = Vec::new();
    rule.body.iter().for_each(|item| walk(item, &mut out));
    out
}

/// A program whose method table is the listing: one function per method, with its arity.
fn program(rows: &[Row]) -> ProgramInfo {
    let methods: Vec<_> = rows
        .iter()
        .map(|r| {
            (
                CilClass(r.cls.as_str().into()),
                CilSimpleName(r.simple.as_deref().unwrap_or_default().into()),
                CilSignature(r.desc.as_deref().unwrap_or_default().into()),
                CilMethod(r.fid.as_deref().unwrap_or_default().into()),
            )
        })
        .collect();
    let mut functions: Vec<FunctionData> = rows
        .iter()
        .map(|r| {
            let mut f = FunctionData::default();
            f.set_name(r.fid.clone().unwrap_or_default());
            for _ in 0..r.arity.unwrap_or(0) {
                f.params.parameters.push(ParameterType::Shared);
            }
            let blocks = f.blocks.blocks_mut();
            let body = blocks.push(BasicBlockData::new(None));
            blocks[body].extend(vec![Statement::new_kind(StatementKind::Nop)]);
            f
        })
        .collect();
    // One `callvirt` of every listed method, so a `dispatch` rule is matched
    // against the call-site keys the frontend would write for the same methods.
    let mut caller = FunctionData::default();
    caller.set_name("ctadl$cil-models$caller".to_string());
    {
        let mut fb = FunctionBuilder::new(&mut caller);
        let body = fb.add_block();
        let mut b = fb.at_block(body);
        let recv = b.new_local_var("recv");
        for r in rows {
            b.create_call(
                CallStyle::CilCall {
                    receiver: recv.clone(),
                    method: ctadl_ir::cir::CilMethodRef {
                        cls: r.cls.as_str().into(),
                        simple_name: r.simple.as_deref().unwrap_or_default().into(),
                        descriptor: r.desc.as_deref().unwrap_or_default().into(),
                    }
                    .into(),
                },
                Vec::new(),
                Vec::new(),
            );
        }
        b.create_ret(Vec::<Exp>::new());
    }
    functions.push(caller);
    // Each method named as the CIL frontend names one: by its key.
    let mut vmt = VirtualMethodTable::new(Dispatch::Cil {
        methods,
        hierarchy: Default::default(),
        interfaces: Default::default(),
        abstract_methods: Default::default(),
        pinvokes: Default::default(),
    });
    vmt.names = rows
        .iter()
        .map(|r| {
            FunctionNames::new(
                r.fid.as_deref().unwrap_or_default(),
                r.simple.as_deref().unwrap_or_default(),
            )
            .with_parent(r.cls.as_str())
            .with_signature(r.desc.as_deref().unwrap_or_default())
        })
        .chain(std::iter::once(FunctionNames::new(
            "ctadl$cil-models$caller",
            "ctadl$cil-models$caller",
        )))
        .collect();
    vmt.finish_names();
    ProgramInfo {
        vmt,
        program: Program::new(Functions::new(functions)),
        ..Default::default()
    }
}

/// A model port as the locations it names; `Argument(*)` is every argument.
fn expand(port: &ModelPort, arity: usize) -> Vec<Loc> {
    let path: Vec<PathSegment> = port.path.iter().cloned().collect();
    match port.tag {
        FormalIndexTypeTag::Return => vec![(FormalIndex::new(RETURN_INDEX), path)],
        FormalIndexTypeTag::Index => vec![(FormalIndex::new(port.index.unwrap_or(0)), path)],
        FormalIndexTypeTag::AnyArgument => (0..arity)
            .filter_map(|i| FormalIndex::try_from(i).ok())
            .map(|i| (i, path.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether the pair `(s, d)` covers the flow `f -> t`: the same ports, and the flow's paths are
/// the pair's extended by one suffix. A pair into `q.#value` (taint flow) covers the flow from
/// exactly `s` into `q`, as in `cil:taint`: observing `q` observes `q.#value` (S17 of
/// docs/ir.md), and `#value` is terminal, so no suffix rides along.
fn covers(s: &Loc, d: &Loc, f: &Loc, t: &Loc) -> bool {
    if s.0 != f.0 || d.0 != t.0 {
        return false;
    }
    let suffix_rides =
        f.1.starts_with(&s.1) && t.1.starts_with(&d.1) && f.1[s.1.len()..] == t.1[d.1.len()..];
    let into_value = f.1 == s.1
        && d.1
            .split_last()
            .is_some_and(|(last, init)| *last == PathSegment::Value && init == t.1.as_slice());
    suffix_rides || into_value
}

/// Whether the deep read `d <-* s` covers the flow `f -> t`: the same ports, `f`'s path under
/// `s`'s at any depth, and `t` the destination itself, or the destination without its trailing
/// `#value`.
fn covers_deep(s: &Loc, d: &Loc, f: &Loc, t: &Loc) -> bool {
    s.0 == f.0
        && d.0 == t.0
        && f.1.starts_with(&s.1)
        && (t.1 == d.1
            || d.1
                .split_last()
                .is_some_and(|(last, init)| *last == PathSegment::Value && init == t.1.as_slice()))
}

/// A location in port spelling: `Argument(0).\[]`, `Return.deref`.
fn show(l: &Loc) -> String {
    let port = if *l.0 < 0 {
        "Return".to_string()
    } else {
        format!("Argument({})", l.0)
    };
    port + &ctadl_ir::cir::path_syntax::path_to_string(&l.1)
}

pub fn resolve_xtask_dir() -> PathBuf {
    super::taint::resolve_xtask_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `path` in the path grammar: `.deref.\[]`.
    fn loc(port: i16, path: &str) -> Loc {
        (
            FormalIndex::new(port),
            ctadl_ir::cir::path_syntax::parse_path(path).unwrap(),
        )
    }

    #[test]
    fn a_pair_covers_its_extensions_by_one_suffix() {
        // `Argument(0) -> Return` covers the elements too ...
        assert!(covers(
            &loc(0, ""),
            &loc(-1, ""),
            &loc(0, r".\[]"),
            &loc(-1, r".\[]")
        ));
        // ... but does not take an element out of its collection.
        assert!(!covers(
            &loc(0, ""),
            &loc(-1, ""),
            &loc(0, r".\[]"),
            &loc(-1, "")
        ));
        assert!(covers(
            &loc(0, r".\[]"),
            &loc(-1, ""),
            &loc(0, r".\[]"),
            &loc(-1, "")
        ));
        assert!(!covers(
            &loc(0, r".\[]"),
            &loc(-1, ""),
            &loc(1, r".\[]"),
            &loc(-1, "")
        ));
    }

    #[test]
    fn a_value_pair_covers_exactly_its_source() {
        // `Return.#value <- Argument(1)` covers the flow into `Return` from `Argument(1)` ...
        assert!(covers(
            &loc(1, ""),
            &loc(-1, ".#value"),
            &loc(1, ""),
            &loc(-1, "")
        ));
        assert!(covers(
            &loc(1, r".\[]"),
            &loc(0, ".deref.#value"),
            &loc(1, r".\[]"),
            &loc(0, ".deref")
        ));
        // ... but carries nothing reachable through `Argument(1)`.
        assert!(!covers(
            &loc(1, ""),
            &loc(-1, ".#value"),
            &loc(1, r".\[]"),
            &loc(-1, r".\[]")
        ));
        assert!(!covers(
            &loc(1, ""),
            &loc(-1, ".#value"),
            &loc(1, r".\[]"),
            &loc(-1, "")
        ));
    }

    #[test]
    fn a_model_run_flow_reads_its_paths_in_the_path_grammar() {
        let flow: Flow = serde_json::from_str(
            r#"{"from": [[1, ".deref.\\[]"]],
                "to": [-1, ".<[System\\.Private\\.CoreLib]System\\.ValueTuple`2::Item1>"]}"#,
        )
        .unwrap();
        assert_eq!(flow.from, vec![loc(1, r".deref.\[]")]);
        assert_eq!(
            flow.to.1,
            vec![PathSegment::field(
                "<[System.Private.CoreLib]System.ValueTuple`2::Item1>"
            )]
        );
        // A path out of the grammar is an error, not a guess.
        assert!(serde_json::from_str::<Flow>(r#"{"from": [], "to": [-1, ".[]"]}"#).is_err());
    }

    #[test]
    fn a_deep_read_covers_every_path_under_its_source_at_its_value() {
        let (s, d) = (loc(0, ""), loc(-1, ".#value"));
        // A field of the receiver, at any depth, reaches the result ...
        assert!(covers_deep(&s, &d, &loc(0, r".<C::f>.\[]"), &loc(-1, "")));
        assert!(covers_deep(&s, &d, &loc(0, ".deref"), &loc(-1, ".#value")));
        // ... but not the result's own fields, nor from another argument.
        assert!(!covers_deep(&s, &d, &loc(0, ""), &loc(-1, r".\[]")));
        assert!(!covers_deep(&s, &d, &loc(1, ""), &loc(-1, "")));
        // A copy does not take a field out of its object.
        assert!(!covers(&s, &loc(-1, ""), &loc(0, ".<C::f>"), &loc(-1, "")));
    }

    #[test]
    fn locations_print_in_port_spelling() {
        assert_eq!(show(&loc(0, r".deref.\[]")), r"Argument(0).deref.\[]");
        assert_eq!(show(&loc(-1, "")), "Return");
    }
}
