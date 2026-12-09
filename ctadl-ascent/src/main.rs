use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{Args, Parser, Subcommand, ValueEnum};

use ctadl_ascent::cli;
use ctadl_ascent::codegen::{CallPolicy, CallResolutionStrategy, DispatchOrder};
use ctadl_ascent::index_engine::{ContextJoin, HybridContext, Parallelism, Storage};
use ctadl_ascent::project;
use ctadl_ascent::report::ReportFormat;
use ctadl_frontends::budget::DEFAULT_MAX_CORES;

/// ctadl: import artifacts, index programs, and run/query analyses.
#[derive(Debug, Parser)]
#[command(name = "ctadl", version, about)]
pub struct Cli {
    /// Directory to use as the CTADL store. When set, this directory is used
    /// directly as the store root; unlike `XDG_STATE_HOME`, no `ctadl`
    /// subdirectory is appended. When omitted, the store is `$CTADL_STORE` if
    /// that is set and non-empty, else `$XDG_STATE_HOME/ctadl`.
    #[arg(long, global = true, value_name = "DIR", env = "CTADL_STORE")]
    pub store: Option<PathBuf>,

    #[command(subcommand)]
    pub cmd: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Import a single artifact (dex, jar, .class, directory of .c files, etc.)
    Import(ImportArgs),

    /// Index artifacts. (See 'import' to import artifacts)
    ///
    /// Indexes a set of artifacts, such as Java programs along with shared libraries.
    /// The index is stored under the project name.
    Index(IndexArgs),

    /// Run a taint analysis query and format the results as SARIF. (See 'index' for prerequisites)
    ///
    /// Given `--models` and no index -- because the project was never indexed, or is being
    /// indexed right now -- this reports what those model files match in the imported
    /// program(s) instead of failing. Model matching happens in two stages and only the second
    /// needs an index, so a model file can be made ready while the index is still building.
    Query(QueryArgs),

    /// One-shot: import artifacts, index them under name, query, and format output
    Go(GoArgs),

    /// Generate a template Portcullis model file to help write custom analysis models. Analysis
    /// models are used to specify sources and sinks (see the 'query' command) as well as
    /// specifying external function behavior (see the 'index' command)
    InitModel(InitModelArgs),

    /// Rewrite a JSON/JSON5/JSONL model-generator file in Portcullis.
    ///
    /// Portcullis is the format the engine executes; a JSON file is translated through this and
    /// then run, so migrating one changes nothing about what it matches. What it buys is a file
    /// you can read: the migrator also reports every construct that does not carry across,
    /// which a silent translation would hide.
    MigrateModels(MigrateModelsArgs),

    /// Inspect the CTADL store
    Inspect(InspectArgs),

    /// Compare two index runs table by table, by content. (See 'index')
    ///
    /// Use this, not a hand-written script, to check whether two `ctadl index` runs (serial and
    /// parallel, before and after a change, two builds) wrote the same index. Every table either
    /// index holds is compared as a multiset of rows: row order, function numbering, instruction
    /// numbering and the order values were interned in do not matter, and span ids are not
    /// compared. An instruction is named by its function and its facts in `call`,
    /// `actual_param`, `call_target_assign` and `callee_info`; instructions of one function with
    /// the same facts share a name, and the diff counts how many rows land on it. A `.parquet`
    /// file that holds no known table is listed as not compared.
    ///
    /// The first line of output is `IDENTICAL`, or `DIFFERENT` and the tables that differ. Then
    /// a line per table, and for each differing table at most `--limit` rows per side, ordered by
    /// content, each with how many times A and B hold it, and how many rows were not shown.
    ///
    /// Exits 0 when the indexes are the same, 1 when they differ, and 2 on an error: a missing
    /// or unreadable index, or an index in a format other than the one this build reads.
    DiffIndex(DiffIndexArgs),

    /// Compare the results, notifications, invocation status and query of two SARIF files
    /// written by `ctadl query`, by content.
    ///
    /// Use this to check whether two query runs on one index found the same things. The files
    /// must come from the same index: the instruction ids in their taint vertices, which an
    /// index numbers for itself, are compared. By default it compares which sources reach which
    /// sinks. Each path result gives its `source` and `sink`, cut down by the form of the query
    /// the files record: both ends under `each source -> each sink`, the source under
    /// `each -> any`, the sink under `any -> each`, and under `any -> any`, or when no query is
    /// recorded, nothing, so that only whether a file has a path is compared. The two files'
    /// sets of these connections are compared. Two ends are equal when their vertex, owner,
    /// caller, physical locations and, for a source, saturating flag are. The `C0007` absorbing
    /// results of a query whose right side is `absorbing` are compared the same way, each by its
    /// `source` and the absorption of its `absorbed`, the callee and argument, in place of a
    /// sink; two absorptions are equal when their callee and argument are. The default ignores
    /// a path or absorbing result's labels, a path result's interior steps, an absorbing
    /// result's `callSitesReached`, `flowPathLength` and the rest of its `absorbed`, how many
    /// results give one connection, the kinds (`taintLabels`) on source and sink results, and
    /// the notification that counts results without a code flow. It refuses a file with a path
    /// result that lacks `source` or `sink`, or whose recorded query lacks its form
    /// (`eachSource`, `eachSink`), as a file an older `ctadl query` wrote may, or with an
    /// absorbing result that lacks `source` or `absorbed`; `--strict` accepts it.
    ///
    /// `--strict` compares each result whole, path and absorbing results included. The steps of
    /// a thread flow are compared in order, each by its kinds, its location, and its
    /// `taintVertex`, `callee` and `summarized` properties.
    ///
    /// In both, the results of every run in a file are compared as one multiset. The execution
    /// notifications of every invocation are compared as one multiset, each by all it holds but
    /// its message text and arguments; so are the invocations, each by `executionSuccessful` and
    /// `exitCode`; and so are the queries the runs answered, each by the `text` and `name` of
    /// its run's `query` property. Files that answered different queries differ, and so do a run
    /// that records no query and one that does. The rest of the run's properties, run metadata,
    /// tool, rules, configuration notifications, the rest of an invocation and message text are
    /// not compared, nor the order of anything SARIF leaves unordered (results, notifications,
    /// locations, code flows, thread flows, set- and map-valued properties), nor numbers that
    /// are local to a run (logical location indexes, `executionOrder`). A logical location is
    /// compared by what it names. Equal results or notifications count separately, so a
    /// duplicated or deleted one is a difference.
    ///
    /// The first line of output is `IDENTICAL` or `DIFFERENT`. Then the two files, the line
    /// `flag: --strict` under `--strict`, how many results each file holds (by default, not
    /// counting path or absorbing results), and at most `--limit` results per side that occur
    /// more often there, ordered by content, each with how many times A and B hold it, and how
    /// many were not shown. By default, then how many connections each file has and at most
    /// `--limit` per side that only it has, each as one line of JSON. Then the same as for
    /// results, for notifications, for invocations and for queries.
    ///
    /// Exits 0 when everything compared is the same, 1 when anything differs, and 2 on an
    /// error: an unreadable file, malformed SARIF, a step `taintVertex` or `callee` that is not
    /// a string, a step `summarized` that is not a boolean, a run `query` that is not an object
    /// or whose `text`, or `name` when present, is not a string, a result with no canonical form
    /// (a logical location index out of range, a thread flow with no steps, or `executionOrder`
    /// values that do not increase), or a file the default refuses. Neither `--limit` nor
    /// `--json` changes the exit code.
    DiffQuery(DiffQueryArgs),

    /// Generate detailed report on taint-analysis relevant program properties. (See 'import')
    ///
    /// Needs only an import. Every number comes from the imported IR and one class-hierarchy
    /// analysis; no index is read, and none is written.
    Report(ReportArgs),

    /// EXPERIMENT: check a flowy (.tnt) file and print what each function means.
    ///
    /// Reports every syntax and compile error with its line and column, warns about statements
    /// that compile but do nothing, then indexes the file on its own in a scratch store and
    /// prints the summaries each function ended up with. Exit status 0 when there is no error,
    /// 1 when there is one. The user's store is never read or written.
    Check(CheckArgs),

    /// EXPERIMENT: write the skeleton of a flowy file for a Java import's `native` methods.
    ///
    /// Writes one empty `def` per `native` method of the import, with its parameters laid out
    /// as the import numbers them, and beside it a model file of `bridge` rules that joins each
    /// method to its `def`. Fill in the bodies (see `ctadl check`), import the flowy file, and
    /// index it with the Java import and the bridge file:
    ///
    ///   ctadl stub-natives app -o natives.tnt
    ///   ctadl check natives.tnt
    ///   ctadl import natives.tnt -n natives
    ///   ctadl index proj app natives --no-native-libs --models natives.bridge.ctadl
    StubNatives(StubNativesArgs),
}

#[derive(Debug, Args)]
pub struct StubNativesArgs {
    /// The Java import (dex, apk, jar) whose `native` methods to stub
    pub name: String,

    /// The flowy file to write. The bridge file goes beside it, with the extension
    /// `.bridge.ctadl`.
    #[arg(long, short)]
    pub output: PathBuf,

    /// Overwrite the output files if they exist
    #[arg(long)]
    pub force: bool,

    /// A native library import (pcode or C) to read beside the native imports under NAME, such
    /// as one imported on its own with `ctadl import -l pcode`; repeatable. Each `def` is then
    /// commented with the library function that implements its method, found as the index's JNI
    /// bridge finds it. The libraries' code is not read, only their symbol tables and
    /// `RegisterNatives` tables.
    #[arg(long = "lib", value_name = "IMPORT")]
    pub libs: Vec<String>,

    /// Stub only the methods the taint of an absorbing query reaches: the callees the
    /// `C0007.absorbing-function` results of this SARIF file name, as `ctadl query` writes it
    /// for a model file with `query(source -> each absorbing);` and the sources of interest, on
    /// a project of the Java import indexed without its libraries. Repeatable; the methods any
    /// file names are stubbed. Without it, every `native` method is.
    #[arg(long = "absorbed", value_name = "SARIF")]
    pub absorbed: Vec<PathBuf>,
}

#[derive(Debug, Args)]
pub struct CheckArgs {
    /// The flowy files to check. Each is checked as the program of its own import, as `ctadl
    /// import` would compile it: a call or a global reaches only within its file. With
    /// `--against`, the files are compared with the Java import together, so a `native` method
    /// is missing only when no file defines it.
    #[arg(required = true, num_args = 1..)]
    pub files: Vec<PathBuf>,

    /// Write one JSON document instead of text
    #[arg(long)]
    pub json: bool,

    /// Exit 1 on a warning too
    #[arg(long)]
    pub deny_warnings: bool,

    /// Also check the file against this Java import (dex, apk, jar, xapk), which the file's
    /// functions summarize the `native` methods of (see `ctadl stub-natives`).
    ///
    /// Warns about a quoted field no code of the import loads or stores, such as a mistyped
    /// Java field name, and about a `def` named like a JNI symbol that no longer matches a
    /// `native` method of the import: its bridge rule would join nothing. This reads the
    /// import from the store, which takes seconds for a large app, so leave it out while
    /// editing and pass it now and then.
    #[arg(long, value_name = "IMPORT")]
    pub against: Option<String>,

    /// With `--against`, the files hold only part of the `native` methods, such as one author's
    /// share of a `ctadl stub-natives` file: do not warn about the methods they leave out
    /// (`stub-missing`). Check the whole set without it once the parts are done.
    #[arg(long, requires = "against")]
    pub partial: bool,
}

#[derive(Debug, Args)]
pub struct DiffIndexArgs {
    /// The first index: an index directory, or the name of a project in the store.
    #[arg(value_name = "A")]
    pub a: String,

    /// The second index, named the same way.
    #[arg(value_name = "B")]
    pub b: String,

    /// The most differing rows printed per table and side.
    #[arg(long, value_name = "N", default_value_t = 20)]
    pub limit: usize,

    /// Compare only this table (repeatable), by name (`call`) or file name (`call.parquet`).
    #[arg(long = "table", value_name = "NAME")]
    pub tables: Vec<String>,

    /// Compare only the rows about a function whose name contains SUBSTR. Rows about no
    /// function, such as those of `paths`, are left out.
    #[arg(long, value_name = "SUBSTR")]
    pub function: Option<String>,

    /// Print the report as one JSON document.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct DiffQueryArgs {
    /// The first SARIF file.
    #[arg(value_name = "A")]
    pub a: PathBuf,

    /// The second SARIF file.
    #[arg(value_name = "B")]
    pub b: PathBuf,

