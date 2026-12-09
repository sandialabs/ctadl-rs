# CTADL

CTADL (Compositional Taint Analysis in Datalog) is a static taint analyzer. CTADL is implemented with the Ascent (https://s-arash.github.io/ascent/) Datalog engine embedded in Rust.

> **⚠️ Under active development.** CTADL is in flux: commands, flags, and file
> formats may change without notice or backward compatibility.

## Usage

The typical pipeline is **import → index → query**. Use `ctadl <command> --help` for the full,
current set of flags.

| Command | What it does |
| --- | --- |
| `import` | Import a single artifact (`.dex`, `.jar`, `.class`, APK, directory of `.c` files, Ghidra pcode, Flowy) into the store. |
| `index` | Index one or more imported programs into an analysis project, resolving calls and building SSA. Can load prior summaries and propagation models. |
| `query` | Run a taint-analysis query over an indexed project and write results as SARIF. With `--models` and no index yet, reports what those model files match in the imported programs instead. |
| `go` | One-shot convenience: import, index, and query in a single invocation. |
| `init-model` | Emit a template [Portcullis](docs/portcullis.md) model file for defining sources, sinks, and external function propagation models. |
| `migrate-models` | Rewrite a deprecated JSON model file in Portcullis. |
| `inspect` | Inspect the contents of the CTADL store (artifacts, projects). |
| `report` | Measure an imported program's call graph. Needs only an import; reads no index. |

Models — what is a source, what is a sink, and how data moves through code CTADL cannot see —
are written in [Portcullis](docs/portcullis.md), CTADL's model language:

```
// The value Request.getParameter returns is attacker-controlled...
source(F::return) :-
  fun(F, name = "getParameter", parent = "Ljavax/servlet/ServletRequest;");

// ...and must not reach the command Runtime.exec runs.
sink(F::arg(1)) :-
  fun(F, name = "exec", parent = "Ljava/lang/Runtime;");
```

That is a whole model: `ctadl query` reports a path from a source to a sink, if there is one.
A source or a sink may also carry a `kind`, such as `kind = "UserInput"`, an optional annotation
that a query can select by and the output reports ([Kinds](docs/portcullis.md#kinds)).

One-shot APK analysis:

```bash
ctadl go /path/to/my/app.apk --name my-app --models sources-and-sinks.ctadl
```

Or run the stages separately:

```bash
ctadl import /path/to/app.apk --name my-app
# Optional, and needs only the import: with no index yet, `query` reports which rules select a
# function and which select nothing. Run it while you write the model file rather than after
# indexing.
ctadl query my-app --models sources-and-sinks.ctadl --output check.sarif
ctadl index my-app
ctadl query my-app --models sources-and-sinks.ctadl --output results.sarif
```

### Report

`ctadl report <name>` measures program-analysis-relevant statistics about a program, heavily
focused on the call graph. It walks the imported IR and runs one class-hierarchy analysis, and
prints the call census, how many targets each virtual call site has (with the distribution, not
just the mean), which method signatures own most of the imprecision, what restricting to
allocated types would buy, fan-in, and recursion.

```bash
ctadl import /path/to/app.apk --name my-app
ctadl report my-app                 # for reading
ctadl report my-app --format json   # for tracking the numbers across runs
```

It needs no index and writes nothing to the store. Naming a project reports on every program in
it separately, since the class hierarchy is per program — for an `.xapk` that is one report per
split APK. `--no-recursion` skips the one section that has to build the whole call graph, which
on a very large app is most of the running time.

### Import

An APK also imports the native libraries packaged in it (`--no-native-libs`, `--native-abi` to
control). For pcode (`-l pcode`), the artifact may be a binary, an existing Ghidra project
(`<name>.gpr`), or a Ghidra Server URL (`ghidra://…`). 

An import runs on as many threads as there are cores, up to 16; `-j N` sets the count. What
ctadl itself produces does not depend on it: lowering gives the same bytes on any number of
threads. Ghidra's disassembly of native code can differ with the number of threads it gets.
An APK's native libraries and a bundle's splits are imported several at a time, within the
core count and a memory budget, by default half the machine's RAM; set `CTADL_IMPORT_MEMORY`
(e.g. `48G`) to change it.

### The JNI bridge

When a Java or Dex artifact is indexed alongside native code, as an APK's are, CTADL links each
Java `native` method to its native implementation, so taint flows across JNI. It runs
automatically. [The JNI bridge](docs/jni.md) covers what it links, how to read what it logs,
and linking against a library indexed on its own.

## Documentation

- [Specification](docs/spec.md) — purpose, requirements, and high-level design.
- [The IR](docs/ir.md) — what every front end lowers to: access paths of fields, offsets,
  `deref` and `#value`, assignments that are copies or stores, and calls, with a semantics of
  labels propagating along them. The analysis is measured against that semantics, and every
  place it deviates is listed.
- [Portcullis](docs/portcullis.md) — the model language: sources, sinks, and propagation
  through code CTADL cannot see. Start here to write models.
- [The JNI bridge](docs/jni.md) — how Java `native` methods are linked to native code, and
  how to check that they were.
- [Debugging](docs/debugging.md).
- [JSON model generators](docs/deprecated-json-model-generators.md) — **deprecated**. Kept only
  for reading existing JSON files; `ctadl migrate-models` converts them to Portcullis.

# Testing

We provide unit and integration tests, as well as regression tests:

```bash
cargo test
cargo xtask regression
```

The regression tests require some complex toolchains; the Nix dev shell provides those dependencies.

# History

CTADL is based on a prior [Souffle implementation](https://github.com/sandialabs/ctadl).

# Copyright

Copyright 2026 National Technology & Engineering Solutions of Sandia, LLC
(NTESS). Under the terms of Contract DE-NA0003525 with NTESS, the U.S.
Government retains certain rights in this software.
