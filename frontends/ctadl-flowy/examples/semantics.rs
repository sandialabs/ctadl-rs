//! Runs the reference implementation of the IR's semantics (`ctadl_ir::semantics`) on a flowy
//! (`.tnt`) file, as the semantics corpus test does, and prints what it found, the `summaries`
//! clauses checked included:
//!
//! ```sh
//! cargo run -p ctadl-flowy --example semantics -- FILE [--path-bound N] [--depth N]
//!     [--path-set [PATH ...]]
//! ```
//!
//! Paths are written in the canonical syntax, `.f.#value`, the empty path as `""`: the labeled
//! paths it prints can be passed back to `--path-set`.

#[path = "../tests/common/mod.rs"]
mod common;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use ctadl_ir::cir::path_syntax::{parse_segments_with_index, path_to_string};
use ctadl_ir::semantics::Config;

#[derive(Parser)]
struct Args {
    /// The flowy file. A file of several programs is evaluated as one project.
    file: PathBuf,
    /// The longest path, in segments, a label is kept at.
    #[arg(long, default_value_t = Config::default().path_bound)]
    path_bound: usize,
    /// The deepest call nesting instantiated below a root.
    #[arg(long, default_value_t = Config::default().depth)]
    depth: usize,
    /// The only paths a label is kept at, besides the empty path and `#value`. With no paths,
    /// only those two. [default: every path]
    #[arg(long, num_args = 0..)]
    path_set: Option<Vec<String>>,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let mut config = Config {
        path_bound: args.path_bound,
        depth: args.depth,
        ..Config::default()
    };
    if let Some(paths) = &args.path_set {
        let mut set = std::collections::BTreeSet::new();
        for p in paths {
            match parse_segments_with_index(p) {
                Ok(segs) => set.insert(segs),
                Err(e) => {
                    eprintln!("--path-set {p:?}: {e}");
                    return ExitCode::FAILURE;
                }
            };
        }
        config.path_set = Some(set);
    }

    let text = match std::fs::read_to_string(&args.file) {
        Ok(text) => text,
        Err(e) => {
            eprintln!("{}: {e}", args.file.display());
            return ExitCode::FAILURE;
        }
    };
    let run = common::evaluate_flowy(&args.file, &text, &config);
    let o = &run.outcome;

    println!("source/sink observed:");
    let observed = run.rendered();
    if observed.is_empty() {
        println!("  // expect: none");
    }
    for line in observed {
        println!("  // expect: {line}");
    }
    if !o.unresolved.is_empty() {
        println!("unresolved calls:");
        for u in &o.unresolved {
            println!("  {u}");
        }
    }
    let summaries = &run.requirements.summaries;
    if !summaries.is_empty() {
        println!("summary flows that hold:");
        for (name, ..) in summaries {
            if o.summary_flows.contains(name) {
                println!("  {name}");
            }
        }
    }
    if !run.requirements.skipped.is_empty() {
        println!("summary flows not checked:");
        for s in &run.requirements.skipped {
            println!("  {s}");
        }
    }
    println!("labeled paths:");
    for p in &o.labeled_paths {
        println!("  {:?}", path_to_string(p));
    }
    let failures = run.assertion_failures();
    if !failures.is_empty() {
        println!("!!! assertions that fail:");
        for f in &failures {
            println!("  {f}");
        }
    }
    if o.truncated.is_empty() {
        println!("truncated: no");
    } else {
        let bounds: Vec<String> = o.truncated.iter().map(|b| b.to_string()).collect();
        println!("truncated by: {}", bounds.join(", "));
    }
    if failures.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