    /// The most differing rows printed per side, for each of results, connections,
    /// notifications, invocations and queries.
    #[arg(long, value_name = "N", default_value_t = 20)]
    pub limit: usize,

    /// Print the report as one JSON document.
    #[arg(long)]
    pub json: bool,

    /// Compare each result whole, path and absorbing results included, rather than which
    /// sources reach which sinks or absorptions. Accepts a file whose path result lacks `source`
    /// or `sink`, whose absorbing result lacks `source` or `absorbed`, or whose recorded query
    /// lacks its form.
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Args)]
pub struct InitModelArgs {
    /// Path where the template model file will be written (defaults to model.ctadl)
    #[arg(default_value = "model.ctadl")]
    pub output: PathBuf,
}

#[derive(Debug, Args)]
pub struct MigrateModelsArgs {
    /// The JSON / JSON5 / JSONL model file to translate.
    pub input: PathBuf,

    /// Where to write the Portcullis file. Defaults to the input with a `.ctadl` extension; `-`
    /// writes to standard output.
    #[arg(short, long)]
    pub output: Option<PathBuf>,

    /// Check the translated file loads, and report what it says, without writing anything.
    #[arg(long)]
    pub dry_run: bool,

    /// A language the file is for (repeatable), as a generator's `in` names one. A rule that only
    /// another language could match is left out.
    #[arg(long = "language", value_name = "LANGUAGE")]
    pub languages: Vec<String>,
}

impl Command {
    fn import_artifact(&self) -> &PathBuf {
        match self {
            Command::Import(args) => &args.artifact,
            Command::Go(args) => &args.artifacts[0],
            _ => panic!("command does not have an artifact"),
        }
    }
}

#[derive(Debug, Args)]
pub struct ImportArgs {
    /// Artifact to import (file or directory)
    ///
    /// Examples: foo.dex, lib.jar, Bar.class, ./c_sources/
    pub artifact: PathBuf,

    /// Name for the artifact. Uses filename by default
    #[arg(long, short)]
    pub name: Option<String>,

    /// Language/IR family for the artifact, or auto to detect it
    #[arg(long, short, value_enum, default_value_t = ImportLanguage::Auto)]
    pub language: ImportLanguage,

    /// Re-import even when an up-to-date import already exists.
    ///
    /// By default, an import is skipped when an import of the same name already
    /// exists whose stored artifact path and content hash match the artifact being
    /// imported, and likewise each of an APK's native libraries whose bytes are
    /// unchanged. This avoids re-doing the (potentially expensive) translation, above
    /// all the disassembly of native libraries. Pass this to redo it anyway, e.g. to
    /// pick up import-time output that a newer ctadl produces.
    #[arg(long)]
    pub force: bool,

    /// Do not import the native libraries packaged inside an APK.
    ///
    /// By default, importing an APK also disassembles the `.so` files under
    /// `lib/<abi>/` and imports each as its own program, so that Java `native`
    /// methods link to their implementations. Pass this to import only the Dex.
    #[arg(long)]
    pub no_native_libs: bool,

    /// Import an APK's native libraries for this ABI (e.g. armeabi-v7a).
    ///
    /// An APK usually ships the same library built for several ABIs; they are copies
    /// of one program, so only one is imported. The default picks the first available
    /// of arm64-v8a, armeabi-v7a, armeabi, x86_64, x86.
    #[arg(long, value_name = "ABI")]
    pub native_abi: Option<String>,

    /// Import a .NET directory's framework and BCL assemblies too (`System.*`,
    /// `Microsoft.Extensions.*`, `mscorlib`, ...).
    ///
    /// By default only the application's own assemblies are imported, and the framework's
    /// are read for their metadata alone: base types, interfaces, type forwarders. A
    /// self-contained publish ships some 200 of them.
    #[arg(long)]
    pub include_framework: bool,

    /// Number of threads the import may use: to lower code, and for Ghidra to analyze and
    /// decompile native code.
    ///
    /// `0`, the default, or `-j` with no value, lowers on as many threads as there are cores, up
    /// to 16. An APK's native libraries and an app bundle's splits are imported several at once,
    /// and share that many cores: each Ghidra run gets a share sized to its library. A single
    /// native artifact's Ghidra run gets them all, or, with `0`, is left to itself, which uses
    /// every core the OS reports. Ghidra's JVM is capped at the threads it is given.
    ///
    /// The Ghidra runs going at once also share a memory budget, half of physical memory unless
    /// the CTADL_IMPORT_MEMORY environment variable sets it (`48G`, `4096M`); each run's heap
    /// is capped at its share.
    #[arg(
        short = 'j',
        long,
        num_args = 0..=1,
        default_value_t = 0,
        default_missing_value = "0",
        value_name = "N"
    )]
    pub jobs: usize,
}

#[derive(Debug, Clone, ValueEnum, Copy)]
pub enum ImportLanguage {
    /// Treat as JVM bytecode inputs (e.g., .class)
    Jvm,
    /// Treat as JVM bytecode JAR inputs
    Jar,
    /// Treat as Android DEX inputs (e.g., .dex)
    Dex,
    /// Treat as Android APK inputs
    Apk,
    /// Treat as an Android app bundle (`.xapk`), a ZIP of split APKs. Each split is imported
    /// through the APK path, so the Dex in the base and the libraries in `config.<abi>.apk`
    /// are co-indexed by naming the bundle.
    Xapk,
    /// Treat as C files
    C,
    /// Treat as Lua source files (parsed with the tree-sitter Lua grammar)
    Lua,
    /// Treat as PHP source files (parsed with the tree-sitter PHP grammar)
    Php,
    /// Python source or compiled bytecode.
    Python,
    /// Export pcode via Ghidra. The artifact may be a binary to import, an existing
    /// local Ghidra project (`<name>.gpr` or its directory), or a Ghidra Server
    /// repository URL (`ghidra://…`).
    Pcode,
    /// Treat as Flowy file
    Flowy,
    /// Treat as a .NET assembly (`.dll`/`.exe`), or a directory of them (a published app)
    Cil,
    /// Infer from extension/content
    Auto,
}

#[derive(Debug, Args)]
pub struct InspectArgs {
    /// Imported artifact name, index name, or a path to a file in the store.
    pub name: Option<String>,

    /// Instead of summary statistics, pretty-print the imported IR. Prints every function
    /// unless `--function` narrows the set. Requires an imported artifact name.
    #[arg(long, requires = "name")]
    pub dump_ir: bool,

    /// With `--dump-ir`, only print functions whose name contains this substring.
    #[arg(long, value_name = "SUBSTR", requires = "dump_ir")]
    pub function: Option<String>,

    /// Write the index (assign-like) graph of this project to a Graphviz DOT file. Requires a
    /// project name; conflicts with `--dump-ir`.
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with = "dump_ir",
        requires = "name"
    )]
    pub dump_index_graph: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ReportArgs {
    /// Analysis project or imported program name. Naming a project reports on every program
    /// in it, sub-imports included -- an APK's splits and native libraries each get their own
    /// section, because the class hierarchy is per program.
    pub name: String,

    /// Output file path. Defaults to `-`, meaning stdout.
    #[arg(long, short, default_value = "-")]
    pub output: PathBuf,

    /// Output format: `text` to read, `json` to track the numbers across runs.
    #[arg(long, short, value_enum, default_value_t = ReportFormat::Text)]
    pub format: ReportFormat,

    /// How many rows the worst-signature and most-called-method lists carry.
    #[arg(long, default_value_t = 10, value_name = "N")]
    pub top: usize,

    /// Skip the expensive recursion and strongly-connected-component section.
    #[arg(long)]
    pub no_recursion: bool,

    /// Load additional models from one or more model files (`.ctadl`, or the deprecated JSON
    /// formats), as `ctadl index` would. The report reads nothing but writes the `policy` section
    /// against them, so this is how to see what a `dispatch` model would cover before re-indexing.
    #[arg(long, short, action = clap::ArgAction::Append, value_name = "FILE")]
    pub models: Vec<PathBuf>,

    /// Suppress the built-in default models, leaving `--models` as the complete set.
    #[arg(long)]
    pub no_default_models: bool,

    /// The call-resolution policy the `policy` section simulates. Give the same values as
    /// `ctadl index` and the two agree. See `ctadl index --help`.
    #[arg(long, default_value_t = ctadl_ascent::codegen::DEFAULT_CHA_THRESHOLD)]
    pub cha_threshold: usize,

    /// `--cha-threshold` for interface-dispatched sites. Defaults to `--cha-threshold`.
    #[arg(long)]
    pub cha_threshold_interface: Option<usize>,

    /// Whether a matched dispatch model beats the threshold or the other way round.
    #[arg(long, value_enum, default_value_t = DispatchOrder::ModelFirst)]
    pub dispatch_order: DispatchOrder,
}

/// The call-resolution strategy, and the ladder flags `--strategy mixed` reads.
#[derive(Debug, Clone, Args)]
pub struct CallPolicyArgs {
    /// Call resolution strategy: cha, hi, mixed, legacy-mixed
    ///
    /// `mixed` is the ladder: an `invoke-super` resolves to its one real target, then a
    /// dispatch model, then the threshold below, then hybrid inlining. `legacy-mixed` is CHA
    /// when the site has exactly one target and hybrid inlining otherwise. Both are `hi` for a
    /// PHP import.
    #[arg(long, value_enum, default_value_t = CallResolutionStrategy::Mixed)]
    pub strategy: CallResolutionStrategy,

    /// Resolve a call site with CHA when it has at most this many targets, and defer it to
    /// hybrid inlining above that. `--strategy mixed` only.
    ///
    /// `0` resolves nothing with CHA; a very large value never defers. Raising it leaves less
    /// to hybrid inlining but costs the index engine: on a program with a large recursive
    /// strongly connected component the CHA edges it adds are superlinear in the fixpoint. The
    /// default is where that cost starts; going higher is worth it only when the extra
    /// precision is.
    #[arg(long, default_value_t = ctadl_ascent::codegen::DEFAULT_CHA_THRESHOLD)]
    pub cha_threshold: usize,

    /// `--cha-threshold` for interface-dispatched sites, which are a different population:
    /// about a tenth of them resolve to a single target against four fifths of ordinary
    /// virtual calls. Defaults to `--cha-threshold`.
    #[arg(long)]
    pub cha_threshold_interface: Option<usize>,

    /// Ignore `find: "dispatch"` models, so every site takes the threshold instead.
    #[arg(long)]
    pub no_dispatch_models: bool,

    /// Ignore `find: "dispatch"` models at interface-dispatched sites only.
    #[arg(long)]
    pub no_dispatch_models_interface: bool,

    /// Whether a matched dispatch model beats the threshold or the other way round.
    ///
    /// `model-first` takes a modelled signature out of the analysis whatever its target count.
    /// `threshold-first` resolves a signature with few enough targets exactly even when a model
    /// matches it, for a precision-sensitive run.
    #[arg(long, value_enum, default_value_t = DispatchOrder::ModelFirst)]
    pub dispatch_order: DispatchOrder,
}

impl CallPolicyArgs {
    /// The ladder flags as one policy. `--cha-threshold-interface` defaults to
    /// `--cha-threshold`, so setting one flag gives one threshold and the second exists only
    /// for the population that behaves differently.
    ///
    /// Warns when a ladder flag is given with a strategy that does not read it: the policy is
    /// recorded in the index config as given either way, so a silent no-op would be
    /// indistinguishable from a policy that took effect.
    pub fn call_policy(&self) -> CallPolicy {
        let policy = CallPolicy {
            cha_threshold: self.cha_threshold,
            cha_threshold_interface: self.cha_threshold_interface.unwrap_or(self.cha_threshold),
            dispatch_models: !self.no_dispatch_models,
            dispatch_models_interface: !self.no_dispatch_models
                && !self.no_dispatch_models_interface,
            order: self.dispatch_order,
        };
        if self.strategy != CallResolutionStrategy::Mixed && policy != CallPolicy::default() {
            log::warn!(
                "the call-policy flags apply to --strategy mixed; --strategy {:?} ignores them",
                self.strategy
            );
        }
        policy
    }
}

#[derive(Debug, Args)]
pub struct IndexArgs {
    /// Name for the analysis project (index name)
    pub name: String,

    /// One or more imported program names to co-index (from import step). If none given, assumes
    /// the project name also refers to the import.
    pub progs: Vec<String>,

    /// Load summaries from one or more previously indexed projects and map them into the current project.
    /// The summaries are filtered to functions that exist in the current project, including native
    /// targets linked by the JNI bridge: a summary project's native libraries (their symbol and
    /// `RegisterNatives` tables, not their code) are available to link this project's Java
    /// `native` methods against. Can be specified multiple times to load from multiple projects.
    #[arg(long, short, action = clap::ArgAction::Append, id = "NAME")]
    pub summary: Vec<String>,

    /// Do not co-index the native libraries imported out of an APK or XAPK.
    ///
    /// The index-time counterpart of `ctadl import --no-native-libs`: naming an APK normally
    /// also indexes every `.so` imported out of it, and this drops those (the `pcode`
    /// sub-imports) while keeping an XAPK's split APKs. An import named explicitly is always
    /// kept. Use it with `--summary` to index the Java half of an app against a project that
    /// indexed one of its libraries on its own:
    ///
    ///   ctadl index xproj app__arm64-v8a__libX
    ///   ctadl index appproj app --no-native-libs --summary xproj
    #[arg(long)]
    pub no_native_libs: bool,

    /// Load additional models from one or more files. Can be specified multiple times to load
    /// multiple model files. This option is used primarily to provide propagation models, which
    /// provide function summaries for indexing external or hard-to-analyze code.
    ///
    /// A `.ctadl` (or `.dl`) file is written in Portcullis, which is what the engine runs;
    /// `.json`, `.json5` and `.jsonl` are the older model-generator format, deprecated: such a
    /// file is migrated to Portcullis as it is loaded. `ctadl migrate-models` converts one for
    /// good.
    #[arg(long, short, action = clap::ArgAction::Append)]
    pub models: Vec<PathBuf>,

    /// Do not load the built-in default propagation models for the imported language.
    ///
    /// CTADL ships one default model file per frontend family (Java, native, Lua) and loads the
    /// one matching each import. Pass this to index against `--models` alone -- for an A/B
    /// measurement of what the defaults add, or when a model file is meant to be the complete
    /// story.
    #[arg(long)]
    pub no_default_models: bool,

    /// Do not link Java `native` methods to their native implementations.
    ///
    /// When a Java/Dex artifact is co-indexed with native code, CTADL joins each `native` method
    /// to the `Java_…` symbol implementing it, mapping arguments across the JNI ABI's two-slot
    /// shift so taint flows both ways. Pass this to measure what the bridge contributes. See
    /// `ctadl_ascent::languages::jni`.
    #[arg(long)]
    pub no_jni_bridge: bool,

    /// Ignore the `RegisterNatives` tables recovered from a native library at import time.
    ///
    /// Most Android apps bind their natives at run time, from `JNI_OnLoad`, rather than through
    /// the `Java_…` symbol convention; CTADL recovers those bindings out of the library's data
    /// sections when it imports it. Pass this to link by symbol name alone -- an A/B measurement
    /// of what the registry contributes, with no re-import needed. Implied by
    /// `--no-jni-bridge`. See `ctadl_ascent::languages::jni::registry`.
    #[arg(long)]
    pub no_jni_registry: bool,

    #[command(flatten)]
    pub call: CallPolicyArgs,

    /// Prune unreachable CFG nodes before SSA transformation.
    ///
    /// On by default: SSA/dominator construction requires every block to be
    /// reachable from entry, and real disassembled binaries routinely contain
    /// unreachable blocks. Pass `--prune-unreachable-cfg-nodes=false` to disable
    /// pruning explicitly (e.g. for inputs known to be fully connected).
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    pub prune_unreachable_cfg_nodes: Option<bool>,

    /// Enable the aliasing summary rule during indexing.
    ///
    /// On by default. The rule turns aliased stores into summaries that re-enter as assignments,
    /// which can cause combinatorial blowup of the `locals` relation on pointer-heavy binaries.
    /// Pass `--alias-rule=false` to disable it.
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    pub alias_rule: Option<bool>,

    /// How the flows of a resolved indirect or virtual call are kept apart by caller.
    ///
    /// `decision` (the default) tags each flow with the set of decisions -- which formal held
    /// which target -- it holds under, so every caller that passed that target gets the flow
    /// and no other caller does. `collapse` does the same but gives up the set the moment two
    /// decisions meet at a flow, sharing that flow among every caller that passed any target:
    /// coarser, and far cheaper on a function that thousands of targets reach. `none` shares
    /// the resolved callee's flows among all callers, which is the cheapest and the least
    /// precise.
    #[arg(long, default_value = "decision")]
    pub hybrid_context: HybridContext,

    /// How the index engine pairs a function's conditional summaries with the calls that
    /// established a decision at it (rule 3.2 of hybrid inlining). `sets` (the default) and
    /// `unfold` join on the decision exactly; `scan` joins on the function and filters, which
    /// is quadratic on functions that many decisions reach. Same result under all three.
    #[arg(long, default_value = "sets")]
    pub context_join: ContextJoin,

    /// Number of threads to compute the flow relation with.
    ///
    /// Unset, the parallel engine runs on 4 threads, with either storage. `1` runs
    /// the serial index engine. Any larger value runs the parallel engine on exactly that many
    /// threads. `0`, or `-j` with no value, uses every core the OS reports. Both engines
    /// evaluate the same rules and derive the same relations. The IR passes that run before the
    /// engine (SSA and its cleanups) use the same number of threads.
    #[arg(short = 'j', long, num_args = 0..=1, default_missing_value = "0", value_name = "N")]
    pub jobs: Option<usize>,

    /// Experimental: keep the largest relations in memory-mapped LSM files instead of in-memory
    /// tries.
    ///
    /// The relations that dominate the index's memory (`locals`, `assign_like` and the
    /// propagation relations built from them) then live mostly in run files under `$TMPDIR`,
    /// read through the page cache, with only a write buffer per index in memory: a run that
    /// would not fit in RAM can finish, at some cost in time. Runs on as many threads as `-j`
    /// says, as the in-memory engine does.
    #[arg(long)]
    pub lsm: bool,

    /// With `--lsm`, how many entries each index buffers in memory before writing them out as
    /// a run file. Larger buffers mean fewer, larger runs (faster lookups) and more memory.
    /// Under `-j`, an index's writes are buffered in shards, which together hold up to four
    /// times this many.
    #[arg(long, requires = "lsm", value_name = "ENTRIES")]
    pub lsm_memtable_limit: Option<usize>,

    /// With `--lsm`, the most memory the LSM's write buffers may hold at once, all of them
    /// together, e.g. `512M` or `4G` (powers of 1024; a bare number is bytes).
    ///
    /// The buffers never hold more than this together, on any number of threads: a buffer
    /// that needs more than the budget has left is written out as a run file first, so a
    /// machine with little RAM can index a program that would otherwise not fit. The runs
    /// themselves are read through the page cache, which the OS shrinks under pressure. The
    /// budget does not cover the rest of the index: the relations kept in memory and the
    /// program's facts still take what they take.
    #[arg(long, requires = "lsm", value_name = "SIZE", value_parser = parse_size)]
    pub lsm_memory_budget: Option<usize>,

    /// Stop the fixpoint after this many seconds of wall-clock time, and save what it derived by
    /// then.
    ///
    /// Without this flag the limit comes from `CTADL_INDEX_TIMEOUT_SECS`; without either, the
    /// index runs to its fixpoint. The limit is checked only between iterations, so a run can
    /// overshoot it. The index record (`index_config.json`) and `profile.json` state the limit
    /// and whether the fixpoint was reached.
    #[arg(long, value_name = "SECS")]
    pub index_timeout: Option<u64>,

    /// Stop the fixpoint once the process's memory footprint reaches this size, e.g. `12G` or
    /// `4096M` (powers of 1024; a bare number is bytes), and save what it derived by then, as
    /// `--index-timeout` does.
    ///
    /// The footprint is the whole process's (facts, IR and the index's stores, not only the
    /// fixpoint's relations), read only between fixpoint iterations. It is not a hard cap: a run
    /// stops past the limit by up to one iteration's growth, and saving the index can use more.
    /// With `--index-timeout` too, the run stops at whichever limit it reaches first. macOS and
    /// Linux only. The index record (`index_config.json`) and `profile.json` state the limit and
    /// which limit stopped the run.
    #[arg(long, value_name = "SIZE", value_parser = parse_size)]
    pub index_memory_limit: Option<usize>,

    /// How stack slots of native code are promoted to locals before SSA.
    ///
    /// A slot whose address escapes (passed to a call, stored, copied, returned) stays in
    /// memory, and the policy says how far an escaped address reaches: `window:N` (the next N
    /// slots; `window:8` is the default), `exact` (the slot alone) or `above` (every slot above
    /// it). `off` promotes nothing.
    ///
    /// Experimental: `full` promotes every slot, escaped or not, in a function with more than
    /// 1000 direct stack accesses (`full:N` for another threshold), and `window:8` elsewhere. It
    /// cuts the index of a large native function by a large factor, but a callee or a copy of
    /// the address no longer sees what the function stored directly. Each function where this
    /// may lose flows is named in the index's `notifications.sarif` and in the query's SARIF. A
    /// model's `modes: ["mem2reg-full"]` or `["mem2reg-window"]` forces or forbids it for one
    /// function.
    #[arg(
        long,
        value_name = "POLICY",
        default_value = "window:8",
        value_parser = parse_mem2reg
    )]
    pub mem2reg: Mem2RegFlag,
}

/// The value of `--mem2reg`: `None` is `off`.
#[derive(Debug, Clone, Copy)]
pub struct Mem2RegFlag(Option<ctadl_ir::ssa::Mem2Reg>);

fn parse_mem2reg(s: &str) -> Result<Mem2RegFlag, String> {
    if s == "off" {
        return Ok(Mem2RegFlag(None));
    }
    ctadl_ir::ssa::Mem2Reg::parse(s)
        .map(|m| Mem2RegFlag(Some(m)))
        .ok_or_else(|| {
            format!("`{s}` is not a policy; use window:N, exact, above, full, full:N or off")
        })
}

/// Parses a size like `512M`, `1.5G` or `4096`: a number with an optional `K`, `M`, `G` or
/// `T` suffix (powers of 1024, any case, optionally followed by `B` or `iB`).
fn parse_size(s: &str) -> Result<usize, String> {
    let s = s.trim();
    let digits = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (number, unit) = s.split_at(digits);
    let number: f64 = number
        .parse()
        .map_err(|_| format!("`{s}` is not a size, like 512M or 4G"))?;
    let unit = unit.trim().to_ascii_uppercase();
    let unit = unit
        .strip_suffix("IB")
        .or_else(|| unit.strip_suffix('B'))
        .unwrap_or(&unit);
    let scale: u64 = match unit {
        "" => 1,
        "K" => 1 << 10,
        "M" => 1 << 20,
        "G" => 1 << 30,
        "T" => 1 << 40,
        _ => return Err(format!("unknown size unit in `{s}`; use K, M, G or T")),
    };
    Ok((number * scale as f64) as usize)
}

#[derive(Debug, Args)]
pub struct QueryArgs {
    /// Analysis project (index) name
    pub name: String,

    /// The query to run, or load additional models from one or more files. Can be specified
    /// multiple times to load multiple model files. A `.ctadl` (or `.dl`) file is written in
    /// Portcullis; `.json`, `.json5` and `.jsonl` are the older model-generator format,
    /// deprecated, and migrated to Portcullis as they are loaded.
    #[arg(long, short, action = clap::ArgAction::Append)]
    pub models: Vec<PathBuf>,

    /// Output file path (defaults to results.sarif)
    #[arg(long, short, default_value = "results.sarif")]
    pub output: PathBuf,

    /// Indent the SARIF. It is written compact by default, with no whitespace between tokens;
    /// `jq .` pretty-prints a compact file too
    #[arg(long)]
    pub pretty: bool,

    /// Dump the taint graph to a dot file
    #[arg(long)]
    pub dump_taint_graph: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct GoArgs {
    /// Analysis project (index) name. Inferred from the first artifact by default
    #[arg(long, short)]
    pub name: Option<String>,

    /// Load additional models from one or more files. Can be specified multiple times to load
    /// multiple model files. A `.ctadl` (or `.dl`) file is written in Portcullis; `.json`,
    /// `.json5` and `.jsonl` are the older model-generator format, deprecated, and migrated to
    /// Portcullis as they are loaded.
    #[arg(long, short, action = clap::ArgAction::Append)]
    pub models: Vec<PathBuf>,

    /// Do not load the built-in default propagation models for the imported language.
    /// See `ctadl index --help`.
    #[arg(long)]
    pub no_default_models: bool,

    /// Do not link Java `native` methods to their native implementations.
    /// See `ctadl index --help`.
    #[arg(long)]
    pub no_jni_bridge: bool,

    /// Ignore the `RegisterNatives` tables recovered at import time.
    /// See `ctadl index --help`.
    #[arg(long)]
    pub no_jni_registry: bool,

    /// One or more artifacts to import in this one-shot flow
    #[arg(required = true)]
    pub artifacts: Vec<PathBuf>,

    /// Output file path (defaults to results.sarif)
    #[arg(long, short, default_value = "results.sarif")]
    pub output: PathBuf,

    /// Indent the SARIF. See `ctadl query --help`.
    #[arg(long)]
    pub pretty: bool,

    /// Dump the taint graph to a dot file
    #[arg(long)]
    pub dump_taint_graph: Option<PathBuf>,

    #[command(flatten)]
    pub call: CallPolicyArgs,

    /// Language/IR family for the artifact, or auto to detect it
    #[arg(long, short, value_enum, default_value_t = ImportLanguage::Auto)]
    pub language: ImportLanguage,

    /// Re-import artifacts even when an up-to-date import already exists.
    /// See `ctadl import --help`.
    #[arg(long)]
    pub force: bool,

    /// Do not import the native libraries packaged inside an APK.
    /// See `ctadl import --help`.
    #[arg(long)]
    pub no_native_libs: bool,

    /// Import an APK's native libraries for this ABI (e.g. armeabi-v7a).
    /// See `ctadl import --help`.
    #[arg(long, value_name = "ABI")]
    pub native_abi: Option<String>,

    /// Import a .NET directory's framework and BCL assemblies too.
    /// See `ctadl import --help`.
    #[arg(long)]
    pub include_framework: bool,

    /// Number of threads to import and index with. Unset, the import uses every core and the
    /// index uses 4 threads, as `ctadl import` and `ctadl index` do by default.
    /// See `ctadl import --help` and `ctadl index --help`.
    #[arg(short = 'j', long, num_args = 0..=1, default_missing_value = "0", value_name = "N")]
    pub jobs: Option<usize>,

    /// Index with the LSM storage. See `ctadl index --help`.
    #[arg(long)]
    pub lsm: bool,

    /// See `ctadl index --help`.
    #[arg(long, requires = "lsm", value_name = "ENTRIES")]
    pub lsm_memtable_limit: Option<usize>,

    /// See `ctadl index --help`.
    #[arg(long, requires = "lsm", value_name = "SIZE", value_parser = parse_size)]
    pub lsm_memory_budget: Option<usize>,

    /// Stop the index's fixpoint after this many seconds; `CTADL_INDEX_TIMEOUT_SECS` when absent.
    /// The run can overshoot the limit. See `ctadl index --help`.
    #[arg(long, value_name = "SECS")]
    pub index_timeout: Option<u64>,

    /// Stop the index's fixpoint once the process's memory footprint reaches this size. See
    /// `ctadl index --help`.
    #[arg(long, value_name = "SIZE", value_parser = parse_size)]
    pub index_memory_limit: Option<usize>,
}

fn main() -> anyhow::Result<()> {
    ctadl_ascent::init();
    let cli = Cli::parse();

    // Apply the global store override before any store interaction. This sets the
    // store root directly to the given directory (no `ctadl` subdirectory).
    if let Some(dir) = &cli.store
        && !matches!(cli.cmd, Command::Check(_))
    {
        project::init_store_path(Some(dir))
            .map_err(|e| anyhow::anyhow!("failed to initialize store path: {}", e))?;
    }

    match &cli.cmd {
        Command::Import(args) => {
            init_import_threads(args.jobs);
            import_artifact_to_store(args).with_context(|| {
                format!(
                    "importing artifact from: '{}'",
                    cli.cmd.import_artifact().display()
                )
            })?;
        }
        Command::Index(args) => {
            // If no programs are supplied, fall back to using the project name as the sole program.
            let effective_progs = if args.progs.is_empty() {
                vec![args.name.clone()]
            } else {
                args.progs.clone()
            };
            // Pass the original args; the indexing function will handle the fallback.
            index_artifacts_to_store(args)
                .with_context(|| format!("running 'index' artifacts: {:?}", effective_progs))?;
        }
        Command::Query(args) => {
            query_project(args)
                .with_context(|| format!("running 'query' project: {:?}", args.name))?;
        }
        Command::Inspect(args) => {
            inspect_artifact(args)
                .with_context(|| format!("running 'inspect' artifact: {:?}", args.name))?;
        }
        Command::DiffIndex(args) => std::process::exit(diff_index(args)),
        Command::DiffQuery(args) => std::process::exit(diff_query(args)),
        Command::Check(args) => {
            std::process::exit(check_flowy(args, cli.store.as_deref()).with_context(|| {
                format!(
                    "checking {}",
                    args.files
                        .iter()
                        .map(|f| f.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?)
        }
        Command::StubNatives(args) => {
            stub_natives(args).with_context(|| format!("stubbing natives of '{}'", args.name))?;
        }
        Command::Report(args) => {
            report_project(args)
                .with_context(|| format!("running 'report' project: {:?}", args.name))?;
        }
        Command::Go(args) => {
            // Here, and again in `cli::index`, so an unsupported limit fails before any import.
            if args.index_memory_limit.is_some() {
                cli::check_memory_limit_supported()?;
            }
            // Use the user-provided name or one derived from the first artifact.
            let name = match &args.name {
                Some(n) => n.clone(),
                None => {
                    let first = &args.artifacts[0];
                    let inferred = project::artifact_name(first)?
                        .as_os_str()
                        .to_str()
                        .ok_or_else(|| anyhow::anyhow!("error converting filename to string"))?
                        .to_string();
                    if args.artifacts.len() > 1 {
                        log::warn!(
                            "no project name given (-n); using '{}' inferred from the first artifact",
                            inferred
                        );
                    }
                    inferred
                }
            };

            // The pool is the process's, and outlives the import into indexing and querying, so
            // it is sized only on request; an APK's import budgets its own threads either way.
            if let Some(jobs) = args.jobs {
                init_import_threads(jobs);
            }
            let mut imported_names = Vec::new();
            for artifact in &args.artifacts {
                let import_args = ImportArgs {
                    artifact: artifact.clone(),
                    name: None,
                    language: args.language,
                    force: args.force,
                    no_native_libs: args.no_native_libs,
                    native_abi: args.native_abi.clone(),
                    include_framework: args.include_framework,
                    jobs: args.jobs.unwrap_or(0),
                };
                let name = import_artifact_to_store(&import_args).with_context(|| {
                    format!("importing artifact from: '{}'", artifact.display())
                })?;
                imported_names.push(name);
            }

            index_artifacts_to_store(&IndexArgs {
                name: name.clone(),
                progs: imported_names.clone(),
                summary: vec![],
                no_native_libs: false,
                models: args.models.clone(),
                no_default_models: args.no_default_models,
                no_jni_bridge: args.no_jni_bridge,
                no_jni_registry: args.no_jni_registry,
                call: args.call.clone(),
                prune_unreachable_cfg_nodes: None,
                alias_rule: None,
                hybrid_context: HybridContext::default(),
                context_join: ContextJoin::default(),
                jobs: args.jobs,
                lsm: args.lsm,
                lsm_memtable_limit: args.lsm_memtable_limit,
                lsm_memory_budget: args.lsm_memory_budget,
                mem2reg: Mem2RegFlag(ctadl_ir::ssa::Pipeline::index_default().mem2reg),
                index_timeout: args.index_timeout,
                index_memory_limit: args.index_memory_limit,
            })
            .with_context(|| format!("running 'index' artifacts: {:?}", imported_names))?;

            query_project(&QueryArgs {
                name: name.clone(),
                models: args.models.clone(),
                output: args.output.clone(),
                pretty: args.pretty,
                dump_taint_graph: args.dump_taint_graph.clone(),
            })
            .with_context(|| format!("running 'query' project: {:?}", name))?;
        }
        Command::InitModel(args) => {
            handle_init_model(args).context("running 'init-model'")?;
        }
        Command::MigrateModels(args) => {
            handle_migrate_models(args).context("running 'migrate-models'")?;
        }
    };

    Ok(())
}

fn handle_migrate_models(args: &MigrateModelsArgs) -> anyhow::Result<()> {
    use ctadl_ascent::models::portcullis;

    for language in &args.languages {
        if ctadl_ascent::project::ArtifactLanguage::from_name(language).is_none() {
            anyhow::bail!("--language {language:?} is not a language ctadl imports");
        }
    }
    let languages: Vec<&str> = args.languages.iter().map(String::as_str).collect();
    let languages = (!languages.is_empty()).then_some(languages.as_slice());
    // A generator that cannot be translated exactly fails the whole file, `--dry-run` included:
    // writing the rest would silently drop it. Every such generator is listed, not just the
    // first, so one run is enough to see what needs fixing.
    let (text, report) = match portcullis::migrate::migrate_file(&args.input, languages) {
        Ok(migrated) => migrated,
        Err(ctadl_ascent::error::Error::JsonModel(errors)) => anyhow::bail!(
            "{} cannot be migrated exactly; nothing was written:\n{errors}",
            args.input.display()
        ),
        Err(e) => {
            return Err(e).with_context(|| format!("migrating {}", args.input.display()));
        }
    };

    // Loading it is part of migrating it. A file that translates but does not check is worse
    // than a failure: it would be discovered on the next index, against an artifact, with the
    // original no longer in play.
    portcullis::PortcullisFile::from_text(args.input.clone(), text.clone())
        .with_context(|| format!("the migration of {} does not load", args.input.display()))?;

    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    eprintln!(
        "{}: {} generator(s) -> {} rule(s)",
        args.input.display(),
        report.generators,
        report.rules
    );

    if args.dry_run {
        return Ok(());
    }
    let output = args
        .output
        .clone()
        .unwrap_or_else(|| args.input.with_extension("ctadl"));
    if output == std::path::Path::new("-") {
        print!("{text}");
    } else {
        std::fs::write(&output, &text).with_context(|| format!("writing {}", output.display()))?;
        eprintln!("wrote {}", output.display());
    }
    Ok(())
}

/// What `ctadl init-model` writes: one source, one sink and one propagation to edit.
const MODEL_TEMPLATE: &str = r#"// A Portcullis model file. The language reference is docs/portcullis.md.
//
// Each rule derives its heads (left of ':-') for every way its body (right of ':-') matches.
// Pass this file to `ctadl query --models` for its sources and sinks, and to
// `ctadl index --models` for its propagations.

// A source: the return value of every method named `readData` is untrusted.
source(F::return) :-
  fun(F, name = N), regex_match(N, "readData");

// A sink: the first argument of `executeQuery`. `name` is the simple name, so this selects every
// `executeQuery` in the program. To pin down one method, test its full name instead:
//   fun(F), F = "Lcom/example/Db;->executeQuery(Ljava/lang/String;)V"
// On an instance method arg(0) is the receiver, so the first argument is arg(1).
sink(F::arg(1)) :-
  fun(F, name = "executeQuery");

// A propagation: `canonicalize_url` returns what its first argument carries. This is a summary
// for code CTADL cannot see, and takes effect at `ctadl index`.
propagation(F::return <- F::arg(0)) :-
  fun(F, name = "canonicalize_url");

// A query says which paths `ctadl query` reports. With none, it reports one path from some
// source to some sink, as if this were written:
//   query(source -> sink);
// For one path to each sink that a source reaches instead:
//   query(source -> each sink);
// A run answers one query. Keep it in a file of its own, passed beside this one to
// `ctadl query --models`: `ctadl query` asks to re-index when a file that declares sources or
// sinks differs from the one `ctadl index` saw, even when only a query in it changed.
"#;

/// Runs `ctadl diff-index` and returns its exit code, as [`Command::DiffIndex`] documents it.
/// An error goes to stderr. The report is flushed before this returns.
fn diff_index(args: &DiffIndexArgs) -> i32 {
    use std::io::Write;

    let opts = ctadl_index_diff::Options {
        limit: args.limit,
        tables: args.tables.clone(),
        function: args.function.clone(),
    };
    let report = match cli::diff_index::diff_indexes(&args.a, &args.b, &opts) {
        Ok(report) => report,
        Err(e) => {
            eprintln!("Error: {e:#}");
            return 2;
        }
    };
    let mut out = std::io::stdout().lock();
    let written = if args.json {
        report.write_json(&mut out).map_err(std::io::Error::from)
    } else {
        report.write_text(&mut out)
    };
    if let Err(e) = written.and_then(|()| out.flush()) {
        eprintln!("Error: writing the report: {e}");
        return 2;
    }
    if report.identical() { 0 } else { 1 }
}

/// Runs `ctadl diff-query` and returns its exit code, as [`Command::DiffQuery`] documents it.
/// An error goes to stderr. The report is flushed before this returns.
fn diff_query(args: &DiffQueryArgs) -> i32 {
    use std::io::Write;

    let opts = ctadl_query_diff::Options {
        limit: args.limit,
        mode: if args.strict {
            ctadl_query_diff::Mode::Full
        } else {
            ctadl_query_diff::Mode::Pairs
        },
    };
    let report = match ctadl_query_diff::diff_query(&args.a, &args.b, &opts) {
        Ok(report) => report,
        Err(e) => {
            eprintln!("Error: {e}");
            return 2;
        }
    };
    let mut out = std::io::stdout().lock();
    let written = if args.json {
        report.write_json(&mut out).map_err(std::io::Error::from)
    } else {
        report.write_text(&mut out)
    };
    if let Err(e) = written.and_then(|()| out.flush()) {
        eprintln!("Error: writing the report: {e}");
        return 2;
    }
    if report.identical() { 0 } else { 1 }
}

fn handle_init_model(args: &InitModelArgs) -> anyhow::Result<()> {
    std::fs::write(&args.output, MODEL_TEMPLATE)
        .with_context(|| format!("writing template model file: '{}'", args.output.display()))?;
    log::info!("Wrote template model file to '{}'", args.output.display());
    Ok(())
}

/// Sizes the rayon pool the import's front ends lower, verify and encode on: `jobs` threads, or
/// with `0`, as many as there are cores, up to [`DEFAULT_MAX_CORES`].
fn init_import_threads(jobs: usize) {
    let threads = match jobs {
        0 => std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(DEFAULT_MAX_CORES),
        n => n,
    };
    if let Err(e) = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build_global()
    {
        log::debug!("the thread pool was already set up: {e}");
    }
}

/// Imports artifacts into the store.
///
/// # Errors
///
/// If there are any errors importing or writing to the store
fn import_artifact_to_store(args: &ImportArgs) -> anyhow::Result<String> {
    let path = &args.artifact;
    let language = autodetect_import_language(path, args.language)?;

    // Use the user-provided name or a derived artifact name.
    let name = match &args.name {
        None => project::artifact_name(path)?.as_os_str(),
        Some(n) => OsStr::new(n),
    }
    .to_str()
    .ok_or(anyhow::anyhow!("error converting filename to string"))?;

    // Unless forced, skip the import when an up-to-date one already exists: the
    // destination is present and the stored artifact path and content hash match.
    let skip_existing = !args.force;
    if skip_existing && project::ArtifactImport::is_up_to_date(name, path)? {
        log::info!(
            "skipping import '{}': destination exists and artifact hash matches",
            name
        );
        return Ok(name.to_string());
    }

    // Create the import
    let config = project::ArtifactImport::try_create(name, language, path)?;
    // The artifact's content hash is recorded once the import succeeds, so that a later import
    // can tell this one is up to date. Hashing a large artifact takes a while, and the import
    // only reads it, so hash it alongside. A Ghidra Server repository can't be content-hashed
    // (it's remote); such artifacts are simply re-imported each time.
    let hash = (!project::is_ghidra_server_url(&config.artifact_path)).then(|| {
        let artifact = config.artifact_path.clone();
        std::thread::spawn(move || project::hash_artifact(&artifact))
    });
    cli::import(
        &config,
        cli::ImportOptions {
            skip_existing,
            native_libs: !args.no_native_libs,
            native_abi: args.native_abi.as_deref(),
            cil_include_framework: args.include_framework,
            jobs: args.jobs,
        },
    )?;
    // Import succeeded: reload the config so we pick up any updates the import wrote
    // (e.g. the pcode importer records `image_base`), then record the hash.
    let mut config = project::ArtifactImport::load_by_name(name)?;
    if let Some(hash) = hash {
        let hash = hash
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        config.hash = Some(hash);
        config.save()?;
    }
    Ok(name.to_string())
}

fn stub_natives(args: &StubNativesArgs) -> anyhow::Result<()> {
    let import = project::ArtifactImport::load_by_name(&args.name)?;
    let libs = args
        .libs
        .iter()
        .map(|name| project::ArtifactImport::load_by_name(name))
        .collect::<Result<Vec<_>, _>>()?;
    let reached = if args.absorbed.is_empty() {
        None
    } else {
        let mut reached = std::collections::HashSet::new();
        for path in &args.absorbed {
            let bytes =
                std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
            reached.extend(
                cli::stub_natives::absorbed_callees(&bytes)
                    .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?,
            );
        }
        Some(reached)
    };
    let stubs = cli::stub_natives::stub_natives(&import, &libs, reached.as_ref())?;
    anyhow::ensure!(
        stubs.natives > 0,
        "import '{}' declares no native method (is it a Java import?)",
        args.name
    );
    anyhow::ensure!(
        stubs.unreached != Some(stubs.natives - stubs.skipped),
        "the absorbing results name none of the {} native method(s) of '{}': its sources' taint \
         reaches no `native` method",
        stubs.natives - stubs.skipped,
        args.name
    );
    let bridge = args.output.with_extension("bridge.ctadl");
    for path in [&args.output, &bridge] {
        anyhow::ensure!(
            args.force || !path.exists(),
            "{} exists; pass --force to overwrite it",
            path.display()
        );
    }
    std::fs::write(&args.output, stubs.flowy)?;
    std::fs::write(&bridge, stubs.bridge)?;
    println!(
        "{}: {} native method(s) stubbed{}{}{}\n{}: the bridge rules, for `ctadl index --models`",
        args.output.display(),
        stubs.natives - stubs.skipped - stubs.unreached.unwrap_or(0),
        match stubs.unreached {
            Some(n) => format!(", {n} left out (no absorbing result names them)"),
            None => String::new(),
        },
        if stubs.skipped > 0 {
            format!(", {} skipped (unreadable descriptor)", stubs.skipped)
        } else {
            String::new()
        },
        match stubs.implemented {
            Some(n) => format!(", {n} with the library function that implements it"),
            None => String::new(),
        },
        bridge.display()
    );
    Ok(())
}

/// One flow of a function's summary, as `ctadl check` prints it.
struct CheckFlow {
    dst: String,
    src: String,
    deep: bool,
}

/// The summaries of the index in `index_dir`, by function name. A formal is printed as the
/// parameter's name in `params`, and the return as `return`.
fn check_summaries(
    index_dir: &Path,
    params: &std::collections::HashMap<String, Vec<String>>,
) -> anyhow::Result<std::collections::BTreeMap<String, Vec<CheckFlow>>> {
    use ctadl_ascent::facts::{self, RootKind, schema};
    let names: std::collections::HashMap<_, String> = schema::function_id::try_load(index_dir)?
        .into_iter()
        .map(|(id, f)| (id, (*f).to_string()))
        .collect();
    let port = |function: &str, root: facts::Root, path: &facts::Path| {
        let base = match root.kind() {
            RootKind::Formal(i) if *i >= 0 => params
                .get(function)
                .and_then(|ps| ps.get(*i as usize).cloned())
                .unwrap_or_else(|| format!("arg{}", *i)),
            RootKind::Formal(i) if *i == -1 => "return".to_string(),
            RootKind::Formal(i) => format!("return{}", -1 - *i),
            RootKind::Global(g) => g.to_string(),
            RootKind::Site(_) => "<call result>".to_string(),
        };
        // The path as a flowy file writes it, so the output can be compared with the source.
        let mut out = base;
        for segment in path.iter() {
            use ctadl_ir::cir::PathSegment;
            match segment {
                PathSegment::Offset(offset) => out.push_str(&format!(".[{}]", offset.0)),
                PathSegment::Deref => out.push_str(".deref"),
                PathSegment::Value => out.push_str(".#value"),
                PathSegment::Field(symbol) => {
                    let name: &str = symbol.as_ref();
                    let ident = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                    if ident && name != "deref" {
                        out.push_str(&format!(".{name}"));
                    } else {
                        out.push_str(&format!(".\"{name}\""));
                    }
                }
            }
        }
        out
    };
    let mut out: std::collections::BTreeMap<String, Vec<CheckFlow>> = Default::default();
    let rows = schema::summary::try_load(index_dir)?
        .into_iter()
        .map(|r| (r, false))
        .chain(
            schema::deep_summary::try_load_or_empty(index_dir)?
                .into_iter()
                .map(|r| (r, true)),
        );
    for ((func, dst, dst_path, src, src_path), deep) in rows {
        let Some(name) = names.get(&func) else {
            continue;
        };
        out.entry(name.clone()).or_default().push(CheckFlow {
            dst: port(name, dst, &dst_path),
            src: port(name, src, &src_path),
            deep,
        });
    }
    for flows in out.values_mut() {
        flows.sort_by(|a, b| (&a.dst, &a.src, a.deep).cmp(&(&b.dst, &b.src, b.deep)));
        flows.dedup_by(|a, b| a.dst == b.dst && a.src == b.src && a.deep == b.deep);
    }
    Ok(out)
}

/// `ctadl check`: the exit status.
/// Makes the import `name` of the store at `real` readable in the store at `scratch`, with
/// every import under it, by linking their directories. Nothing is copied or written to `real`.
fn link_imports(real: &Path, scratch: &Path, name: &str) -> anyhow::Result<()> {
    let imports = project::StorePaths::IMPORTS;
    let (from, to) = (
        real.join(imports).join(name),
        scratch.join(imports).join(name),
    );
    if to.exists() {
        return Ok(());
    }
    anyhow::ensure!(
        from.is_dir(),
        "no import '{name}' in the store {}",
        real.display()
    );
    std::fs::create_dir_all(scratch.join(imports))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&from, &to)?;
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&from, &to)?;
    for sub in project::ArtifactImport::load_by_name(name)?.sub_imports {
        link_imports(real, scratch, &sub)?;
    }
    Ok(())
}

/// The closest of `candidates` to `name` by edit distance, when one is close enough to be the
/// name mistyped.
fn closest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    fn distance(a: &[u8], b: &[u8], limit: usize) -> usize {
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.iter().enumerate() {
            let (mut diagonal, mut least) = (row[0], i + 1);
            row[0] = i + 1;
            for (j, cb) in b.iter().enumerate() {
                let next = (diagonal + usize::from(ca != cb))
                    .min(row[j] + 1)
                    .min(row[j + 1] + 1);
                diagonal = row[j + 1];
                row[j + 1] = next;
                least = least.min(next);
            }
            if least > limit {
                return limit + 1;
            }
        }
        row[b.len()]
    }
    let limit = (name.len() / 5).clamp(2, 8);
    candidates
        .filter(|c| c.len().abs_diff(name.len()) <= limit)
        .map(|c| (distance(name.as_bytes(), c.as_bytes(), limit), c))
        .filter(|(d, _)| *d <= limit)
        .min()
        .map(|(_, c)| c)
}

/// The findings of `ctadl check --against`: what the file says that the import `app` does not
/// bear out.
fn check_against(
    check: &ctadl_flowy::check::SourceCheck,
    app: &str,
    facts: &cli::stub_natives::AppFacts,
) -> Vec<ctadl_flowy::check::Diagnostic> {
    let warning = check_warning;
    let mut out = Vec::new();
    for field in &check.fields {
        if field.name == "[]" || facts.fields.contains(&field.name) {
            continue;
        }
        let fix = match closest(&field.name, facts.fields.iter().map(String::as_str)) {
            Some(near) => format!("did you mean .\"{near}\"?"),
            None => format!(
                "spell the field as '{app}' does: `ctadl inspect {app} --dump-ir --function \
                 <class>` prints the fields its code uses"
            ),
        };
        let mut d = warning(
            "unknown-field",
            Some(field.line),
            Some(&field.function),
            format!(
                "no code of '{app}' loads or stores the field .\"{}\", so nothing there reads \
                 what this writes or writes what this reads",
                field.name
            ),
            fix,
        );
        d.col = Some(field.col);
        out.push(d);
    }
    let stubs: std::collections::HashMap<&str, _> =
        facts.stubs.iter().map(|s| (s.def.as_str(), s)).collect();
    for f in check
        .functions
        .iter()
        .filter(|f| f.name.starts_with("Java_"))
    {
        match stubs.get(f.name.as_str()) {
            None => out.push(warning(
                "stub-unknown",
                Some(f.line),
                Some(&f.name),
                format!(
                    "no `native` method of '{app}' has the JNI name '{}', so no bridge rule \
                     joins this function to a Java method",
                    f.name
                ),
                match closest(&f.name, stubs.keys().copied()) {
                    Some(near) => format!("did you mean '{near}'?"),
                    None => format!("name it as `ctadl stub-natives {app}` does"),
                },
            )),
            Some(stub) if stub.slots.len() != f.params.len() || stub.returns != f.returns => {
                let returns = |r| if r { "a value" } else { "nothing" };
                out.push(warning(
                    "stub-signature",
                    Some(f.line),
                    Some(&f.name),
                    format!(
                        "'{}' takes {} parameter(s) and returns {}, but {} has {} slot(s) and \
                         returns {}: the bridge joins them slot for slot",
                        f.name,
                        f.params.len(),
                        returns(f.returns),
                        stub.method,
                        stub.slots.len(),
                        returns(stub.returns)
                    ),
                    format!(
                        "restore the parameters `ctadl stub-natives {app}` wrote: ({}){}",
                        stub.slots
                            .iter()
                            .map(|(p, _)| p.as_str())
                            .collect::<Vec<_>>()
                            .join(", "),
                        if stub.returns { ": 1" } else { "" }
                    ),
                ));
            }
            Some(_) => {}
        }
    }
    out
}

/// A warning of `ctadl check`, at a line when there is one.
fn check_warning(
    id: &'static str,
    line: Option<usize>,
    function: Option<&str>,
    message: String,
    fix: String,
) -> ctadl_flowy::check::Diagnostic {
    ctadl_flowy::check::Diagnostic {
        id,
        level: ctadl_flowy::check::Level::Warning,
        line,
        col: line.map(|_| 1),
        function: function.map(str::to_string),
        message,
        fix: Some(fix),
    }
}

/// The `stub-missing` warning of `ctadl check --against`: the `native` methods of `app` that
/// none of the files checked defines.
fn check_stub_missing<'a>(
    facts: &cli::stub_natives::AppFacts,
    app: &str,
    defined: impl IntoIterator<Item = &'a str>,
) -> Option<ctadl_flowy::check::Diagnostic> {
    let defined: std::collections::HashSet<&str> = defined.into_iter().collect();
    let missing: Vec<&str> = facts
        .stubs
        .iter()
        .map(|s| s.def.as_str())
        .filter(|d| !defined.contains(d))
        .collect();
    (!missing.is_empty()).then(|| {
        check_warning(
            "stub-missing",
            None,
            None,
            format!(
                "{} `native` method(s) of '{app}' have no function in the file(s) checked (or one \
                 with an error), such as {}",
                missing.len(),
                missing[..missing.len().min(3)].join(", ")
            ),
            format!(
                "add them from `ctadl stub-natives {app}`; a method with none moves no data. \
                 Checking one part of the methods? Pass --partial"
            ),
        )
    })
}

/// One file of `ctadl check`, checked and indexed on its own.
struct FileCheck {
    file: String,
    check: ctadl_flowy::check::SourceCheck,
    summaries: std::collections::BTreeMap<String, Vec<CheckFlow>>,
    indexed: bool,
}

/// Checks the file at `path` and indexes what compiles as the import `name` of the scratch store
/// already set up.
fn check_file(path: &Path, name: &str, scratch: &Path) -> anyhow::Result<FileCheck> {
    use ctadl_flowy::check::{Diagnostic, Level, check_source};
    let file = path.display().to_string();
    let contents = std::fs::read_to_string(path).with_context(|| format!("reading {file}"))?;
    let mut check = check_source(&file, &contents);
    let mut summaries = Default::default();
    let mut indexed = false;
    if let Some(cleaned) = check
        .cleaned
        .as_ref()
        .filter(|_| !check.functions.is_empty())
    {
        // Index what compiled, alone.
        let source = scratch.join(format!("{name}.tnt"));
        std::fs::write(&source, cleaned)?;
        let import = Cli::try_parse_from(
            ["ctadl", "import", "-n", name, "-l", "flowy"]
                .into_iter()
                .map(std::ffi::OsString::from)
                .chain([source.into_os_string()]),
        )?;
        let index = Cli::try_parse_from(["ctadl", "index", name])?;
        let (Command::Import(import), Command::Index(index)) = (&import.cmd, &index.cmd) else {
            unreachable!("parsed an import and an index command");
        };
        let run = import_artifact_to_store(import).and_then(|_| index_artifacts_to_store(index));
        match run {
            Ok(()) => {
                let params = check
                    .functions
                    .iter()
                    .map(|f| (f.name.clone(), f.params.clone()))
                    .collect();
                let project = project::AnalysisProject::try_load_name(name)?;
                summaries = check_summaries(&project.index_path()?, &params)?;
                indexed = true;
            }
            Err(e) => check.diagnostics.push(Diagnostic {
                id: "index-failed",
                level: Level::Error,
                line: None,
                col: None,
                function: None,
                message: format!("the file compiled but could not be indexed: {e:#}"),
                fix: None,
            }),
        }
    }
    if indexed {
        for f in &check.functions {
            if f.statements > 0 && !summaries.contains_key(&f.name) {
                check.diagnostics.push(Diagnostic {
                    id: "no-summary",
                    level: Level::Warning,
                    line: Some(f.line),
                    col: Some(1),
                    function: Some(f.name.clone()),
                    message: format!(
                        "'{}' has {} statement(s) and no summary: a caller sees no flow through it",
                        f.name, f.statements
                    ),
                    fix: Some(
                        "write flows between parameters, their fields, the return value and \
                         globals; a flow that ends in a local is not visible to a caller"
                            .into(),
                    ),
                });
            }
        }
    }
    Ok(FileCheck {
        file,
        check,
        summaries,
        indexed,
    })
}

fn check_flowy(args: &CheckArgs, store: Option<&Path>) -> anyhow::Result<i32> {
    use ctadl_flowy::check::{Diagnostic, Level};
    /// The scratch store's imports and projects of the files, a name no import is likely to have.
    const SCRATCH: &str = "ctadl-check-scratch";
    // Everything runs in a store of its own. The import to check against is linked into it.
    let scratch = tempfile::tempdir()?;
    let scratch_store = scratch.path().join("store");
    // Absolute, since a link to it is made from another directory.
    let real_store = match store {
        Some(dir) => std::path::absolute(dir)?,
        None => project::default_store_root(),
    };
    project::init_store_path(Some(&scratch_store))
        .map_err(|e| anyhow::anyhow!("failed to initialize store path: {e}"))?;
    log::set_max_level(log::LevelFilter::Error);
    let mut files = Vec::new();
    for (n, path) in args.files.iter().enumerate() {
        files.push(check_file(path, &format!("{SCRATCH}-{n}"), scratch.path())?);
    }

    // Findings about the files together. With one file they are that file's.
    let mut set: Vec<Diagnostic> = Vec::new();
    // Each file is its own import, so a function two files define has two bodies in an index of
    // both.
    let mut first: std::collections::HashMap<&str, (&str, usize)> = Default::default();
    let mut twice = Vec::new();
    for (k, fc) in files.iter().enumerate() {
        for f in &fc.check.functions {
            match first.get(f.name.as_str()) {
                Some(&(file, line)) => twice.push((
                    k,
                    check_warning(
                        "duplicate-across-files",
                        Some(f.line),
                        Some(&f.name),
                        format!(
                            "'{}' is also defined in {file}:{line}; each file is an import of its \
                             own, so an index of both has two functions of one name",
                            f.name
                        ),
                        "keep one of the two".to_string(),
                    ),
                )),
                None => {
                    first.insert(&f.name, (&fc.file, f.line));
                }
            }
        }
    }
    for (k, d) in twice {
        files[k].check.diagnostics.push(d);
    }
    if let Some(app) = &args.against {
        link_imports(&real_store, &scratch_store, app)?;
        let facts = project::ArtifactImport::load_by_name(app)
            .map_err(anyhow::Error::from)
            .and_then(|import| Ok(cli::stub_natives::app_facts(&import)?))
            .with_context(|| format!("reading '{app}'"))?;
        for fc in &mut files {
            if fc.check.cleaned.is_some() {
                let found = check_against(&fc.check, app, &facts);
                fc.check.diagnostics.extend(found);
            }
        }
        if !args.partial {
            let defined = files
                .iter()
                .flat_map(|fc| fc.check.functions.iter().map(|f| f.name.as_str()));
            set.extend(check_stub_missing(&facts, app, defined));
        }
    }
    if let [only] = files.as_mut_slice() {
        only.check.diagnostics.append(&mut set);
    }
    for fc in &mut files {
        fc.check
            .diagnostics
            .sort_by_key(|d| (d.level != Level::Error, d.line.is_none(), d.line, d.col));
    }
    let count = |ds: &[Diagnostic], level| ds.iter().filter(|d| d.level == level).count();
    let level = |l| {
        if l == Level::Error {
            "error"
        } else {
            "warning"
        }
    };
    let (mut errors, mut warnings) = (count(&set, Level::Error), count(&set, Level::Warning));
    for fc in &files {
        errors += count(&fc.check.diagnostics, Level::Error);
        warnings += count(&fc.check.diagnostics, Level::Warning);
    }

    let diagnostic_json = |d: &Diagnostic| {
        serde_json::json!({
            "id": d.id, "level": level(d.level), "line": d.line, "column": d.col,
            "function": d.function, "message": d.message, "fix": d.fix,
        })
    };
    let file_json = |fc: &FileCheck| {
        let ds = &fc.check.diagnostics;
        serde_json::json!({
            "file": fc.file,
            "ok": count(ds, Level::Error) == 0,
            "indexed": fc.indexed,
            "counts": {
                "error": count(ds, Level::Error),
                "warning": count(ds, Level::Warning),
                "function": fc.check.functions.len(),
            },
            "diagnostics": ds.iter().map(diagnostic_json).collect::<Vec<_>>(),
            "functions": fc.check.functions.iter().map(|f| serde_json::json!({
                "name": f.name, "line": f.line, "params": f.params,
                "summaries": fc.summaries.get(&f.name).into_iter().flatten().map(|s| serde_json::json!({
                    "dst": s.dst, "src": s.src, "deep": s.deep,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    };
    if args.json {
        let doc = match files.as_slice() {
            [only] => file_json(only),
            _ => serde_json::json!({
                "ok": errors == 0,
                "counts": {
                    "error": errors,
                    "warning": warnings,
                    "function": files.iter().map(|fc| fc.check.functions.len()).sum::<usize>(),
                    "file": files.len(),
                },
                "diagnostics": set.iter().map(diagnostic_json).collect::<Vec<_>>(),
                "files": files.iter().map(file_json).collect::<Vec<_>>(),
            }),
        };
        println!("{}", serde_json::to_string_pretty(&doc)?);
    } else {
        let print = |d: &Diagnostic, at: String| {
            let within = d
                .function
                .as_ref()
                .map(|f| format!(" (in {f})"))
                .unwrap_or_default();
            println!("{}[{}] {at}{within}: {}", level(d.level), d.id, d.message);
            if let Some(fix) = &d.fix {
                println!("  fix: {fix}");
            }
        };
        for fc in &files {
            let file = &fc.file;
            for d in &fc.check.diagnostics {
                let at = match (d.line, d.col) {
                    (Some(l), Some(c)) => format!("{file}:{l}:{c}"),
                    _ => file.clone(),
                };
                print(d, at);
            }
            if fc.indexed {
                for f in &fc.check.functions {
                    let flows = fc.summaries.get(&f.name).map(Vec::as_slice).unwrap_or(&[]);
                    println!("{} (line {}): {} flow(s)", f.name, f.line, flows.len());
                    for s in flows {
                        println!(
                            "  {} {} {}",
                            s.dst,
                            if s.deep { "<-*" } else { "<-" },
                            s.src
                        );
                    }
                }
            }
            let ds = &fc.check.diagnostics;
            println!(
                "{file}: {} error(s), {} warning(s), {} function(s) indexed",
                count(ds, Level::Error),
                count(ds, Level::Warning),
                if fc.indexed {
                    fc.check.functions.len()
                } else {
                    0
                }
            );
        }
        if files.len() > 1 {
            for d in &set {
                print(d, format!("{} file(s)", files.len()));
            }
            println!(
                "{} file(s): {errors} error(s), {warnings} warning(s)",
                files.len()
            );
        }
    }
    Ok(i32::from(
        errors > 0 || (args.deny_warnings && warnings > 0),
    ))
}

/// Index the named programs and store the index into the named project
///
/// # Errors
///
/// If there are any loading or writing errors
fn index_artifacts_to_store(args: &IndexArgs) -> anyhow::Result<()> {
    if args.lsm {
        log::warn!("--lsm is experimental");
    }
    if let Some(limit) = args.lsm_memtable_limit {
        lsm::ascent_provider::set_memtable_limit(limit);
    }
    lsm::set_memory_budget(args.lsm_memory_budget);
    // Determine the list of program names to index. If the user did not supply any, use the project name.
    let import_names: Vec<String> = if args.progs.is_empty() {
        vec![args.name.clone()]
    } else {
        args.progs.clone()
    };
    let sub_imports = if args.no_native_libs {
        project::SubImports::NoNativeLibs
    } else {
        project::SubImports::All
    };
    let project = project::AnalysisProject::try_create(&args.name, &import_names, sub_imports)?;
    cli::index(
        &project,
        &args.summary,
        &args.models,
        args.no_default_models,
        cli::IndexOptions {
            no_jni_bridge: args.no_jni_bridge,
            no_jni_registry: args.no_jni_registry,
            strategy: args.call.strategy,
            call_policy: args.call.call_policy(),
            prune_unreachable_cfg_nodes: args.prune_unreachable_cfg_nodes.unwrap_or(true),
            alias_rule: args.alias_rule.unwrap_or(true),
            hybrid_context: args.hybrid_context,
            context_join: args.context_join,
            parallelism: index_parallelism(args.jobs),
            storage: if args.lsm {
                Storage::Lsm
            } else {
                Storage::Memory
            },
            mem2reg: args.mem2reg.0,
            index_timeout: args.index_timeout.map(std::time::Duration::from_secs),
            index_memory_limit: args.index_memory_limit.map(|bytes| bytes as u64),
            force_partial: None,
        },
    )?;
    Ok(())
}

/// Threads `ctadl index` runs the engine and the SSA pipeline on when `-j` is not given. 4 was the
/// fastest count on every input measured; it beats the serial engine on large inputs and costs
/// little on small ones.
const DEFAULT_INDEX_JOBS: usize = 4;

/// The engine `ctadl index` runs: `-j` by the [`Parallelism::from_jobs`] convention, else
/// [`DEFAULT_INDEX_JOBS`] threads, under either storage.
fn index_parallelism(jobs: Option<usize>) -> Parallelism {
    Parallelism::from_jobs(jobs.unwrap_or(DEFAULT_INDEX_JOBS))
}

fn query_project(args: &QueryArgs) -> anyhow::Result<()> {
    let project = load_or_infer_project(&args.name)?;
    let status = cli::query(
        &project,
        &args.models,
        &args.output,
        args.dump_taint_graph.as_deref(),
        args.pretty,
    )?;
    // SARIF §3.58.6: a run carrying an error-level notification SHOULD exit non-zero. This
    // is deliberately after `cli::query` has written (and announced) the output file, since
    // that file is what explains the failure.
    if !status.execution_successful {
        if status.model_check_only {
            anyhow::bail!(
                "no index, so only the model files were checked; see '{}' for what they match, \
                 then run `ctadl index {}`",
                args.output.display(),
                args.name
            );
        }
        anyhow::bail!(
            "query produced no analyzable endpoints; see '{}' for details",
            args.output.display()
        );
    }
    Ok(())
}

fn report_project(args: &ReportArgs) -> anyhow::Result<()> {
    let project = load_or_infer_project(&args.name)?;
    cli::report(
        &project,
        &args.models,
        &args.output,
        ctadl_ascent::report::ReportOptions {
            format: args.format,
            top: args.top,
            recursion: !args.no_recursion,
            no_default_models: args.no_default_models,
            call_policy: CallPolicy {
                cha_threshold: args.cha_threshold,
                cha_threshold_interface: args.cha_threshold_interface.unwrap_or(args.cha_threshold),
                order: args.dispatch_order,
                ..CallPolicy::default()
            },
        },
    )?;
    Ok(())
}

/// The project `name` denotes, or the one an import of that name would be indexed into.
///
/// `ctadl index app` creates a project named `app` out of the import named `app`, so before it
/// has ever run there is no project to load -- and that is exactly when checking a model file
/// against the import is most useful. Falling back to [`project::AnalysisProject::ephemeral`] gives
/// `ctadl query` the same import list, with the same `sub_imports` expansion (an APK's native
/// libraries), and writes nothing to the store. The query itself then finds no index and says
/// so; see [`cli::query`].
fn load_or_infer_project(name: &str) -> anyhow::Result<project::AnalysisProject> {
    match project::AnalysisProject::try_load_name(name) {
        Ok(project) => Ok(project),
        Err(project_error) => match project::ArtifactImport::load_by_name(name) {
            Ok(_) => Ok(project::AnalysisProject::ephemeral(
                name,
                &[name],
                project::SubImports::All,
            )),
            Err(import_error) if project::ArtifactImport::exists_by_name(name) => {
                Err(import_error).with_context(|| format!("loading import '{name}'"))
            }
            // Neither a project nor an import: report the project error, which is what the
            // command was asked for.
            Err(_) => Err(project_error).with_context(|| format!("loading project: '{name}'")),
        },
    }
}

fn inspect_artifact(args: &InspectArgs) -> anyhow::Result<()> {
    if let Some(dot_path) = &args.dump_index_graph {
        let name = args
            .name
            .as_ref()
            .expect("--dump-index-graph parses only with a name");
        let project = project::AnalysisProject::try_load_name(name)
            .with_context(|| format!("loading project: '{name}'"))?;
        return cli::inspect_index_graph(&project, dot_path).map_err(Into::into);
    }

    if let Some(name) = &args.name {
        let path = Path::new(name);
        if path.exists() && path.is_file() {
            let abs_path = std::fs::canonicalize(path)?;
            let store_root = project::StorePaths::root();
            if abs_path.starts_with(store_root) {
                if let Some(ext) = path.extension()
                    && ext == "parquet"
                {
                    return cli::inspect_parquet(path).map_err(Into::into);
                }
                if let Some(file_name) = path.file_name().and_then(|n| n.to_str())
                    && (file_name == project::PROGRAM_BITCODE_FILE
                        || file_name == project::VMT_BITCODE_FILE)
                {
                    return cli::inspect_bitcode(path).map_err(Into::into);
                }
                // The JNI registry is JSON, not bitcode, so it gets its own printer rather than
                // a third branch inside `inspect_bitcode`.
                if path.file_name().and_then(|n| n.to_str()) == Some(project::JNI_REGISTRY_FILE) {
                    return cli::inspect_jni_registry(path).map_err(Into::into);
                }
            }
        }

        let (import, unreadable_import) = match project::ArtifactImport::load_by_name(name) {
            Ok(import) => (Some(import), None),
            Err(err) if project::ArtifactImport::exists_by_name(name) => (None, Some(err)),
            Err(_) => (None, None),
        };
        let index = project::AnalysisProject::try_load_name(name).ok();

        if import.is_none() && unreadable_import.is_none() && index.is_none() {
            anyhow::bail!(
                "no imported artifact or index named '{name}'; run `ctadl inspect` with no \
                 name to list the store"
            );
        }

        if args.dump_ir {
            if let Some(err) = unreadable_import {
                return Err(err).with_context(|| format!("loading artifact import: '{name}'"));
            }
            let Some(import) = &import else {
                let project = index
                    .as_ref()
                    .expect("checked above: no import means an index");
                anyhow::bail!(
                    "--dump-ir needs an imported artifact, and '{name}' is an index; name one \
                     of its imports instead: {}",
                    project.imports.join(", ")
                );
            };
            return cli::dump_ir(import, args.function.as_deref()).map_err(Into::into);
        }

        if let Some(import) = &import {
            cli::inspect(import)?;
        }
        if let Some(project) = &index {
            // Separate the two sections when both of them are printed.
            if import.is_some() {
                println!();
            }
            cli::inspect_project(project)?;
        }
        if let Some(err) = unreadable_import {
            return Err(err).with_context(|| format!("loading artifact import: '{name}'"));
        }
    } else {
        cli::list_store_contents()?;
    }
    Ok(())
}

/// The language `language` names, or if it is 'auto', one detected by url scheme, the languages a
/// directory holds, extension, or file type.
///
/// # Errors
///
/// If autodetection fails
fn autodetect_import_language<P: AsRef<Path>>(
    path: P,
    language: ImportLanguage,
) -> anyhow::Result<project::ArtifactLanguage> {
    use project::ArtifactLanguage::*;
    let path = path.as_ref();
    Ok(match language {
        ImportLanguage::Apk => Apk,
        ImportLanguage::Xapk => Xapk,
        ImportLanguage::Dex => Dex,
        ImportLanguage::Jar => Jar,
        ImportLanguage::Jvm => Jvm,
        ImportLanguage::C => C,
        ImportLanguage::Lua => Lua,
        ImportLanguage::Php => Php,
        ImportLanguage::Python => Python,
        ImportLanguage::Pcode => Pcode,
        ImportLanguage::Flowy => Flowy,
        ImportLanguage::Cil => Cil,
        ImportLanguage::Auto => {
            // A Ghidra Server repository URL has no filename extension; recognize it
            // by scheme and route it through the pcode (Ghidra) frontend.
            if project::is_ghidra_server_url(path) {
                return Ok(Pcode);
            }
            if path.is_dir() {
                match ctadl_frontends::mixed::languages_in(path)[..] {
                    [] => {}
                    [language] => return Ok(language),
                    _ => return Ok(Mixed),
                }
            }

            let ext = path.extension().and_then(|e| OsStr::to_str(e));

            match ext {
                Some("dex") => Dex,
                Some("apk") => Apk,
                Some("xapk") => Xapk,
                Some("class") => Jvm,
                Some("jar") => Jar,
                Some("lua") => Lua,
                Some("php") => Php,
                Some("py" | "pyc") => Python,
                Some("tnt") => Flowy,
                // A PE file is .NET when it has CLI metadata, and native otherwise.
                Some("dll" | "exe") if ctadl_ascent::languages::cil::is_cli_image(path) => Cil,
                // A Ghidra project file: export pcode from the existing project.
                Some("gpr") => Pcode,
                // A C source file or header.
                Some("c") | Some("h") => C,
                // A directory with no sources in any language is treated as a tree of C
                // sources, which the C frontend reports as holding none.
                _ if path.is_dir() => C,
                // No recognized extension: if the file's contents look binary,
                // route it through the pcode (Ghidra) frontend.
                _ if file_looks_binary(path) => Pcode,
                Some(ext) => {
                    anyhow::bail!("unrecognized filename extension: '{}'", ext)
                }
                None => anyhow::bail!("no filename extension"),
            }
        }
    })
}

/// Heuristically decides whether `path` refers to a binary file.
///
/// Reads a prefix of the file and treats it as binary if it contains a NUL
/// byte -- the same heuristic git uses to tell binary from text. Returns
/// `false` if `path` is not a readable regular file (e.g. a directory or a
/// missing path), so callers fall through to their other detection logic.
fn file_looks_binary(path: &Path) -> bool {
    use std::io::Read;

    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    // A directory opens successfully but is not a binary we can import.
    if file.metadata().map(|m| !m.is_file()).unwrap_or(true) {
        return false;
    }
    let mut buf = [0u8; 8192];
    match file.read(&mut buf) {
        Ok(n) => buf[..n].contains(&0),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    /// `init-model` writes a file the loader accepts, so the first edit starts from one that works.
    #[test]
    fn the_model_template_loads() {
        let file = ctadl_ascent::models::portcullis::PortcullisFile::from_text(
            "model.ctadl",
            MODEL_TEMPLATE,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(file.program.rules.len(), 3);
        assert!(file.program.queries.is_empty());
        // The simplest model needs only sources and sinks.
        assert!(!MODEL_TEMPLATE.contains("kind"), "{MODEL_TEMPLATE}");

        // Each commented query parses, uncommented.
        let queries: Vec<&str> = MODEL_TEMPLATE
            .lines()
            .filter_map(|l| l.strip_prefix("//   query("))
            .collect();
        assert_eq!(queries.len(), 2);
        for q in queries {
            let text = format!("query({q}");
            let program = ctadl_ascent::models::portcullis::parse::parse_program(&text)
                .unwrap_or_else(|e| panic!("{text}: {e:?}"));
            assert_eq!(program.queries.len(), 1, "{text}");
            assert!(program.rules.is_empty(), "{text}");
        }
    }

    /// With no `-j`, `index` and `go`'s index step run 4 threads (serial under `--lsm`); an
    /// explicit `-j` keeps its meaning.
    /// `ctadl check --against` suggests a name only when one is a few edits away.
    #[test]
    fn the_closest_name_is_a_near_miss_or_nothing() {
        let fields = ["<Lp/NativeRef;->address:J>", "<Lp/Other;->size:I>", "[]"];
        assert_eq!(
            closest("<Lp/NativeRef;->adress:J>", fields.into_iter()),
            Some("<Lp/NativeRef;->address:J>")
        );
        assert_eq!(closest("<Lzz/Nope;->q:I>", fields.into_iter()), None);
        assert_eq!(closest("[]", fields.into_iter()), Some("[]"));
    }

    #[test]
    fn index_jobs_default_to_four() {
        let parallelism = |args: &[&str]| match Cli::try_parse_from(args).expect("must parse").cmd {
            Command::Index(a) => index_parallelism(a.jobs),
            Command::Go(a) => index_parallelism(a.jobs),
            _ => panic!("expected index or go"),
        };
        let threads = |n| Parallelism::Threads(std::num::NonZeroUsize::new(n).unwrap());
        assert_eq!(parallelism(&["ctadl", "index", "p"]), threads(4));
        assert_eq!(parallelism(&["ctadl", "go", "a.apk"]), threads(4));
        assert_eq!(parallelism(&["ctadl", "index", "p", "--lsm"]), threads(4));
        assert_eq!(parallelism(&["ctadl", "go", "a.apk", "--lsm"]), threads(4));
        assert_eq!(
            parallelism(&["ctadl", "index", "p", "--lsm", "-j", "1"]),
            Parallelism::Serial
        );
        assert_eq!(
            parallelism(&["ctadl", "index", "p", "-j", "1"]),
            Parallelism::Serial
        );
        assert_eq!(
            parallelism(&["ctadl", "go", "a.apk", "-j", "1"]),
            Parallelism::Serial
        );
        assert_eq!(parallelism(&["ctadl", "index", "p", "-j", "2"]), threads(2));
        assert_eq!(
            parallelism(&["ctadl", "index", "p", "-j", "0"]),
            Parallelism::from_jobs(0)
        );
        assert_eq!(
            parallelism(&["ctadl", "index", "p", "-j"]),
            Parallelism::from_jobs(0)
        );

        let timeout = |args: &[&str]| match Cli::try_parse_from(args).expect("must parse").cmd {
            Command::Index(a) => a.index_timeout,
            Command::Go(a) => a.index_timeout,
            _ => panic!("expected index or go"),
        };
        assert_eq!(timeout(&["ctadl", "index", "p"]), None);
        assert_eq!(timeout(&["ctadl", "go", "a.apk"]), None);
        assert_eq!(
            timeout(&["ctadl", "index", "p", "--index-timeout", "30"]),
            Some(30)
        );
        assert_eq!(
            timeout(&["ctadl", "go", "a.apk", "--index-timeout", "30"]),
            Some(30)
        );

        let memory_limit = |args: &[&str]| match Cli::try_parse_from(args).expect("must parse").cmd
        {
            Command::Index(a) => a.index_memory_limit,
            Command::Go(a) => a.index_memory_limit,
            _ => panic!("expected index or go"),
        };
        assert_eq!(memory_limit(&["ctadl", "index", "p"]), None);
        assert_eq!(memory_limit(&["ctadl", "go", "a.apk"]), None);
        assert_eq!(
            memory_limit(&["ctadl", "index", "p", "--index-memory-limit", "4G"]),
            Some(4 << 30)
        );
        assert_eq!(
            memory_limit(&["ctadl", "go", "a.apk", "--index-memory-limit", "4G"]),
            Some(4 << 30)
        );
    }

    #[test]
    fn sizes_parse() {
        assert_eq!(parse_size("4096"), Ok(4096));
        assert_eq!(parse_size("512M"), Ok(512 << 20));
        assert_eq!(parse_size("4g"), Ok(4 << 30));
        assert_eq!(parse_size("1.5GiB"), Ok(3 << 29));
        assert_eq!(parse_size("64 KB"), Ok(64 << 10));
        assert!(parse_size("4X").is_err());
        assert!(parse_size("lots").is_err());
    }

    /// The two dump modes read different things -- one an import's IR, the other a project's
    /// index -- so asking for both at once is a usage error, not a silent pick.
    #[test]
    fn inspect_rejects_dump_index_graph_with_dump_ir() {
        let err = Cli::try_parse_from([
            "ctadl",
            "inspect",
            "p",
            "--dump-index-graph",
            "g.dot",
            "--dump-ir",
        ])
        .expect_err("--dump-index-graph and --dump-ir must conflict")
        .to_string();
        assert!(
            err.contains("--dump-ir"),
            "the error must name the conflict: {err}"
        );
    }

    #[test]
    fn inspect_accepts_dump_index_graph_with_a_name() {
        let cli = Cli::try_parse_from(["ctadl", "inspect", "p", "--dump-index-graph", "g.dot"])
            .expect("must parse");
        let Command::Inspect(args) = cli.cmd else {
            panic!("expected the inspect subcommand");
        };
        assert_eq!(args.name.as_deref(), Some("p"));
        assert_eq!(args.dump_index_graph.as_deref(), Some(Path::new("g.dot")));
    }

    #[test]
    fn diff_index_parses() {
        let cli = Cli::try_parse_from([
            "ctadl",
            "diff-index",
            "a",
            "some/dir",
            "--limit",
            "5",
            "--table",
            "call",
            "--table",
            "paths.parquet",
            "--function",
            "main",
            "--json",
        ])
        .expect("must parse");
        let Command::DiffIndex(args) = cli.cmd else {
            panic!("expected the diff-index subcommand");
        };
        assert_eq!((args.a.as_str(), args.b.as_str()), ("a", "some/dir"));
        assert_eq!(args.limit, 5);
        assert_eq!(args.tables, ["call", "paths.parquet"]);
        assert_eq!(args.function.as_deref(), Some("main"));
        assert!(args.json);

        let cli = Cli::try_parse_from(["ctadl", "diff-index", "a", "b"]).expect("must parse");
        let Command::DiffIndex(args) = cli.cmd else {
            panic!("expected the diff-index subcommand");
        };
        assert_eq!(args.limit, 20);
        assert!(args.tables.is_empty() && args.function.is_none() && !args.json);

        assert!(
            Cli::try_parse_from(["ctadl", "diff-index", "a"]).is_err(),
            "two indexes are required"
        );
    }

    #[test]
    fn diff_query_parses() {
        let cli = Cli::try_parse_from([
            "ctadl",
            "diff-query",
            "a.sarif",
            "some/b.sarif",
            "--limit",
            "0",
            "--json",
        ])
        .expect("must parse");
        let Command::DiffQuery(args) = cli.cmd else {
            panic!("expected the diff-query subcommand");
        };
        assert_eq!(
            (args.a.as_path(), args.b.as_path()),
            (Path::new("a.sarif"), Path::new("some/b.sarif"))
        );
        assert_eq!(args.limit, 0);
        assert!(args.json);
        assert!(!args.strict);

        let cli = Cli::try_parse_from(["ctadl", "diff-query", "a", "b"]).expect("must parse");
        let Command::DiffQuery(args) = cli.cmd else {
            panic!("expected the diff-query subcommand");
        };
        assert_eq!(args.limit, 20);
        assert!(!args.json);
        assert!(!args.strict);

        let cli =
            Cli::try_parse_from(["ctadl", "diff-query", "a", "b", "--strict"]).expect("must parse");
        let Command::DiffQuery(args) = cli.cmd else {
            panic!("expected the diff-query subcommand");
        };
        assert!(args.strict);

        assert!(
            Cli::try_parse_from(["ctadl", "diff-query", "a"]).is_err(),
            "two files are required"
        );

        let help = Cli::try_parse_from(["ctadl", "diff-query", "--help"])
            .expect_err("help is not a parse")
            .to_string();
        assert!(!help.contains("label pair"), "{help}");
        assert!(!help.contains("pairs-only"), "{help}");
        assert!(help.contains("--strict"), "{help}");
        // The paragraph that states the refusal names `--strict`, however the help is wrapped.
        let refusal = help.find("refuses").expect("the help states the refusal");
        let paragraph = help[refusal..].split("\n\n").next().unwrap();
        let paragraph = paragraph.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            paragraph.contains("`--strict` accepts it"),
            "the refusal names `--strict`: {help}"
        );
    }

    /// `query` and `go` write one output, so there is no profile to pick.
    #[test]
    fn query_and_go_refuse_sarif_profile() {
        for args in [&["ctadl", "query", "p"][..], &["ctadl", "go", "a.apk"][..]] {
            Cli::try_parse_from(args).expect("must parse without the flag");
            for flag in [&["--sarif-profile", "human"][..], &["-s", "human"][..]] {
                let err = Cli::try_parse_from(args.iter().chain(flag))
                    .expect_err("a profile flag must be refused")
                    .kind();
                assert_eq!(
                    err,
                    clap::error::ErrorKind::UnknownArgument,
                    "{args:?} {flag:?}"
                );
            }
        }
    }

    #[test]
    fn inspect_dump_index_graph_without_a_name_is_a_usage_error() {
        let err = Cli::try_parse_from(["ctadl", "inspect", "--dump-index-graph", "g.dot"])
            .expect_err("a dump with no project name must fail")
            .to_string();
        assert!(
            err.contains("NAME"),
            "the error must say what is missing: {err}"
        );
    }

    /// A directory is imported in every language it holds: as that language when it holds one,
    /// and as a container of one import per language when it holds several.
    #[test]
    fn a_directory_is_detected_by_the_languages_it_holds() {
        use project::ArtifactLanguage::*;
        // A .NET assembly, when the dev shell provides the compiled fixtures.
        let assembly = std::env::var_os("CIL_READER_FIXTURES")
            .map(|dir| std::fs::read(Path::new(&dir).join("Fields.cs.dll")).unwrap());
        if assembly.is_none() {
            eprintln!("CIL_READER_FIXTURES unset: skipping the .NET cases");
        }
        let detect = |files: &[&str]| {
            let dir = tempfile::tempdir().unwrap();
            for f in files {
                let p = dir.path().join(f);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                let contents = match (f.ends_with(".dll"), &assembly) {
                    (true, Some(assembly)) => &assembly[..],
                    _ => b"",
                };
                std::fs::write(p, contents).unwrap();
            }
            (
                autodetect_import_language(dir.path(), ImportLanguage::Auto).unwrap(),
                ctadl_frontends::mixed::languages_in(dir.path()),
            )
        };
        let mut cases = vec![
            (&["a.c", "sub/b.h"][..], C, vec![C]),
            (&["sub/a.lua"][..], Lua, vec![Lua]),
            (&["README"][..], C, vec![]),
            (&["a.c", "sub/b.lua"][..], Mixed, vec![C, Lua]),
            (&["a.h", "b.lua"][..], Mixed, vec![C, Lua]),
            (&["a.php", "sub/b.php"][..], Php, vec![Php]),
            (&["a.php", "src/b.c"][..], Mixed, vec![C, Php]),
            (&["a.php", "b.h"][..], Mixed, vec![C, Php]),
            (&["a.php", "b.lua"][..], Mixed, vec![Lua, Php]),
            (&["a.c", "b.lua", "c.php"][..], Mixed, vec![C, Lua, Php]),
            (&["pkg/a.py"][..], Python, vec![Python]),
            (&["a.pyc"][..], Python, vec![Python]),
            (&["a.py", "b.c"][..], Mixed, vec![C, Python]),
            (&["a.py", "b.lua"][..], Mixed, vec![Lua, Python]),
        ];
        if assembly.is_some() {
            cases.extend([
                (&["App.dll"][..], Cil, vec![Cil]),
                (&["App.dll", "src/a.c"][..], Mixed, vec![C, Cil]),
                (&["App.dll", "a.lua"][..], Mixed, vec![Lua, Cil]),
                (&["App.dll", "a.c", "b.lua"][..], Mixed, vec![C, Lua, Cil]),
                (&["App.dll", "a.php"][..], Mixed, vec![Php, Cil]),
                // Only the directory's own assemblies are .NET's.
                (&["bin/App.dll", "a.c"][..], C, vec![C]),
            ]);
        }
        for (files, language, languages) in cases {
            assert_eq!(detect(files), (language, languages), "{files:?}");
        }
    }
}
