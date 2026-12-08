//! Python-bytecode language frontend.
//!
//! Shells out to the embedded Python serializer (via `python-bytecode-reader`),
//! parses the stable bytecode text into typed records, and lowers those records
//! into CTADL IR by modeling the CPython value-stack machine.
//!
//! ## Model
//!
//! Every code object (the module plus each lexically-nested function /
//! comprehension / class body) becomes a [`FunctionData`]. Within a function we
//! rebuild the CFG from instruction offsets and each instruction's resolved
//! `jump_targets`, then simulate the operand stack **per basic block** to emit
//! `Assign` / `Load` / `Store` / `CallAssign` statements.
//!
//! Each block is simulated from the stack its predecessors leave; a pop from an
//! empty stack synthesizes a fresh temporary (a value that, in the real
//! interpreter, arrived by a path not threaded through). Flows through *named locals*
//! (`STORE_FAST`/`LOAD_FAST`) and *globals/attributes* (`STORE_GLOBAL`,
//! `STORE_ATTR`, …) — which is how ordinary Python data flow travels — are
//! therefore captured across blocks; only values left on the operand stack across
//! a block boundary are approximated. Unknown opcodes are skipped, and counted by
//! opcode in one `CTADL0118.syntax-not-lowered` import notification. A file
//! CPython cannot compile is left out of a directory import and listed in one
//! `CTADL0112.code-dropped` notification.
//!
//! Memory reads and writes are assignments through symbolic
//! [`PathSegment::Field`] paths, as the IR's load/store invariant requires.
//!
//! ## Function names
//!
//! A code object is named `module.qualname`: the module is its file's path under
//! the imported directory, dotted (`pkg/views.py` is `pkg.views`, an `__init__.py`
//! is its package, and the imported directory's own `__init__.py` has none), and
//! the qualname is CPython's (`C.get`, `f.<locals>.<lambda>`). A qualname a module
//! defines again (a property setter, a `def` in each branch of an `if`, two
//! lambdas or generator expressions in one function) gets `#1`, `#2`, ... in
//! definition order, and stays a function of its own; a call by the bare name
//! reaches every definition. The number shifts when an earlier duplicate is
//! added, so a model should select such a function by its simple name, not by its
//! `#N` name. A called name no file defines becomes an external stub named by the
//! bare name.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use smallvec::{SmallVec, smallvec};
use source_info::{ArtifactEncoding, ArtifactKey, SourceInfoBuilder};

use ctadl_import::error::Error;
use ctadl_import::notifications::Notifications;
use ctadl_ir::cir::call::{CallEdges, CallStyle, FunctionNames, VirtualMethodTable};
use ctadl_ir::*;

use python_bytecode_reader::model::{BytecodeFile, CodeObject, ConstEntry, Instruction};
use python_bytecode_reader::{Format, SerializeError, run_serializer};

mod hierarchy;
use hierarchy::{Hierarchy, Origin, Targets};

/// A Python import: the IR, and what the import has to say about it.
pub struct PythonImport {
    pub program_info: ProgramInfo,
    pub notifications: Notifications,
}

/// Import a Python artifact: either a single `.py`/`.pyc` file, or a directory
/// that is crawled recursively for every `.py`/`.pyc` file. Each file's bytecode
/// is serialized, parsed, and lowered into a single [`ProgramInfo`]; a directory
/// yields one whole-program IR whose modules resolve calls to one another by name.
pub fn import_python(path: &Path) -> Result<PythonImport, Error> {
    if path.is_dir() {
        import_python_dir(path)
    } else {
        let text = run_serializer(path, Format::Stable)?;
        // Read the source (for `.py`) so instruction positions map to source lines
        // in SARIF. Absent for `.pyc` (or on read failure): source info degrades to
        // a zero offset, which is harmless.
        let source = std::fs::read_to_string(path).ok();
        lower_stable_text(path, &text, source)
    }
}

/// Import every `.py`/`.pyc` file found recursively under `dir`, lowering them
/// all into one [`ProgramInfo`]. Files are processed in sorted path order so the
/// result is deterministic, and external stubs are synthesized only once, after
/// every module is registered, so a call in one file resolves to a definition in
/// a sibling file rather than being stubbed out.
fn import_python_dir(dir: &Path) -> Result<PythonImport, Error> {
    let files = collect_python_files(dir)?;
    if files.is_empty() {
        return Err(Error::PythonConversion(format!(
            "no .py or .pyc files found under directory: {}",
            dir.display()
        )));
    }
    let mut lowering = Lowering::new();
    lowering.crawl_root = dir.to_path_buf();
    lowering.add_internal_modules(&files);
    let mut lowered = 0;
    for (sub_artifact_id, path) in files.iter().enumerate() {
        // A file CPython cannot compile (e.g. Python 2) is skipped, so one stray
        // file does not lose the rest of the directory.
        let text = match run_serializer(path, Format::Stable) {
            Err(SerializeError::Compile { stderr }) => {
                let error = stderr.trim_end().to_string();
                log::debug!("skipping {}: {error}", path.display());
                lowering
                    .skipped_files
                    .push((path.display().to_string(), error));
                continue;
            }
            text => text?,
        };
        let source = std::fs::read_to_string(path).ok();
        let file = python_bytecode_reader::parse(&text)?;
        lowering.set_file(path, source, sub_artifact_id as u32);
        lowering.lower_module(&file)?;
        lowered += 1;
    }
    if lowered == 0 {
        return Err(Error::PythonConversion(format!(
            "no Python file under {} compiles",
            dir.display()
        )));
    }
    // All modules registered: now stub the names still undefined program-wide.
    lowering.create_external_stubs();
    lowering.finish()
}

/// Recursively collect every `.py`/`.pyc` file under `dir`, in sorted path order.
fn collect_python_files(dir: &Path) -> Result<Vec<std::path::PathBuf>, Error> {
    let mut out = Vec::new();
    collect_python_files_into(dir, &mut out)?;
    out.sort();
    Ok(out)
}

fn collect_python_files_into(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<(), Error> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        // `symlink_metadata` so a symlinked directory is not followed into (and a
        // symlink cycle cannot make the crawl loop forever).
        let metadata = std::fs::symlink_metadata(&path)?;
        if metadata.is_dir() {
            collect_python_files_into(&path, out)?;
        } else if metadata.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext == "py" || ext == "pyc")
        {
            out.push(path);
        }
    }
    Ok(())
}

/// Parse stable bytecode text and lower it to a [`PythonImport`]. Factored out of
/// [`import_python`] so it can be exercised without spawning Python.
fn lower_stable_text(
    path: &Path,
    text: &str,
    source: Option<String>,
) -> Result<PythonImport, Error> {
    let file = python_bytecode_reader::parse(text)?;
    let mut lowering = Lowering::new();
    // No crawl root for a single-file import: anchor module derivation at the
    // file's parent so the prefix is just the file's own module name.
    lowering.crawl_root = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    lowering.add_internal_modules(&[path]);
    lowering.set_file(path, source, 0);
    lowering.lower_file(&file)?;
    lowering.finish()
}

/// One nested-code-object function, resolved during a first pass.
struct FuncInfo {
    idx: FunctionIdx,
    /// Number of leading `varnames` that are parameters.
    nparams: usize,
}

struct Lowering {
    program: Program,
    source_info_builder: SourceInfoBuilder,
    artifact_key: ArtifactKey,
    /// Byte offset of the start of each source line (`line_starts[l]` = line l+1).
    line_starts: Vec<usize>,
    source_len: usize,
    /// document-order code id → resolved function.
    functions: BTreeMap<u32, FuncInfo>,
    /// code id → function name (for resolving `code N` const references).
    func_names: BTreeMap<u32, String>,
    /// Names called somewhere via a direct call → max argument count seen. Used to
    /// synthesize external stub functions (so JSON models' `find: methods` can
    /// match callees like `source`/`sink` that have no Python definition).
    external_calls: BTreeMap<String, usize>,
    /// Names of functions actually defined by the program.
    defined_names: BTreeSet<String>,
    /// Class function name → its `__init__` function name. A call to the class
    /// (whose body function shares the class's name) is lowered as instantiation:
    /// a fresh instance passed to `__init__`.
    class_init: BTreeMap<String, String>,
    /// Functions a `staticmethod(f)` call wraps (`@staticmethod`).
    static_methods: BTreeSet<String>,
    /// The calls that pass the object a method was loaded from as argument 0,
    /// by function and result variable.
    receiver_calls: BTreeSet<(FunctionIdx, VariableRef)>,
    /// The calls through an attribute of a value whose origin is known, by function and
    /// result variable: the attribute's name and the value's origin.
    call_receivers: BTreeMap<(FunctionIdx, VariableRef), (String, Origin)>,
    /// The plain calls `f(...)` of a name, by function and result variable: the name's origin.
    plain_calls: BTreeMap<(FunctionIdx, VariableRef), Origin>,
    /// Within the function being lowered, local variables currently holding a
    /// function pointer (from `MAKE_FUNCTION` / a `def`), so a later call through
    /// the local resolves as a direct call rather than an unresolved funcptr call.
    func_ptr_locals: BTreeMap<String, String>,
    /// Module globals the current module binds to a function a call by the
    /// global's name would not reach (`FETCH = lambda url: ...`). A call through
    /// one is lowered as an indirect call through the global's value.
    func_ptr_globals: BTreeSet<String>,
    /// True while lowering a generator body, so `YIELD_VALUE` feeds the
    /// generator-result object and every `RETURN` yields that object.
    in_generator: bool,
    /// True while lowering a code object whose `FOR_ITER` pops the iterator on the
    /// loop-exhaust edge (<=3.11, `dis.stack_effect(FOR_ITER, jump=True) == -1`),
    /// detected by the absence of the 3.12+ `END_FOR` cleanup opcode. On 3.12+ the
    /// iterator (and the value) stay on the exit edge and `END_FOR` cleans them up.
    for_exhaust_pops_iter: bool,
    /// True while lowering a code object compiled by a <=3.10 interpreter (no
    /// `RESUME`, added in 3.11). Those versions push the function's qualname above
    /// its code object before `MAKE_FUNCTION`; 3.11+ dropped that stack slot.
    pre_3_11: bool,
    /// Names the current module binds to a module ([`Lowering::module_bindings`]).
    module_imports: BTreeSet<String>,
    /// Within the code object being lowered, the temporaries holding what an
    /// `IMPORT_NAME` or `IMPORT_FROM` read, with the access path it read.
    import_reads: BTreeMap<VariableRef, AccessPath>,
    /// Names the current module binds only to what an import read, with that
    /// access path. A load of the name reads that path, so a store through the
    /// name reaches the imported object rather than a copy.
    import_bindings: BTreeMap<String, AccessPath>,
    /// Names the current module binds other than by an import: by
    /// `STORE_GLOBAL`, or by `STORE_NAME` at module scope.
    non_import_globals: BTreeSet<String>,
    /// Set when the call just lowered never returns ([`Slot::stops`]), so its block ends there.
    stopped: bool,
    /// Exception-handler blocks (those beginning with `PUSH_EXC_INFO`) of the
    /// function currently being lowered, so a `raise` can route to them.
    handler_blocks: Vec<BasicBlockIdx>,
    /// Entry-stack overrides for successor blocks whose stack, on that edge,
    /// differs from the predecessor's snapshot. Used by `FOR_ITER` on <=3.11,
    /// where the loop-exhaust edge pops the iterator (unlike the loop-body edge).
    block_entry_overrides: BTreeMap<BasicBlockIdx, Vec<Slot>>,
    /// Per source line, the number of column-less instructions already placed on
    /// it. <=3.10 has no per-instruction columns, so every instruction on a line
    /// would share one byte offset and the SARIF step dedup would merge distinct
    /// code-flow steps (e.g. a call and the sink on the same line). Handing each a
    /// distinct synthetic column keeps the steps separate. Reset per code object.
    line_column_cursor: BTreeMap<i64, usize>,
    /// Crawl root of the import: a `co.filename` / file path is made relative to
    /// it to derive a dotted module prefix. For a single-file import it is the
    /// file's parent directory.
    crawl_root: std::path::PathBuf,
    /// Dotted module prefix of the file currently being lowered (e.g.
    /// `plugins.banktransfer.views`), set by [`Lowering::set_file`].
    module_prefix: String,
    /// Every module and package of the import.
    internal_modules: InternalModules,
    /// True when the file being lowered is an `__init__.py`, whose module is its
    /// own package (a relative import counts its levels from it, not its parent).
    is_package: bool,
    /// Rows for the emitted [`VirtualMethodTable`], one per registered
    /// function (plus one per external stub): `(class, simple, qualified, fq)`.
    vmt_rows: Vec<(Option<String>, String, String, String)>,
    /// Simple (bare) name → the fully-qualified IR ids that share it, populated as
    /// functions register. Used by [`Lowering::resolve_call_edges`] to rewrite the
    /// bare callee names stamped onto call edges into their qualified id(s), now
    /// that the IR function names are qualified. A bare name absent here is
    /// genuinely external (kept bare, then stubbed).
    simple_index: BTreeMap<String, Vec<String>>,
    /// Count of call edges whose bare name resolved to more than one qualified id
    /// (a real cross-module / cross-class collision), for measurement.
    ambiguous_edges: usize,
    /// Opcode name → how many instructions of it were skipped as unknown.
    unhandled_opcodes: BTreeMap<String, usize>,
    /// Files of a directory import CPython could not compile, each with its error.
    skipped_files: Vec<(String, String)>,
    counter: u32,
    current_function: Option<FunctionIdx>,
    globals: GlobalIdx,
    /// The program's classes, their bases and methods.
    classes: Hierarchy,
    /// The key of the class whose body is being lowered, if it is one.
    class_body: Option<String>,
    /// Within the function being lowered, what each local (by index) was last assigned.
    local_origins: BTreeMap<usize, Origin>,
    /// The keyword names a 3.12 `KW_NAMES` gives the following `CALL`.
    kw_names: usize,
}

impl Lowering {
    /// An empty lowering with no file loaded. Call [`Lowering::set_file`] before
    /// lowering each module; a single [`Lowering`] accumulates every module of a
    /// directory import into one program.
    fn new() -> Self {
        Self {
            program: {
                let mut p = Program::default();
                p.declare_global("python", None);
                p
            },
            source_info_builder: SourceInfoBuilder::new(source_info::ArtifactMetadata::new()),
            artifact_key: ArtifactKey {
                path: String::new(),
                sub_artifact_id: 0,
                hash: Vec::new(),
                encoding: ArtifactEncoding::Binary,
            },
            line_starts: vec![0],
            source_len: 0,
            functions: BTreeMap::new(),
            func_names: BTreeMap::new(),
            external_calls: BTreeMap::new(),
            defined_names: BTreeSet::new(),
            class_init: BTreeMap::new(),
            static_methods: BTreeSet::new(),
            receiver_calls: BTreeSet::new(),
            call_receivers: BTreeMap::new(),
            plain_calls: BTreeMap::new(),
            func_ptr_locals: BTreeMap::new(),
            func_ptr_globals: BTreeSet::new(),
            in_generator: false,
            for_exhaust_pops_iter: false,
            pre_3_11: false,
            module_imports: BTreeSet::new(),
            import_reads: BTreeMap::new(),
            import_bindings: BTreeMap::new(),
            non_import_globals: BTreeSet::new(),
            stopped: false,
            handler_blocks: Vec::new(),
            block_entry_overrides: BTreeMap::new(),
            line_column_cursor: BTreeMap::new(),
            crawl_root: std::path::PathBuf::new(),
            module_prefix: String::new(),
            internal_modules: InternalModules::default(),
            is_package: false,
            vmt_rows: Vec::new(),
            simple_index: BTreeMap::new(),
            ambiguous_edges: 0,
            unhandled_opcodes: BTreeMap::new(),
            skipped_files: Vec::new(),
            counter: 0,
            current_function: None,
            globals: GlobalIdx::new(0),
            classes: Hierarchy::default(),
            class_body: None,
            local_origins: BTreeMap::new(),
            kw_names: 0,
        }
    }

    /// Point the lowering at the module about to be lowered: its source (for line
    /// mapping) and the [`ArtifactKey`] that tags every span it emits. `source` is
    /// `None` for `.pyc` (or on read failure), degrading spans to a zero offset.
    /// `sub_artifact_id` distinguishes files within a directory import.
    fn set_file(&mut self, path: &Path, source: Option<String>, sub_artifact_id: u32) {
        let (line_starts, source_len) = match &source {
            Some(s) => (compute_line_starts(s), s.len()),
            None => (vec![0], 0),
        };
        let encoding = if source.is_some() {
            ArtifactEncoding::Utf8
        } else {
            ArtifactEncoding::Binary
        };
        self.artifact_key = ArtifactKey {
            path: path.to_string_lossy().to_string(),
            sub_artifact_id,
            hash: Vec::new(),
            encoding,
        };
        self.line_starts = line_starts;
        self.source_len = source_len;
        self.module_prefix = module_prefix_from(path, &self.crawl_root);
        self.is_package = path.file_stem().is_some_and(|stem| stem == "__init__");
        // Per-file cursor: synthesized columns restart within each file's lines.
        self.line_column_cursor.clear();
    }

    /// Record the modules `files` define, every package above them, and the
    /// crawl root's name, in [`Lowering::internal_modules`].
    fn add_internal_modules(&mut self, files: &[impl AsRef<Path>]) {
        let modules = &mut self.internal_modules;
        modules.root = self
            .crawl_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty());
        modules.names.insert(String::new());
        for path in files {
            let mut module = module_prefix_from(path.as_ref(), &self.crawl_root);
            while let Some((package, _)) = module.rsplit_once('.') {
                let package = package.to_string();
                modules.names.insert(module);
                module = package;
            }
            modules.names.insert(module);
        }
    }

    /// The namespace of the module with absolute name `module`: the global
    /// `python` with one field per dotted segment, so a package's attribute and
    /// its submodule's namespace are one access path.
    fn module_path(&self, module: &str) -> AccessPath {
        let module = self.internal_modules.get(module).unwrap_or(module);
        AccessPath::new(
            VariableRef::global(self.globals),
            module
                .split('.')
                .filter(|s| !s.is_empty())
                .map(PathSegment::field),
        )
    }

    /// Lower one module and synthesize external stubs for its unresolved calls.
    /// Used for a single-file import; a directory import instead calls
    /// [`Lowering::lower_module`] per file and stubs once at the end.
    fn lower_file(&mut self, file: &BytecodeFile) -> Result<(), Error> {
        self.lower_module(file)?;
        // Synthesize external stub functions for called-but-undefined names (so
        // models can match them by name).
        self.create_external_stubs();
        Ok(())
    }

    /// Register and lower every code object of one module into the shared program,
    /// without synthesizing external stubs (deferred so a directory import resolves
    /// names defined in sibling modules before stubbing whatever remains).
    fn lower_module(&mut self, file: &BytecodeFile) -> Result<(), Error> {
        // The `code N` const references and the id→function maps are scoped to a
        // single module (each module numbers its code objects from 0), so reset
        // them before registering this module. Function *indices* in `program`
        // keep growing, so already-lowered modules are untouched.
        self.functions.clear();
        self.func_names.clear();
        self.func_ptr_globals.clear();
        self.import_bindings.clear();
        self.non_import_globals.clear();
        for co in &file.code_objects {
            non_import_stores(co, &mut self.non_import_globals);
        }
        self.module_imports = self.module_bindings(file);
        // Pass 1: create a function for every code object, numbering them in the
        // same pre-order the serializer used (module first, then nested in
        // co_consts order), so `code N` references resolve.
        let mut ordered = Vec::new();
        for co in &file.code_objects {
            let name = self.register_code(co, &mut ordered);
            self.classes.module_code(&self.module_prefix, &name);
        }
        // Pass 2: lower each code object's body.
        for (id, co) in &ordered {
            self.lower_code_object(*id, co)?;
        }
        Ok(())
    }

    /// The names `file` binds to a module by an import at module scope. A plain
    /// `import` always binds a module; `from p import x` binds one only when
    /// `p.x` is a module of the import, since `x` is otherwise any attribute of
    /// `p` (`from flask import request`).
    fn module_bindings(&self, file: &BytecodeFile) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for co in &file.code_objects {
            let ins = &co.instructions;
            // The module the current `from` import reads from; `None` while a plain
            // `import` binds the module or a submodule (`import p.m as m`).
            let mut from_module: Option<String> = None;
            for (i, w) in ins.windows(2).enumerate() {
                if w[0].opname == "IMPORT_NAME" {
                    // `IMPORT_NAME` pops its fromlist and level, pushed just before.
                    let operand = |back: usize| i.checked_sub(back).map(|j| &ins[j].argval);
                    let level = match operand(2) {
                        Some(ConstEntry::Int(level)) => usize::try_from(*level).unwrap_or(0),
                        _ => 0,
                    };
                    from_module = match (operand(1), &w[0].argval) {
                        (Some(ConstEntry::None) | None, _) => None,
                        (Some(_), ConstEntry::Str(name)) => Some(absolute_module(
                            &self.module_prefix,
                            self.is_package,
                            level,
                            name,
                            &self.crawl_root,
                        )),
                        (Some(_), _) => None,
                    };
                }
                let (ConstEntry::Str(bound), "STORE_NAME" | "STORE_GLOBAL") =
                    (&w[1].argval, w[1].opname.as_str())
                else {
                    continue;
                };
                let is_module = match (w[0].opname.as_str(), &from_module, &w[0].argval) {
                    ("IMPORT_NAME", _, _) | ("IMPORT_FROM", None, _) => true,
                    ("IMPORT_FROM", Some(module), ConstEntry::Str(x)) => self
                        .internal_modules
                        .get(&format!("{module}.{x}"))
                        .is_some(),
                    _ => false,
                };
                if is_module {
                    names.insert(bound.clone());
                }
            }
        }
        names
    }

    /// Recursively assign function indices in document (pre-order) order.
    fn register_code<'a>(
        &mut self,
        co: &'a CodeObject,
        ordered: &mut Vec<(u32, &'a CodeObject)>,
    ) -> String {
        let id = ordered.len() as u32;
        let idx = self.program.new_function();
        // Qualify the IR id by module + `co.qualname` (which already carries any
        // containing class), so two same-named methods in different classes/modules
        // get distinct, meaningful ids. The `#N` suffix stays a safety net for
        // genuine duplicate qualnames (decorated / conditionally-defined).
        let qualified = qualify(&self.module_prefix, &co.qualname);
        let name = self.unique_function_name(&qualified);
        self.program[idx].set_name(name.clone());
        self.program[idx].set_return_type(ReturnType { arity: 1 });
        // Positional + keyword-only parameters, plus the `*args` / `**kwargs`
        // collector slots (which CPython lays out immediately after them in
        // `co_varnames`). Counting them as parameters lets a positional call bind
        // taint into `*args`, and lets the body's `LOAD_FAST args` resolve to it.
        let mut nparams = (co.arg_count + co.kwonly_count).max(0) as usize;
        if co.flags & CO_VARARGS != 0 {
            nparams += 1;
        }
        if co.flags & CO_VARKEYWORDS != 0 {
            nparams += 1;
        }
        let nparams = nparams.min(co.varnames.len());
        for _ in 0..nparams {
            self.program[idx]
                .params
                .parameters
                .push(ParameterType::SharedFields);
        }
        self.defined_names.insert(co.name.clone());
        self.func_names.insert(id, name.clone());
        self.functions.insert(id, FuncInfo { idx, nparams });
        // Record the VMT row and the bare→qualified resolution index (both
        // program-wide, never cleared per module).
        let class = containing_class(&co.qualname, &co.name);
        self.vmt_rows
            .push((class, co.name.clone(), qualified, name.clone()));
        self.simple_index
            .entry(co.name.clone())
            .or_default()
            .push(name.clone());
        ordered.push((id, co));
        // Register nested code objects, noting any `__init__` method so a call to
        // this (class) function can be lowered as instantiation. Keyed by the
        // class's *simple* name (the bare callee name a `Cls()` call presents),
        // first-writer-wins on a same-named-class collision.
        for nested in &co.nested_code_objects {
            let nested_name = self.register_code(nested, ordered);
            self.classes.nest(&name, &nested.name, &nested_name);
            if nested.name == "__init__" {
                self.class_init
                    .entry(co.name.clone())
                    .or_insert(nested_name);
            }
        }
        name
    }

    /// A program-unique function name derived from `base` (the code object's
    /// qualified name). The first use keeps `base`; later collisions get `#N`.
    fn unique_function_name(&self, base: &str) -> String {
        let base = if base.is_empty() { "<anonymous>" } else { base };
        if !self.name_taken(base) {
            return base.to_string();
        }
        let mut n = 1;
        loop {
            let candidate = format!("{base}#{n}");
            if !self.name_taken(&candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    fn name_taken(&self, name: &str) -> bool {
        self.program.functions.iter().any(|f| f.name == name)
    }

    fn lower_code_object(&mut self, id: u32, co: &CodeObject) -> Result<(), Error> {
        let func_idx = self.functions[&id].idx;
        self.current_function = Some(func_idx);
        let nparams = self.functions[&id].nparams;
        self.in_generator = co.flags & (CO_GENERATOR | CO_ASYNC_GENERATOR) != 0;
        // <=3.11 `FOR_ITER` pops the iterator on exhaust; 3.12+ keeps it and cleans
        // up with `END_FOR`. The presence of `END_FOR` in the code object is the
        // version-robust discriminator (a for-loop on 3.12+ always emits one).
        self.for_exhaust_pops_iter = !co
            .instructions
            .iter()
            .any(|i| matches!(i.opname.as_str(), "END_FOR"));
        // `RESUME` starts every 3.11+ code object; its absence marks a <=3.10 one,
        // where `MAKE_FUNCTION` also consumes a qualname pushed above the code.
        self.pre_3_11 = !co.instructions.iter().any(|i| i.opname == "RESUME");
        self.func_ptr_locals.clear();
        self.import_reads.clear();
        self.block_entry_overrides.clear();
        self.line_column_cursor.clear();
        self.local_origins.clear();
        // The enclosing scope, lowered first, has already called `__build_class__` with a
        // class body.
        let fname = self.program[func_idx].name.to_string();
        // A method's first parameter is its `self`; a static method has none.
        if co.arg_count >= 1
            && !self.static_methods.contains(&fname)
            && let Some(class) = self.classes.method_class(&fname)
        {
            self.local_origins
                .insert(0, Origin::SelfOf(class.to_string()));
        }
        self.class_body = self.classes.is_class(&fname).then_some(fname);

        // --- Build the CFG: leaders → blocks ---
        // A leader is the start of a basic block. Restrict to leaders that are
        // real instruction offsets, then create exactly one block per leader (so
        // no block is left without instructions or a terminator).
        let leaders = compute_leaders(&co.instructions);
        let leader_offsets: Vec<i64> = co
            .instructions
            .iter()
            .map(|i| i.offset)
            .filter(|o| leaders.contains(o))
            .collect();
        let mut block_ids: Vec<BasicBlockIdx> = Vec::with_capacity(leader_offsets.len());
        for _ in &leader_offsets {
            block_ids.push(self.program[func_idx].blocks.new_block());
        }
        // Map each block-leader offset to its block index.
        let mut block_of_offset: BTreeMap<i64, BasicBlockIdx> = BTreeMap::new();
        for (leader_off, bidx) in leader_offsets.iter().zip(block_ids.iter()) {
            block_of_offset.insert(*leader_off, *bidx);
        }

        // Group each instruction into the block of the last leader at or before it.
        let mut blocks: Vec<Vec<usize>> = vec![Vec::new(); leader_offsets.len()];
        for (i, insn) in co.instructions.iter().enumerate() {
            let bi = leader_offsets
                .iter()
                .rposition(|&lo| lo <= insn.offset)
                .unwrap_or(0);
            blocks[bi].push(i);
        }

        // Exception handlers begin with `PUSH_EXC_INFO` (3.11+); a `raise` routes to
        // them (the exception-table edge is not carried in `jump_targets`).
        self.handler_blocks = blocks
            .iter()
            .enumerate()
            .filter(|(_, ins)| {
                ins.first()
                    .map(|&ii| co.instructions[ii].opname == "PUSH_EXC_INFO")
                    .unwrap_or(false)
            })
            .map(|(bi, _)| block_ids[bi])
            .collect();

        // <=3.11 has no `PUSH_EXC_INFO`: a handler is the jump target of a `SETUP_*`
        // and the interpreter pushes the exception triple (traceback, value, type)
        // before entering it. Route `raise` to those blocks too, seeding each with
        // the in-flight exception (`<exc>`) so `except E as e`'s `STORE_FAST` binds
        // the tainted value. `entry_stacks` is seeded below, once it exists.
        let setup_handler_offsets: BTreeSet<i64> = co
            .instructions
            .iter()
            .filter(|i| is_setup_exception(i.opname.as_str()))
            .flat_map(|i| i.jump_targets.iter().copied())
            .collect();

        // Operand-stack values that live across a block boundary (loop
        // accumulators, the `FOR_ITER` iterator, exception values, a conditional
        // expression's value) are threaded through: each block is simulated
        // starting from an entry stack seeded by its first-processed predecessor.
        // A later predecessor of a block not yet lowered (a forward join) is merged
        // in: where it disagrees with the seed on a slot, the block reads a fresh
        // temp that each predecessor assigns its own value to at its end. Blocks
        // run in ascending-offset order, so a pre-loop predecessor seeds a loop
        // header before the back edge is seen, and the header keeps that seed.
        let mut entry_stacks: BTreeMap<BasicBlockIdx, Vec<Slot>> = BTreeMap::new();
        // The predecessor that seeded each block, and its last instruction's
        // source info.
        let mut seeded_by: BTreeMap<BasicBlockIdx, (BasicBlockIdx, SourceInfo)> = BTreeMap::new();
        // Each join's temps, by slot index into its entry stack.
        let mut join_temps: BTreeMap<BasicBlockIdx, BTreeMap<usize, VariableRef>> = BTreeMap::new();
        // Blocks already simulated, whose entry stack can no longer change.
        let mut lowered: BTreeSet<BasicBlockIdx> = BTreeSet::new();

        // Seed each <=3.11 `SETUP_*` handler with the exception triple, all modeled
        // as the in-flight exception `<exc>` so however the handler shuffles the
        // triple, the value it binds carries the raised exception's taint.
        for off in &setup_handler_offsets {
            if let Some(&block) = block_of_offset.get(off) {
                let mut exc = || Slot::val(Exp::variable(self.local(EXC_LOCAL)));
                entry_stacks.insert(block, vec![exc(), exc(), exc()]);
                if !self.handler_blocks.contains(&block) {
                    self.handler_blocks.push(block);
                }
            }
        }

        // Offset immediately following the last instruction of each block (its
        // fallthrough successor start), if any.
        for (bi, insn_indices) in blocks.iter().enumerate() {
            let block_idx = block_ids[bi];
            lowered.insert(block_idx);
            let mut sim =
                StackSim::with_entry(entry_stacks.get(&block_idx).cloned().unwrap_or_default());
            let mut stmts: Vec<Statement> = Vec::new();
            let mut terminator: Option<Terminator> = None;
            let mut last_si = None;

            for &ii in insn_indices {
                let insn = &co.instructions[ii];
                let si = self.source_info_for(insn);
                last_si = Some(si);
                let is_last = ii == *insn_indices.last().unwrap();
                if let Some(term) = self.lower_instruction(
                    co,
                    nparams,
                    insn,
                    &mut sim,
                    &mut stmts,
                    si,
                    is_last,
                    &block_of_offset,
                )? {
                    terminator = Some(term);
                }
                if std::mem::take(&mut self.stopped) {
                    terminator = Some(Terminator::new(TerminatorKind::Unreachable, si));
                    break;
                }
            }

            // No control-flow terminator emitted: fall through to the next block,
            // else return.
            if terminator.is_none() {
                let last_off = insn_indices
                    .last()
                    .map(|&ii| co.instructions[ii].offset)
                    .unwrap_or(0);
                let next = block_of_offset
                    .range((
                        std::ops::Bound::Excluded(last_off),
                        std::ops::Bound::Unbounded,
                    ))
                    .next()
                    .map(|(_, b)| *b);
                terminator = Some(match next {
                    Some(b) => Terminator::new_kind(TerminatorKind::Goto {
                        targets: smallvec![b],
                    }),
                    None => Terminator::new_kind(TerminatorKind::Return {
                        args: smallvec![Exp::new_bytes(Vec::new())],
                    }),
                });
            }

            // Thread this block's exit stack to each successor.
            if let Some(Terminator {
                kind: TerminatorKind::Goto { targets },
                ..
            }) = &terminator
            {
                let last_si = last_si.unwrap_or_else(|| self.zero_source_info());
                let exit = sim.snapshot();
                for succ in targets {
                    // A per-edge override (e.g. a `FOR_ITER` exhaust edge that popped
                    // the iterator) wins over the predecessor's plain exit snapshot.
                    let seed = self
                        .block_entry_overrides
                        .get(succ)
                        .cloned()
                        .unwrap_or_else(|| exit.clone());
                    let Some(entry) = entry_stacks.get_mut(succ) else {
                        entry_stacks.insert(*succ, seed);
                        seeded_by.insert(*succ, (block_idx, last_si));
                        continue;
                    };
                    // A `SETUP_*` handler's seed comes from no predecessor.
                    let Some(&(first, first_si)) = seeded_by.get(succ) else {
                        continue;
                    };
                    // Handler entry stacks are modeled, not threaded, and stacks of
                    // different depths have no slot-by-slot correspondence.
                    if lowered.contains(succ)
                        || first == block_idx
                        || self.handler_blocks.contains(succ)
                        || entry.len() != seed.len()
                    {
                        continue;
                    }
                    let temps = join_temps.entry(*succ).or_default();
                    for (i, (have, new)) in entry.iter_mut().zip(&seed).enumerate() {
                        if have.is_null || new.is_null || have.exp == new.exp {
                            continue;
                        }
                        let temp = match temps.get(&i) {
                            Some(t) => t.clone(),
                            None => {
                                let t = self.fresh();
                                self.program[func_idx].blocks.blocks_mut()[first].push_back(
                                    Statement::new(
                                        StatementKind::assign(t.clone(), [have.exp.clone()]),
                                        first_si,
                                    ),
                                );
                                have.exp = Exp::variable(t.clone());
                                temps.insert(i, t.clone());
                                t
                            }
                        };
                        stmts.push(Statement::new(
                            StatementKind::assign(temp, [new.exp.clone()]),
                            last_si,
                        ));
                    }
                }
            }

            let block = &mut self.program[func_idx].blocks.blocks_mut()[block_idx];
            for s in stmts {
                block.push_back(s);
            }
            block.terminator = terminator;
        }

        Ok(())
    }

    /// Lower one instruction, mutating the stack `sim` and appending statements.
    /// Returns a terminator if this instruction ends the block with control flow
    /// (return/jump); `None` means fall through.
    #[allow(clippy::too_many_arguments)]
    fn lower_instruction(
        &mut self,
        co: &CodeObject,
        nparams: usize,
        insn: &Instruction,
        sim: &mut StackSim,
        stmts: &mut Vec<Statement>,
        si: SourceInfo,
        is_last: bool,
        block_of_offset: &BTreeMap<i64, BasicBlockIdx>,
    ) -> Result<Option<Terminator>, Error> {
        let op = insn.opname.as_str();

        // A helper to compute the Goto terminator from resolved jump targets plus
        // (for conditional jumps) the fallthrough.
        let goto_from = |targets: &[i64], fallthrough: bool| -> Terminator {
            let mut out: SmallVec<[BasicBlockIdx; 4]> = smallvec![];
            for t in targets {
                if let Some(b) = block_of_offset.get(t)
                    && !out.contains(b)
                {
                    out.push(*b);
                }
            }
            if fallthrough
                && let Some((_, b)) = block_of_offset
                    .range((
                        std::ops::Bound::Excluded(insn.offset),
                        std::ops::Bound::Unbounded,
                    ))
                    .next()
                && !out.contains(b)
            {
                out.push(*b);
            }
            Terminator::new_kind(TerminatorKind::Goto { targets: out })
        };

        match op {
            // --- No stack effect ---
            "RESUME" | "NOP" | "PRECALL" | "CACHE" | "MAKE_CELL" | "COPY_FREE_VARS"
            | "EXTENDED_ARG" | "RETURN_GENERATOR" | "SETUP_ANNOTATIONS" | "POP_BLOCK"
            | "POP_EXCEPT" | "NOT_TAKEN" | "SETUP_FINALLY" => {}
            // <=3.10 `async with`: sets up the cleanup block under the awaited
            // `__aenter__` result, leaving the stack as it was.
            "SETUP_ASYNC_WITH" => {}
            // 3.12: the keyword names of the following `CALL`.
            "KW_NAMES" => {
                self.kw_names = parse_str_tuple(&self.const_slot(co, insn).0).len();
            }
            // 3.10 generator entry: pops the `None` a generator is first sent,
            // which the simulated stack never holds.
            "GEN_START" => {}

            // Entry of an exception handler: push the in-flight exception so the
            // handler's `STORE_FAST` (`except E as e`) binds it. Connected to the
            // `raise` via the `<exc>` local.
            "PUSH_EXC_INFO" => {
                let ex = self.local(EXC_LOCAL);
                sim.push(Slot::val(Exp::variable(ex)));
            }

            // --- Loads of closure cells (shared with nested scopes) ---
            // `LOAD_CLOSURE` (<=3.12) pushes a cell to build the closure tuple for a
            // nested `MAKE_FUNCTION`; 3.13+ uses a plain `LOAD_FAST` of the cell
            // instead. Model both as loading the cell's value: leaving `LOAD_CLOSURE`
            // unhandled underflows the stack (the following `BUILD_TUPLE` pops an
            // absent operand) and drops the captured value.
            "LOAD_DEREF" | "LOAD_CLASSDEREF" | "LOAD_CLOSURE" => {
                let name = self.deref_name(co, insn);
                let v = self.load_cell(stmts, &name, si);
                sim.push(Slot::val(Exp::variable(v)));
            }

            // --- Loads of locals ---
            "LOAD_FAST" | "LOAD_FAST_CHECK" | "LOAD_FAST_AND_CLEAR" | "LOAD_FAST_BORROW" => {
                let idx = insn.arg.unwrap_or(0) as usize;
                // A fast index beyond `varnames` addresses a cell variable in its
                // defining scope: route it to the shared cell namespace.
                if idx >= co.varnames.len() {
                    let name = self.deref_name(co, insn);
                    let v = self.load_cell(stmts, &name, si);
                    sim.push(Slot::val(Exp::variable(v)));
                } else {
                    let v = self.local_ref(co, nparams, idx);
                    // Carry a function-pointer name so a call through this local
                    // resolves to a direct call.
                    let fname = co
                        .varnames
                        .get(idx)
                        .and_then(|n| self.func_ptr_locals.get(n).cloned());
                    sim.push(Slot {
                        origin: self.local_origin(idx),
                        ..Slot::named(Exp::variable(v), fname)
                    });
                }
            }
            "LOAD_FAST_LOAD_FAST" | "LOAD_FAST_BORROW_LOAD_FAST_BORROW" => {
                let arg = insn.arg.unwrap_or(0) as usize;
                let a = self.local_ref(co, nparams, arg >> 4);
                let b = self.local_ref(co, nparams, arg & 0xF);
                sim.push(Slot {
                    origin: self.local_origin(arg >> 4),
                    ..Slot::val(Exp::variable(a))
                });
                sim.push(Slot {
                    origin: self.local_origin(arg & 0xF),
                    ..Slot::val(Exp::variable(b))
                });
            }

            // --- Stores of closure cells (shared with nested scopes) ---
            "STORE_DEREF" => {
                let name = self.deref_name(co, insn);
                let v = self.pop_exp(sim);
                self.store_cell(stmts, &name, v, si);
            }

            // --- Stores of locals ---
            "STORE_FAST" | "STORE_FAST_MAYBE_NULL" => {
                let idx = insn.arg.unwrap_or(0) as usize;
                let slot = self.pop_slot(sim);
                if idx >= co.varnames.len() {
                    let name = self.deref_name(co, insn);
                    self.store_cell(stmts, &name, slot.exp, si);
                } else {
                    let dest = self.local_ref(co, nparams, idx);
                    self.local_origins.insert(idx, slot.origin.clone());
                    self.track_func_ptr_local(co, idx, &slot);
                    self.snapshot_stacked_local(sim, stmts, &dest, si);
                    stmts.push(Statement::new(StatementKind::assign(dest, [slot.exp]), si));
                }
            }
            "STORE_FAST_STORE_FAST" => {
                let arg = insn.arg.unwrap_or(0) as usize;
                let d1 = self.local_ref(co, nparams, arg >> 4);
                let d2 = self.local_ref(co, nparams, arg & 0xF);
                self.local_origins.remove(&(arg >> 4));
                self.local_origins.remove(&(arg & 0xF));
                let v1 = self.pop_exp(sim);
                // `v2` stays on the stack until `d1` is stored, so the snapshot sees it.
                self.snapshot_stacked_local(sim, stmts, &d1, si);
                stmts.push(Statement::new(StatementKind::assign(d1, [v1]), si));
                let v2 = self.pop_exp(sim);
                self.snapshot_stacked_local(sim, stmts, &d2, si);
                stmts.push(Statement::new(StatementKind::assign(d2, [v2]), si));
            }
            "STORE_FAST_LOAD_FAST" => {
                let arg = insn.arg.unwrap_or(0) as usize;
                let d = self.local_ref(co, nparams, arg >> 4);
                let l = self.local_ref(co, nparams, arg & 0xF);
                self.local_origins.remove(&(arg >> 4));
                let v = self.pop_exp(sim);
                self.snapshot_stacked_local(sim, stmts, &d, si);
                stmts.push(Statement::new(StatementKind::assign(d, [v]), si));
                sim.push(Slot::val(Exp::variable(l)));
            }

            // --- Return of a const ---
            "RETURN_CONST" => {
                let exp = self.const_exp(co, insn);
                return Ok(Some(self.return_terminator(exp)));
            }

            // --- Loads of consts ---
            "LOAD_CONST" | "LOAD_CONST_IMMORTAL" | "LOAD_SMALL_INT" => {
                let (exp, name) = self.const_slot(co, insn);
                let origin = match name {
                    None => Origin::Literal,
                    Some(_) => Origin::Unknown,
                };
                sim.push(Slot {
                    origin,
                    ..Slot::named(exp, name)
                });
            }

            // --- Loads of globals / names ---
            "LOAD_GLOBAL" | "LOAD_NAME" => {
                let name = self.name_operand(co, insn);
                // 3.11+ pushes a NULL for the following CALL; see `pushes_null_marker`.
                if op == "LOAD_GLOBAL" && pushes_null_marker(insn) {
                    sim.push(Slot::null());
                }
                let module = self.module_imports.contains(&name);
                let call_by_value = self.func_ptr_globals.contains(&name);
                let v = self.load_global(stmts, &name, si);
                let origin = Origin::Name {
                    module: self.module_prefix.clone(),
                    class: self.class_body.clone().filter(|_| op == "LOAD_NAME"),
                    name: name.clone(),
                };
                sim.push(Slot {
                    module,
                    call_by_value,
                    origin,
                    ..Slot::named(Exp::variable(v), Some(name))
                });
            }
            "LOAD_BUILD_CLASS" => {
                sim.push(Slot::named(
                    Exp::new_str("__build_class__"),
                    Some("__build_class__".to_string()),
                ));
            }

            // --- Stores of globals / names ---
            "STORE_GLOBAL" | "STORE_NAME" => {
                let name = self.name_operand(co, insn);
                let Slot { exp: v, origin, .. } = self.pop_slot(sim);
                // A class body's `STORE_NAME` binds a class attribute, not a global.
                let class = self.class_body.as_deref().filter(|_| op == "STORE_NAME");
                let module = self.module_prefix.clone();
                self.classes.bind(&module, class, &name, origin);
                if (op == "STORE_GLOBAL" || co.name == "<module>")
                    && let Exp::ObjectRef(ctadl_ir::CallObject::FunctionPtr(f)) = &v
                    && !self
                        .simple_index
                        .get(&name)
                        .is_some_and(|fqs| fqs.iter().any(|fq| fq.as_str() == &**f))
                {
                    self.func_ptr_globals.insert(name.clone());
                }
                self.store_global(stmts, &name, v, si);
            }
            "DELETE_GLOBAL" | "DELETE_NAME" | "DELETE_FAST" | "DELETE_DEREF" => {}

            // --- Attributes ---
            "LOAD_ATTR" => {
                let name = self.name_operand(co, insn);
                let obj = self.pop_slot(sim);
                let stops = stops_process(&obj, &name);
                let obj_var = self.as_variable(stmts, obj.exp, si);
                let loaded = self.load_attr(stmts, obj_var.clone(), &name, si);
                // 3.12+ merged `LOAD_METHOD` into `LOAD_ATTR`: a method load pushes
                // self alongside the method for the following CALL, marked in
                // `argrepr` ("NULL|self"). <=3.11 keeps a separate `LOAD_METHOD` and
                // `LOAD_ATTR`'s `arg` is a plain name index, so the low bit is
                // meaningless there — key on the marker instead.
                let method_load = pushes_null_marker(insn);
                if method_load {
                    sim.push(Slot::method_self(Exp::variable(obj_var.clone())));
                }
                // A call through this plain load passes no self: before 3.11 a
                // method call with keywords (`x.f(k=a)`, `CALL_FUNCTION_KW`), from
                // 3.11 any method call on a name an import binds at module scope,
                // compiled as for a module. Unless `x` is a module, the call still
                // binds `x` as self.
                let receiver = (!method_load && !obj.module).then(|| Exp::variable(obj_var));
                sim.push(Slot {
                    receiver,
                    stops,
                    origin: obj.origin.attr(&name),
                    ..Slot::named(Exp::variable(loaded), Some(name))
                });
            }
            "LOAD_METHOD" => {
                let name = self.name_operand(co, insn);
                let obj = self.pop_slot(sim);
                let stops = stops_process(&obj, &name);
                let obj_var = self.as_variable(stmts, obj.exp, si);
                let loaded = self.load_attr(stmts, obj_var.clone(), &name, si);
                // On a module the method is a plain function, so the call passes no
                // self. <=3.10 still emits `LOAD_METHOD` for `m.f(x)` on an imported
                // `m`; 3.11+ compiles it as `LOAD_ATTR` and a plain call.
                sim.push(if obj.module {
                    Slot::null()
                } else {
                    Slot::method_self(Exp::variable(obj_var))
                });
                sim.push(Slot {
                    stops,
                    origin: obj.origin.attr(&name),
                    ..Slot::named(Exp::variable(loaded), Some(name))
                });
            }
            "STORE_ATTR" => {
                let name = self.name_operand(co, insn);
                let obj = self.pop_exp(sim);
                let value = self.pop_exp(sim);
                let obj_var = self.as_variable(stmts, obj, si);
                self.store_attr(stmts, obj_var, &name, value, si);
            }
            "DELETE_ATTR" => {
                self.pop_exp(sim);
            }

            // --- Subscript (container[key]) ---
            // 3.14 merged `BINARY_SUBSCR` into `BINARY_OP` with a subscript operator
            // (`argrepr == "[]"`); route it here rather than to the generic binary op
            // so the element is read from the container's `.item` field.
            "BINARY_SUBSCR" | "BINARY_SLICE" | "BINARY_OP"
                if op != "BINARY_OP" || insn.argrepr.as_deref() == Some("[]") =>
            {
                let _key = self.pop_exp(sim);
                let container = self.pop_exp(sim);
                let cvar = self.as_variable(stmts, container, si);
                let loaded = self.load_attr(stmts, cvar, ITEM_FIELD, si);
                sim.push(Slot::val(Exp::variable(loaded)));
            }
            "STORE_SUBSCR" | "STORE_SLICE" => {
                let _key = self.pop_exp(sim);
                let container = self.pop_exp(sim);
                let value = self.pop_exp(sim);
                let cvar = self.as_variable(stmts, container, si);
                self.store_attr(stmts, cvar, ITEM_FIELD, value, si);
            }

            // --- Iteration ---
            "GET_ITER" | "GET_AITER" | "GET_YIELD_FROM_ITER" => {
                let it = self.pop_exp(sim);
                let v = self.as_variable(stmts, it, si);
                sim.push(Slot::val(Exp::variable(v)));
            }
            "FOR_ITER" => {
                // The yielded element is item(iter). On the loop-body (continue)
                // edge the iterator stays and the element is pushed on top. On the
                // loop-exhaust edge the stack is version-dependent: 3.12+ keeps both
                // iterator and element (cleaned up by `END_FOR` [+ `POP_TOP`/
                // `POP_ITER`] at the exit target); <=3.11 pops the iterator and
                // pushes nothing. Give the exit block that popped stack directly.
                if self.for_exhaust_pops_iter {
                    let mut exit_stack = sim.snapshot();
                    exit_stack.pop(); // the iterator, gone on the exhaust edge
                    for t in &insn.jump_targets {
                        if let Some(&b) = block_of_offset.get(t) {
                            self.block_entry_overrides.insert(b, exit_stack.clone());
                        }
                    }
                }
                let iter = sim.peek_exp(&mut || self.fresh());
                let ivar = self.as_variable(stmts, iter, si);
                let elt = self.load_attr(stmts, ivar, ITEM_FIELD, si);
                sim.push(Slot::val(Exp::variable(elt)));
                if is_last {
                    return Ok(Some(goto_from(&insn.jump_targets, true)));
                }
            }
            // Cleans up after a 3.12+ `FOR_ITER` loop. The element the exhaust edge
            // carries is always popped; the iterator is popped here too on 3.12
            // (`END_FOR` stack_effect -2), but on 3.13+ (-1) a following
            // `POP_TOP`/`POP_ITER` pops it instead. Detect that by the next opcode so
            // the post-loop stack stays aligned and later stores bind correctly.
            "END_FOR" => {
                self.pop_exp(sim);
                let next_pops_iter = co
                    .instructions
                    .iter()
                    .find(|i| i.offset > insn.offset)
                    .map(|i| matches!(i.opname.as_str(), "POP_TOP" | "POP_ITER"))
                    .unwrap_or(false);
                if !next_pops_iter {
                    self.pop_exp(sim);
                }
            }
            "END_ASYNC_FOR" => {
                self.pop_exp(sim);
            }
            // 3.14 iterator cleanup after a loop; pops the iterator `FOR_ITER` left.
            "POP_ITER" => {
                self.pop_exp(sim);
            }

            // --- Container building ---
            // A collection literal models each element as living in the container's
            // shared `.item` field, so a later subscript / unpack / iteration
            // (which all read `.item`) sees the element's taint.
            "BUILD_TUPLE" | "BUILD_LIST" | "BUILD_SET" => {
                let n = insn.arg.unwrap_or(0) as usize;
                let mut elts = self.pop_n_slots(sim, n);
                elts.reverse();
                let tmp = self.new_container(stmts, si);
                for e in &elts {
                    self.store_attr(stmts, tmp.clone(), ITEM_FIELD, e.exp.clone(), si);
                }
                sim.push(Slot {
                    elements: (op == "BUILD_TUPLE").then_some(elts),
                    origin: Origin::Literal,
                    ..Slot::val(Exp::variable(tmp))
                });
            }
            // A string join (f-strings, `str.join`-style concatenation) taints the
            // whole result, not an element field: keep it a direct assignment so the
            // concatenated value itself carries the taint.
            "BUILD_STRING" => {
                let n = insn.arg.unwrap_or(0) as usize;
                let elts = self.pop_n(sim, n);
                let tmp = self.fresh();
                stmts.push(Statement::new(StatementKind::assign(tmp.clone(), elts), si));
                sim.push(Slot {
                    origin: Origin::Literal,
                    ..Slot::val(Exp::variable(tmp))
                });
            }
            "BUILD_MAP" => {
                // n key/value pairs; only the values carry data-flow of interest.
                let n = insn.arg.unwrap_or(0) as usize;
                let elts = self.pop_n(sim, n * 2);
                let tmp = self.new_container(stmts, si);
                for pair in elts.chunks(2) {
                    if let [_key, value] = pair {
                        self.store_attr(stmts, tmp.clone(), ITEM_FIELD, value.clone(), si);
                    }
                }
                sim.push(Slot {
                    origin: Origin::Literal,
                    ..Slot::val(Exp::variable(tmp))
                });
            }
            "BUILD_CONST_KEY_MAP" => {
                // n values on the stack, then a constant tuple of keys on top.
                let n = insn.arg.unwrap_or(0) as usize;
                let _keys = self.pop_exp(sim);
                let vals = self.pop_n(sim, n);
                let tmp = self.new_container(stmts, si);
                for v in vals {
                    self.store_attr(stmts, tmp.clone(), ITEM_FIELD, v, si);
                }
                sim.push(Slot {
                    origin: Origin::Literal,
                    ..Slot::val(Exp::variable(tmp))
                });
            }
            "LIST_APPEND" | "SET_ADD" => {
                let i = insn.arg.unwrap_or(1) as usize;
                let value = self.pop_exp(sim);
                if let Some(container) = sim.peek_at(i) {
                    let cvar = self.as_variable(stmts, container.exp.clone(), si);
                    self.store_attr(stmts, cvar, ITEM_FIELD, value, si);
                }
            }
            "MAP_ADD" => {
                let i = insn.arg.unwrap_or(1) as usize;
                let value = self.pop_exp(sim);
                let _key = self.pop_exp(sim);
                if let Some(container) = sim.peek_at(i) {
                    let cvar = self.as_variable(stmts, container.exp.clone(), si);
                    self.store_attr(stmts, cvar, ITEM_FIELD, value, si);
                }
            }
            // An extend adds the iterable's elements (its `.item`), so `[*args, x]`
            // holds args' elements. The iterable itself is stored too, for one
            // tainted as a whole (a string, an opaque result).
            "LIST_EXTEND" | "SET_UPDATE" | "DICT_UPDATE" | "DICT_MERGE" => {
                let value = self.pop_exp(sim);
                let i = insn.arg.unwrap_or(1) as usize;
                if let Some(container) = sim.peek_at(i) {
                    let cvar = self.as_variable(stmts, container.exp.clone(), si);
                    let vvar = self.as_variable(stmts, value, si);
                    let elt = self.load_attr(stmts, vvar.clone(), ITEM_FIELD, si);
                    self.store_attr(stmts, cvar.clone(), ITEM_FIELD, Exp::variable(vvar), si);
                    self.store_attr(stmts, cvar, ITEM_FIELD, Exp::variable(elt), si);
                }
            }

            // --- Unpacking ---
            "UNPACK_SEQUENCE" => {
                let n = insn.arg.unwrap_or(0) as usize;
                let seq = self.pop_slot(sim);
                // Unpacking a tuple literal of the same length yields its elements,
                // as CPython's own rewrite to `SWAP` does for up to three of them.
                if let Some(elts) = seq.elements.filter(|e| e.len() == n) {
                    for e in elts.into_iter().rev() {
                        sim.push(e);
                    }
                    return Ok(None);
                }
                let svar = self.as_variable(stmts, seq.exp, si);
                // Each unpacked element is item(seq). Push n of them.
                for _ in 0..n {
                    let elt = self.load_attr(stmts, svar.clone(), ITEM_FIELD, si);
                    sim.push(Slot::val(Exp::variable(elt)));
                }
            }

            // --- Function creation ---
            "MAKE_FUNCTION" => {
                // The code object is the slot that must survive as the function
                // pointer, but its stack position is version-dependent:
                //   <=3.10: [defaults?, kwdefaults?, annotations?, closure?, code,
                //           qualname]  — qualname on top, extras below the code.
                //   3.11/3.12: [ ...extras, code]  — code on top, extras below.
                //   3.13+: [code]  — `arg` is absent; closure etc. arrive later via
                //           SET_FUNCTION_ATTRIBUTE.
                // In every case the flag extras sit *below* the code, so pop the
                // qualname (<=3.10 only) and the code off the top, then the extras.
                let extra = insn
                    .arg
                    .map(|a| (a as u32).count_ones() as usize)
                    .unwrap_or(0);
                if self.pre_3_11 {
                    self.pop_exp(sim); // qualname
                }
                let code_slot = sim.pop(&mut || self.fresh());
                self.pop_n(sim, extra); // defaults/kwdefaults/annotations/closure
                sim.push(code_slot);
            }
            "SET_FUNCTION_ATTRIBUTE" => {
                // TOS is the function, TOS1 the attribute value (defaults, closure,
                // …). Pop the value, keep the function on the stack.
                let func = self.pop_slot(sim);
                self.pop_exp(sim);
                sim.push(func);
            }

            // --- Calls ---
            "CALL" | "CALL_FUNCTION" | "CALL_METHOD" | "CALL_KW" | "CALL_FUNCTION_KW" => {
                let argc = insn.arg.unwrap_or(0) as usize;
                // Zero-argument `super()` takes self from the frame, not from its
                // arguments. Before 3.12 (no `LOAD_SUPER_ATTR`) `super().m()` calls
                // the builtin and loads `m` off its result; stand the first
                // parameter in for that result, as `LOAD_SUPER_ATTR` reads `m` off
                // self.
                if argc == 0
                    && nparams > 0
                    && sim.peek_at(1).and_then(|s| s.name.as_deref()) == Some("super")
                {
                    self.pop_slot(sim);
                    if op != "CALL_FUNCTION" {
                        self.pop_slot(sim); // 3.11+ NULL
                    }
                    let this = VariableRef::new_parameter(ParameterIdx::new(0));
                    sim.push(Slot::val(Exp::variable(this)));
                } else {
                    self.lower_call(op, argc, sim, stmts, si);
                }
            }
            "CALL_FUNCTION_EX" => {
                self.lower_call_ex(insn, sim, stmts, si);
            }

            // --- Copies / stack shuffles ---
            "COPY" => {
                let i = insn.arg.unwrap_or(1) as usize;
                let slot = sim
                    .peek_at(i)
                    .cloned()
                    .unwrap_or_else(|| Slot::val(Exp::variable(self.fresh())));
                sim.push(slot);
            }
            "DUP_TOP" => {
                let slot = sim
                    .peek_at(1)
                    .cloned()
                    .unwrap_or_else(|| Slot::val(Exp::variable(self.fresh())));
                sim.push(slot);
            }
            "DUP_TOP_TWO" => {
                let [second, top] = [2, 1].map(|i| {
                    sim.peek_at(i)
                        .cloned()
                        .unwrap_or_else(|| Slot::val(Exp::variable(self.fresh())))
                });
                sim.push(second);
                sim.push(top);
            }
            "SWAP" => {
                let i = insn.arg.unwrap_or(1) as usize;
                sim.swap(i);
            }
            // <=3.10 stack rotations; 3.11+ uses `SWAP`.
            "ROT_TWO" => sim.rot(2),
            "ROT_THREE" => sim.rot(3),
            "ROT_FOUR" => sim.rot(4),
            "ROT_N" => sim.rot(insn.arg.unwrap_or(0) as usize),
            "POP_TOP" => {
                self.pop_exp(sim);
            }
            "PUSH_NULL" => sim.push(Slot::null()),

            // --- Yields ---
            // Each yielded value becomes an element of the generator-result object;
            // the value the resumed `yield` evaluates to (a `.send()` argument) is
            // modeled as an unknown fresh value.
            "YIELD_VALUE" => {
                let v = self.pop_exp(sim);
                let gr = self.local(GEN_RESULT);
                self.store_attr(stmts, gr, ITEM_FIELD, v, si);
                sim.push(Slot::val(Exp::variable(self.fresh())));
            }

            // --- Returns / raises ---
            "RETURN_VALUE" => {
                let v = self.pop_exp(sim);
                return Ok(Some(self.return_terminator(v)));
            }
            "RAISE_VARARGS" | "RERAISE" => {
                let n = if op == "RAISE_VARARGS" {
                    insn.arg.unwrap_or(0) as usize
                } else {
                    0
                };
                let popped = self.pop_n(sim, n);
                // `raise exc` / `raise exc from cause`: the exception object is the
                // first-pushed operand. Store it into `<exc>` so a handler recovers
                // it, since the raise→handler edge is not in `jump_targets`.
                if let Some(exc) = popped.first() {
                    let ex = self.local(EXC_LOCAL);
                    stmts.push(Statement::new(StatementKind::assign(ex, [exc.clone()]), si));
                }
                // Route to this function's handlers so their blocks are reachable
                // and `<exc>` flows in; fall back to a return when there are none.
                if self.handler_blocks.is_empty() {
                    return Ok(Some(Terminator::new_kind(TerminatorKind::Return {
                        args: smallvec![Exp::new_bytes(Vec::new())],
                    })));
                }
                return Ok(Some(Terminator::new_kind(TerminatorKind::Goto {
                    targets: self.handler_blocks.iter().copied().collect(),
                })));
            }

            // --- Imports ---
            // `IMPORT_NAME` pops the fromlist (TOS) and level (TOS1) and pushes the
            // imported module's namespace; without a fromlist (`import a.b`), its
            // top-level package's (`a`).
            "IMPORT_NAME" => {
                let fromlist = self.pop_exp(sim);
                let level = const_int(&self.pop_exp(sim)).unwrap_or(0);
                let name = absolute_module(
                    &self.module_prefix,
                    self.is_package,
                    usize::try_from(level).unwrap_or(0),
                    &self.name_operand(co, insn),
                    &self.crawl_root,
                );
                let pushed = match fromlist {
                    Exp::Bytes(none) if none.is_empty() => name.split('.').next().unwrap_or(""),
                    _ => &name,
                };
                let path = self.module_path(pushed);
                let module = self.load_import(stmts, path, si);
                sim.push(Slot {
                    origin: Origin::Module(name.clone()),
                    ..Slot::named(Exp::variable(module), Some(name))
                });
            }
            // `IMPORT_FROM` reads an attribute of the module on top of the stack
            // *without* popping it (the module stays for a following `IMPORT_FROM`
            // or its cleanup `POP_TOP`). Like `LOAD_ATTR`, but non-consuming.
            "IMPORT_FROM" => {
                let name = self.name_operand(co, insn);
                let origin = match sim.peek_at(1).map(|s| &s.origin) {
                    Some(Origin::Module(m)) => Origin::FromImport(m.clone(), name.clone()),
                    Some(other) => other.attr(&name),
                    None => Origin::Unknown,
                };
                let module = sim.peek_exp(&mut || self.fresh());
                let mvar = self.as_variable(stmts, module, si);
                let loaded = match self.import_reads.get(&mvar).cloned() {
                    Some(mut path) => {
                        path.push(PathSegment::field(&name));
                        self.load_import(stmts, path, si)
                    }
                    None => self.load_attr(stmts, mvar, &name, si),
                };
                sim.push(Slot {
                    origin,
                    ..Slot::named(Exp::variable(loaded), Some(name))
                });
            }
            // `from m import *`: pop the module; the names it binds are unmodeled.
            "IMPORT_STAR" => {
                self.pop_exp(sim);
                let module = self.module_prefix.clone();
                self.classes.star_import(&module);
            }
            // Pushes the `AssertionError` builtin for a failing `assert`.
            "LOAD_ASSERTION_ERROR" => {
                sim.push(Slot::named(
                    Exp::new_str("AssertionError"),
                    Some("AssertionError".to_string()),
                ));
            }

            // 3.14 replaced `LOAD_ASSERTION_ERROR` with this table of builtins: an
            // `assert` raises the first, and `tuple`/`all`/`any` of a generator are
            // inlined behind an `is` test against these.
            "LOAD_COMMON_CONSTANT" => {
                const COMMON: [&str; 5] = [
                    "AssertionError",
                    "NotImplementedError",
                    "tuple",
                    "all",
                    "any",
                ];
                let name = insn.arg.and_then(|a| COMMON.get(a as usize)).map_or_else(
                    || insn.argrepr.clone().unwrap_or_default(),
                    |n| n.to_string(),
                );
                sim.push(Slot::named(Exp::new_str(&name), Some(name)));
            }

            // --- With statements ---
            // `BEFORE_WITH` / `BEFORE_ASYNC_WITH`, and `SETUP_WITH` (<=3.10, which
            // also sets up the cleanup block), replace the context manager with
            // its `__exit__` (kept below for the exception path) and push the
            // `__enter__` result (which a following `STORE_FAST` binds to the `as`
            // target). Model the entered value as derived from the manager so taint
            // flows through `with mgr as x`.
            "BEFORE_WITH" | "BEFORE_ASYNC_WITH" | "SETUP_WITH" => {
                let mgr = self.pop_exp(sim);
                let mvar = self.as_variable(stmts, mgr, si);
                let exit = self.load_attr(stmts, mvar.clone(), "__exit__", si);
                // The entered value (`as` target) is `mgr.__enter__()`. The common
                // `__enter__` returns `self`, so model the entered value as derived
                // directly from the manager value — a plain assignment, so a tainted
                // manager taints the `as` target. (A field load `mgr.__enter__` would
                // instead yield the bound method and, under field-sensitive
                // propagation, would not carry the manager's own taint.)
                let entered = self.fresh();
                stmts.push(Statement::new(
                    StatementKind::assign(entered.clone(), [Exp::variable(mvar)]),
                    si,
                ));
                sim.push(Slot::val(Exp::variable(exit)));
                sim.push(Slot::val(Exp::variable(entered)));
            }
            // 3.14 replaced `BEFORE_WITH` with `LOAD_SPECIAL` of `__exit__` and
            // `__enter__`, each called by a following `CALL`. Like a method
            // `LOAD_ATTR`, it pops the manager and pushes the method, then the
            // manager as self, so the `as` target is the result of an ordinary
            // `__enter__(manager)` call.
            "LOAD_SPECIAL" => {
                let name = insn.argrepr.clone().unwrap_or_default();
                let mgr = self.pop_exp(sim);
                let mvar = self.as_variable(stmts, mgr, si);
                let method = self.load_attr(stmts, mvar.clone(), &name, si);
                sim.push(Slot::named(Exp::variable(method), Some(name)));
                sim.push(Slot::val(Exp::variable(mvar)));
            }
            // On the exception path of a `with`, call `__exit__(type, val, tb)` and
            // push its result. Consumes nothing (the exit fn and exc info are left
            // for the surrounding cleanup); model the result as unknown.
            "WITH_EXCEPT_START" => {
                sim.push(Slot::val(Exp::variable(self.fresh())));
            }

            // --- Exception handling (3.11+) ---
            // `CHECK_EXC_MATCH` tests the raised exception (TOS1) against a type
            // (TOS): pop the type, push the bool result, leave the exception below.
            "CHECK_EXC_MATCH" => {
                self.pop_exp(sim);
                sim.push(Slot::val(Exp::variable(self.fresh())));
            }
            // `CHECK_EG_MATCH` (`except*`, 3.11+) splits the in-flight exception
            // group (TOS1) against a type (TOS): pop both and push `rest` (the
            // non-matching subgroup) then `matched` (the matching subgroup, bound
            // by `except* E as e`). Both subgroups are carved from the original
            // group, so both carry its taint -- derive each from the group operand
            // so a tainted exception reaches the handler's bound variable.
            "CHECK_EG_MATCH" => {
                self.pop_exp(sim); // match type
                let group = self.pop_exp(sim);
                let rest = self.fresh();
                stmts.push(Statement::new(
                    StatementKind::assign(rest.clone(), [group.clone()]),
                    si,
                ));
                sim.push(Slot::val(Exp::variable(rest)));
                let matched = self.fresh();
                stmts.push(Statement::new(
                    StatementKind::assign(matched.clone(), [group]),
                    si,
                ));
                sim.push(Slot::val(Exp::variable(matched)));
            }
            // `CLEANUP_THROW` (3.12+) cleans up a generator/coroutine `throw`:
            // pops (sub_iter, last_sent, exc) and pushes (None, value). Keep the
            // stack aligned and derive the resumed value from the exception.
            "CLEANUP_THROW" => {
                let exc = self.pop_exp(sim);
                self.pop_exp(sim); // last_sent
                self.pop_exp(sim); // sub_iter
                let val = self.as_variable(stmts, exc, si);
                sim.push(Slot::val(Exp::new_bytes(Vec::new()))); // None
                sim.push(Slot::val(Exp::variable(val))); // value
            }

            // --- Subscript delete ---
            // `del container[key]`: pop the key (TOS) and container (TOS1).
            "DELETE_SUBSCR" => {
                self.pop_exp(sim); // key
                self.pop_exp(sim); // container
            }

            // --- super() attribute (3.12+) ---
            // Stack (top-down) is `self` (TOS), the class (TOS1), the global `super`
            // (TOS2); the op pops all three and pushes the attribute loaded from
            // `self`. The low oparg bit selects the method form, which additionally
            // pushes self (for the following `CALL`), mirroring `LOAD_METHOD`.
            // (Popping `self` first is essential: reading the attribute off the
            // `super` global instead severs taint through every `super().attr`.)
            "LOAD_SUPER_ATTR" => {
                let obj = self.pop_exp(sim); // self (TOS)
                self.pop_exp(sim); // class (TOS1)
                self.pop_exp(sim); // global super (TOS2)
                let name = self.name_operand(co, insn);
                let obj_var = self.as_variable(stmts, obj, si);
                let loaded = self.load_attr(stmts, obj_var.clone(), &name, si);
                if insn.arg.unwrap_or(0) & 1 != 0 {
                    sim.push(Slot::method_self(Exp::variable(obj_var)));
                }
                sim.push(Slot::named(Exp::variable(loaded), Some(name)));
            }

            // --- Intrinsics ---
            // `CALL_INTRINSIC_1` is a unary intrinsic (import-star, typevar,
            // list-to-tuple, unary +/-, …); `CALL_INTRINSIC_2` a binary one. Model
            // each as data-flow through a temp so taint passes through. Before 3.12
            // some were opcodes of their own: `ASYNC_GEN_WRAP` (3.11), `LIST_TO_TUPLE`
            // (<=3.11, the `*args` of `f(*args, x)`) and `PREP_RERAISE_STAR` (3.11,
            // the exception an `except*` re-raises, from the original group and the
            // list of exceptions left unhandled or raised by its handlers).
            "CALL_INTRINSIC_1" | "ASYNC_GEN_WRAP" | "LIST_TO_TUPLE" => {
                let a = self.pop_exp(sim);
                let tmp = self.fresh();
                stmts.push(Statement::new(StatementKind::assign(tmp.clone(), [a]), si));
                sim.push(Slot::val(Exp::variable(tmp)));
            }
            "CALL_INTRINSIC_2" | "PREP_RERAISE_STAR" => {
                let b = self.pop_exp(sim);
                let a = self.pop_exp(sim);
                let tmp = self.fresh();
                stmts.push(Statement::new(
                    StatementKind::assign(tmp.clone(), [a, b]),
                    si,
                ));
                sim.push(Slot::val(Exp::variable(tmp)));
            }

            // --- Async / generators ---
            // `GET_AWAITABLE` replaces TOS with its awaitable; the awaited result
            // flows through, so preserve the value.
            "GET_AWAITABLE" => {
                let a = self.pop_exp(sim);
                let v = self.as_variable(stmts, a, si);
                sim.push(Slot::val(Exp::variable(v)));
            }
            // `GET_ANEXT` (`async for`): peek the async iterator (it stays on the
            // stack for the next iteration) and push the awaitable of its next
            // item. Model that awaitable as the iterator's `.item` element -- the
            // same element modeling `FOR_ITER` uses -- so taint flows from the
            // async iterable into the loop variable once the item is awaited.
            "GET_ANEXT" => {
                let aiter = sim.peek_exp(&mut || self.fresh());
                let ivar = self.as_variable(stmts, aiter, si);
                let elt = self.load_attr(stmts, ivar, ITEM_FIELD, si);
                sim.push(Slot::val(Exp::variable(elt)));
            }
            // `END_SEND` (3.12+) and `YIELD_FROM` (<=3.10): `receiver, value ->
            // value`. The kept value is what driving the awaitable/generator
            // produced (`await coro()`, `async for` items, `yield from`), so it
            // carries the receiver's taint. Derive it from both operands rather
            // than dropping the receiver outright, which would sever taint flowing
            // out of the awaited object.
            "END_SEND" | "YIELD_FROM" => {
                let value = self.pop_exp(sim);
                let receiver = self.pop_exp(sim);
                let tmp = self.fresh();
                stmts.push(Statement::new(
                    StatementKind::assign(tmp.clone(), [value, receiver]),
                    si,
                ));
                sim.push(Slot::val(Exp::variable(tmp)));
            }

            // --- Slice construction ---
            // `BUILD_SLICE` pops `arg` bounds (2 or 3) and pushes the slice object.
            // A slice holds index bounds, not element data, so a fresh value suffices.
            "BUILD_SLICE" => {
                let n = insn.arg.unwrap_or(2) as usize;
                self.pop_n(sim, n);
                sim.push(Slot::val(Exp::variable(self.fresh())));
            }
            // `UNPACK_EX` (`a, *b, c = seq`): pop the sequence and push
            // (before + 1 + after) targets, each modeled as an element (`.item`).
            "UNPACK_EX" => {
                let arg = insn.arg.unwrap_or(0) as usize;
                let count = (arg & 0xFF) + 1 + (arg >> 8);
                let seq = self.pop_exp(sim);
                let svar = self.as_variable(stmts, seq, si);
                for _ in 0..count {
                    let elt = self.load_attr(stmts, svar.clone(), ITEM_FIELD, si);
                    sim.push(Slot::val(Exp::variable(elt)));
                }
            }

            // --- Class-body / comprehension locals (3.12+) ---
            // `LOAD_LOCALS` pushes the mapping of local names (used before
            // `LOAD_FROM_DICT_OR_DEREF` in class bodies and comprehensions).
            "LOAD_LOCALS" => {
                sim.push(Slot::val(Exp::variable(self.fresh())));
            }
            // `LOAD_FROM_DICT_OR_DEREF` pops that mapping and pushes the cell/free
            // variable's value (the name resolves like a `*_DEREF` operand).
            "LOAD_FROM_DICT_OR_DEREF" => {
                self.pop_exp(sim); // the locals mapping
                let name = self.deref_name(co, insn);
                let v = self.load_cell(stmts, &name, si);
                sim.push(Slot::val(Exp::variable(v)));
            }
            // `LOAD_FROM_DICT_OR_GLOBALS` (3.12+) is the globals-scope sibling used
            // in class-body / type-parameter / lazy-annotation scopes: pop the
            // locals mapping and push the named value, resolved like a
            // `LOAD_GLOBAL`/`LOAD_NAME` operand (a fresh value carrying the name).
            "LOAD_FROM_DICT_OR_GLOBALS" => {
                self.pop_exp(sim); // the locals mapping
                let name = self.name_operand(co, insn);
                let v = self.load_global(stmts, &name, si);
                sim.push(Slot::named(Exp::variable(v), Some(name)));
            }

            // --- Structural pattern matching (`match` statements, 3.10+) ---
            // `MATCH_MAPPING`/`MATCH_SEQUENCE` push a bool testing the subject's
            // shape; `GET_LEN` pushes `len(subject)` for a sequence-length guard.
            // All three leave the subject in place (stack_effect +1, no pop), so a
            // following `MATCH_KEYS`/`UNPACK_SEQUENCE` still finds it beneath. Modeled
            // as a fresh pushed value — the boolean/length carries no taint of
            // interest, and (crucially) the subject is *not* consumed: popping it
            // would sever taint through every length-guarded sequence/mapping pattern.
            "MATCH_MAPPING" | "MATCH_SEQUENCE" | "GET_LEN" => {
                sim.push(Slot::val(Exp::variable(self.fresh())));
            }
            // `MATCH_KEYS`: TOS = keys tuple, TOS1 = subject (both remain). Pushes a
            // tuple of the values pulled from the subject by those keys (or None on
            // failure), so taint flows from the subject's elements. The subject is
            // TOS1 (`peek_at(2)`); TOS (`peek_at(1)`) is the keys tuple.
            "MATCH_KEYS" => {
                let tmp = self.new_container(stmts, si);
                if let Some(subject) = sim.peek_at(2) {
                    let svar = self.as_variable(stmts, subject.exp.clone(), si);
                    let elt = self.load_attr(stmts, svar, ITEM_FIELD, si);
                    self.store_attr(stmts, tmp.clone(), ITEM_FIELD, Exp::variable(elt), si);
                }
                sim.push(Slot::val(Exp::variable(tmp)));
                self.push_match_success_flag(sim);
            }
            // `MATCH_CLASS`: TOS = names tuple, TOS1 = class, TOS2 = subject. Pops all
            // three and pushes a tuple of the matched attribute values (taint flows
            // from the subject) or None. A following `UNPACK_SEQUENCE` binds those
            // values positionally into the capture targets, all reading the pushed
            // tuple's `.item`, so store every matched value there.
            //
            // Keyword sub-patterns (`case C(x=t)`) name the attributes to read: the
            // names tuple carries them, so pull `subject.<name>` for each — that is
            // where a real object's attribute taint lives (`self.x = ...` stores to
            // field `x`, not the generic element field). Positional sub-patterns
            // (`case C(t)`) resolve through `__match_args__`, which is not available
            // here, so they fall back to the generic element field `.item` (as does
            // the whole opcode when no names parse).
            "MATCH_CLASS" => {
                let names_exp = self.pop_exp(sim); // names tuple (a const repr)
                self.pop_exp(sim); // class
                let subject = self.pop_exp(sim);
                let svar = self.as_variable(stmts, subject, si);
                let tmp = self.new_container(stmts, si);
                let names = parse_str_tuple(&names_exp);
                for name in &names {
                    let attr = self.load_attr(stmts, svar.clone(), name, si);
                    self.store_attr(stmts, tmp.clone(), ITEM_FIELD, Exp::variable(attr), si);
                }
                // Positional captures (`arg` of them) and the no-names case read the
                // generic element field.
                if names.is_empty() || insn.arg.unwrap_or(0) > 0 {
                    let elt = self.load_attr(stmts, svar, ITEM_FIELD, si);
                    self.store_attr(stmts, tmp.clone(), ITEM_FIELD, Exp::variable(elt), si);
                }
                sim.push(Slot::val(Exp::variable(tmp)));
                self.push_match_success_flag(sim);
            }

            // --- Formatting ---
            // `FORMAT_WITH_SPEC` (3.13+), and `FORMAT_VALUE` with its spec flag
            // 0x04 (<=3.12), pop the format spec and the value, pushing the
            // formatted result; the value's taint passes through. Without a spec,
            // `FORMAT_SIMPLE` and `FORMAT_VALUE` are unary ops.
            "FORMAT_WITH_SPEC" | "FORMAT_VALUE"
                if op == "FORMAT_WITH_SPEC" || insn.arg.unwrap_or(0) & 0x04 != 0 =>
            {
                self.pop_exp(sim); // format spec
                let value = self.pop_exp(sim);
                let tmp = self.fresh();
                stmts.push(Statement::new(
                    StatementKind::assign(tmp.clone(), [value]),
                    si,
                ));
                sim.push(Slot::val(Exp::variable(tmp)));
            }

            // --- Jumps ---
            "JUMP_FORWARD" | "JUMP_BACKWARD" | "JUMP_ABSOLUTE" | "JUMP_BACKWARD_NO_INTERRUPT" => {
                if is_last {
                    return Ok(Some(goto_from(&insn.jump_targets, false)));
                }
            }
            // <=3.10 exception-type test: compares the raised exception against the
            // handler's type, popping both, and branches to the next handler on a
            // mismatch (falling through into this handler's body on a match).
            "JUMP_IF_NOT_EXC_MATCH" => {
                self.pop_exp(sim);
                self.pop_exp(sim);
                if is_last {
                    return Ok(Some(goto_from(&insn.jump_targets, true)));
                }
            }

            // `SEND` branches once the awaitable is done. On 3.12+ the target is an
            // `END_SEND` and `receiver, value` are still on the stack. 3.11 has no
            // `END_SEND`: the jump leaves only the result, so seed the target with
            // the receiver alone, standing for the result as it does in `END_SEND`.
            "SEND" => {
                let at_end_send = |t: &i64| {
                    co.instructions
                        .iter()
                        .any(|i| i.offset == *t && i.opname == "END_SEND")
                };
                if !insn.jump_targets.iter().all(at_end_send) {
                    let mut done_stack = sim.snapshot();
                    done_stack.pop(); // the value sent in
                    for t in &insn.jump_targets {
                        if let Some(&b) = block_of_offset.get(t) {
                            self.block_entry_overrides.insert(b, done_stack.clone());
                        }
                    }
                }
                if is_last {
                    return Ok(Some(goto_from(&insn.jump_targets, true)));
                }
            }

            // --- Conditional jumps (fall through + branch) ---
            _ if is_conditional_jump(op) => {
                // These pop a condition value (POP_JUMP_IF_*) or peek (JUMP_IF_*_OR_POP).
                if op.starts_with("POP_JUMP") {
                    self.pop_exp(sim);
                }
                if is_last {
                    return Ok(Some(goto_from(&insn.jump_targets, true)));
                }
            }

            // --- Everything else ---
            _ => {
                self.lower_generic(op, insn, sim, stmts, si);
            }
        }
        Ok(None)
    }

    /// A generic fallback for arithmetic / comparison / unary ops and unknowns.
    /// Recognized binary/unary shapes pop the right number of operands and push a
    /// derived temporary (so taint flows through); truly unknown opcodes are left
    /// as no-ops and counted for the import's notifications.
    fn lower_generic(
        &mut self,
        op: &str,
        insn: &Instruction,
        sim: &mut StackSim,
        stmts: &mut Vec<Statement>,
        si: SourceInfo,
    ) {
        if is_binary_op(op) {
            let b = self.pop_exp(sim);
            let a = self.pop_exp(sim);
            let tmp = self.fresh();
            stmts.push(Statement::new(
                StatementKind::assign(tmp.clone(), [a, b]),
                si,
            ));
            sim.push(Slot::val(Exp::variable(tmp)));
        } else if is_unary_op(op) {
            let a = self.pop_exp(sim);
            let tmp = self.fresh();
            stmts.push(Statement::new(StatementKind::assign(tmp.clone(), [a]), si));
            sim.push(Slot::val(Exp::variable(tmp)));
        } else {
            log::debug!(
                "python frontend: unhandled opcode {op} (arg {:?}); treating as no-op",
                insn.arg
            );
            *self.unhandled_opcodes.entry(op.to_string()).or_default() += 1;
        }
    }

    /// Lower a call: pop `argc` args plus the callable and (3.11+) a self/NULL
    /// slot, resolve the callee, and push a result temporary.
    fn lower_call(
        &mut self,
        op: &str,
        argc: usize,
        sim: &mut StackSim,
        stmts: &mut Vec<Statement>,
        si: SourceInfo,
    ) {
        // Stack shape by version: 3.11+ `CALL` has [callable, self_or_null, args];
        // older `CALL_FUNCTION` has no self/null slot. `CALL_KW` (3.13+) and
        // `CALL_FUNCTION_KW` (<=3.10) also have the keyword-names tuple on top,
        // which `argc` does not count; it carries no data, but says how many of the
        // arguments, the last ones, are keyword arguments (3.12 says it in `KW_NAMES`).
        let kw_names = std::mem::take(&mut self.kw_names);
        let kw_names = if matches!(op, "CALL_KW" | "CALL_FUNCTION_KW") {
            parse_str_tuple(&self.pop_slot(sim).exp).len()
        } else {
            kw_names
        };
        let extra_below = match op {
            "CALL" | "CALL_METHOD" | "CALL_KW" => 2,
            _ => 1, // CALL_FUNCTION, CALL_FUNCTION_KW (<=3.10)
        };
        let total = argc + extra_below;
        // Pop everything the call consumes, deepest-first once reversed.
        let mut popped = self.pop_n_slots(sim, total);
        popped.reverse();

        // The callee is the deepest slot unless that is a NULL or a method's self;
        // then it is the next one. A deepest slot that is neither is the callable, and
        // the slot above it is its first argument: a decorator is called with the
        // function this way (`@app.route("/x")` calls the route's result, not the
        // function). An unnamed callee is called indirectly, through the function
        // pointer it holds. NULL slots are dropped; the remaining non-null slots
        // are the arguments.
        let callee_pos = match popped.first() {
            Some(s) if !s.is_null && !s.is_self => Some(0),
            _ => popped.get(1).filter(|s| !s.is_null).map(|_| 1),
        };
        let callee = callee_pos.map(|p| popped[p].clone());
        let mut args: ctadl_ir::ThinVec<Exp> = ctadl_ir::ThinVec::new();
        for (i, slot) in popped.iter().enumerate() {
            if Some(i) == callee_pos || slot.is_null {
                continue;
            }
            args.push(slot.exp.clone());
        }

        // A method call carries a non-NULL receiver in the slot just below the
        // callee (a plain function call has a NULL there instead), already among
        // `args`. A call through a plain attribute load instead carries the object
        // the load read, which `args` lacks.
        let method_receiver = callee_pos
            .filter(|&p| p >= 1 && !popped[p - 1].is_null)
            .map(|p| popped[p - 1].exp.clone());
        let attr_receiver = match method_receiver {
            Some(_) => None,
            None => callee.as_ref().and_then(|c| c.receiver.clone()),
        };
        let has_receiver = method_receiver.is_some() || attr_receiver.is_some();

        // For the common container-mutating methods we model the element flow into
        // the receiver's `.item` field, which is how the value later comes back out
        // via subscript/iteration. The call itself is still emitted below so any
        // interprocedural summary (user-defined methods) also applies.
        if let (Some(cpos), Some(name), Some(receiver)) = (
            callee_pos,
            callee.as_ref().and_then(|c| c.name.clone()),
            method_receiver.or_else(|| attr_receiver.clone()),
        ) {
            // The actual arguments in push order (receiver and callee excluded).
            let call_args: Vec<Exp> = popped[cpos + 1..]
                .iter()
                .filter(|s| !s.is_null)
                .map(|s| s.exp.clone())
                .collect();
            self.model_container_method(&name, receiver, &call_args, stmts, si);
        }

        let origin = self.call_origin(callee.as_ref(), callee_pos, &popped, kw_names);

        // `@staticmethod` lowers to this call on the function it decorates.
        if callee.as_ref().and_then(|c| c.name.as_deref()) == Some("staticmethod")
            && let [Exp::ObjectRef(CallObject::FunctionPtr(f))] = args.as_slice()
        {
            self.static_methods.insert(f.to_string());
        }

        // Instantiating a class: a call whose callee names a class (its body
        // function) is lowered as `instance = new; __init__(instance, args...)`,
        // and the call's result is the instance (so `self.x = ...` in `__init__`
        // is visible on the constructed object). The class body itself only
        // installs methods, so running it is unnecessary for data flow.
        if let Some(name) = callee.as_ref().and_then(|c| c.name.clone())
            && let Some(init) = self.class_init.get(&name).cloned()
        {
            let instance = self.new_container(stmts, si);
            let mut init_args: ctadl_ir::ThinVec<Exp> =
                ctadl_ir::thin_vec![Exp::variable(instance.clone())];
            init_args.extend(args.iter().cloned());
            let style = CallStyle::DirectCall {
                call_edges: CallEdges::Explicit(ctadl_ir::thin_vec![init]),
            };
            let ret = self.fresh();
            stmts.push(Statement::new(
                StatementKind::CallAssign {
                    style,
                    rets: ctadl_ir::thin_vec![ret],
                    args: init_args,
                },
                si,
            ));
            sim.push(Slot {
                origin,
                ..Slot::val(Exp::variable(instance))
            });
            return;
        }
        if let Some(receiver) = attr_receiver {
            args.insert(0, receiver);
        }

        self.stopped = callee.as_ref().is_some_and(|c| c.stops);
        let call_receiver = match callee.as_ref().map(|c| (&c.name, &c.origin)) {
            Some((Some(name), Origin::Attr(receiver, attr))) if name == attr => {
                Some((name.clone(), (**receiver).clone()))
            }
            _ => None,
        };
        let plain_call = match callee.as_ref().map(|c| (&c.name, &c.origin)) {
            Some((Some(name), origin @ Origin::Name { name: bound, .. }))
                if name == bound && !has_receiver =>
            {
                Some(origin.clone())
            }
            _ => None,
        };
        let style = match callee {
            Some(slot) => self.call_style_for(slot),
            None => CallStyle::FuncPtrCall {
                callee: AccessPath::from(self.fresh()),
                signature: None,
            },
        };
        // Record the arg count against any direct-call name for external stubs.
        self.record_external_call(&style, args.len());

        let ret = self.fresh();
        let func = self.current_function.expect("lowering a function");
        if has_receiver {
            self.receiver_calls.insert((func, ret.clone()));
        }
        if let Some(callee) = &call_receiver {
            self.call_receivers
                .insert((func, ret.clone()), callee.clone());
        }
        if let Some(origin) = plain_call {
            self.plain_calls.insert((func, ret.clone()), origin);
        }
        stmts.push(Statement::new(
            StatementKind::CallAssign {
                style,
                rets: ctadl_ir::thin_vec![ret.clone()],
                args,
            },
            si,
        ));
        sim.push(Slot {
            origin,
            ..Slot::val(Exp::variable(ret))
        });
    }

    /// What a call returns, as an [`Origin`]. A call of `__build_class__` defines the class
    /// whose body it is given, with the bases after the class name (keyword arguments, such as
    /// `metaclass=`, come last and are not bases), and returns that class. A call whose only
    /// argument is a class is a class decorator, assumed to return the class.
    fn call_origin(
        &mut self,
        callee: Option<&Slot>,
        callee_pos: Option<usize>,
        popped: &[Slot],
        kw_names: usize,
    ) -> Origin {
        let Some((callee, pos)) = callee.zip(callee_pos) else {
            return Origin::Unknown;
        };
        let args: Vec<&Slot> = popped[pos + 1..].iter().filter(|s| !s.is_null).collect();
        if callee.name.as_deref() == Some("__build_class__")
            && let Some(Exp::ObjectRef(CallObject::FunctionPtr(body))) =
                args.first().map(|s| &s.exp)
        {
            let bases = args[..args.len() - kw_names.min(args.len())]
                .iter()
                .skip(2)
                .map(|s| s.origin.clone())
                .collect();
            let module = self.module_prefix.clone();
            self.classes.define_class(body, &module, bases);
            return Origin::Class(body.to_string());
        }
        match args.as_slice() {
            [arg] if matches!(arg.origin, Origin::Class(_)) => arg.origin.clone(),
            _ => callee.origin.call(),
        }
    }

    /// Lower `CALL_FUNCTION_EX` (a call with splatted `*args` / `**kwargs`).
    ///
    /// The stack, top-down, is `[kwargs?, args_iterable, callable, self_or_NULL]`,
    /// with no `self_or_NULL` before 3.11.
    /// Since a splatted value's binding to a specific positional/keyword parameter
    /// is not recoverable here, we collapse the args iterable, the kwargs mapping,
    /// and each one's element (`.item`) into a single aggregate and route it into
    /// the callee's first parameter — imprecise, but it preserves reachability.
    fn lower_call_ex(
        &mut self,
        insn: &Instruction,
        sim: &mut StackSim,
        stmts: &mut Vec<Statement>,
        si: SourceInfo,
    ) {
        // Whether a kwargs slot sits on top of the args iterable.
        //   <=3.13: `CALL_FUNCTION_EX` carries a flags oparg; bit 0 marks the slot.
        //   3.14: the oparg is gone and the slot is *always* present — a dict, or a
        //   NULL (pushed via `PUSH_NULL`) when the call has no keyword splat.
        let has_kwargs = match insn.arg {
            None => true,
            Some(a) => a & 1 == 1,
        };
        // The mapping may be a NULL placeholder (3.14 no-kwargs); pop it either way,
        // but only treat a real value as a taint contributor.
        let kwargs = if has_kwargs {
            let slot = self.pop_slot(sim);
            (!slot.is_null).then_some(slot.exp)
        } else {
            None
        };
        let args_iter = self.pop_exp(sim);
        let callee = self.pop_slot(sim);
        if !self.pre_3_11 {
            self.pop_slot(sim); // self_or_NULL
        }

        let mut contributors: Vec<Exp> = vec![args_iter.clone()];
        let ai = self.as_variable(stmts, args_iter, si);
        let ai_item = self.load_attr(stmts, ai, ITEM_FIELD, si);
        contributors.push(Exp::variable(ai_item));
        if let Some(kw) = kwargs {
            contributors.push(kw.clone());
            let kv = self.as_variable(stmts, kw, si);
            let kv_item = self.load_attr(stmts, kv, ITEM_FIELD, si);
            contributors.push(Exp::variable(kv_item));
        }
        let merged = self.fresh();
        stmts.push(Statement::new(
            StatementKind::assign(merged.clone(), contributors.clone()),
            si,
        ));
        // Also expose the aggregate's taint via `.item` so a callee that subscripts
        // its collected `*args` recovers it.
        for c in contributors {
            self.store_attr(stmts, merged.clone(), ITEM_FIELD, c, si);
        }

        let style = self.call_style_for(callee);
        self.record_external_call(&style, 1);
        let ret = self.fresh();
        stmts.push(Statement::new(
            StatementKind::CallAssign {
                style,
                rets: ctadl_ir::thin_vec![ret.clone()],
                args: ctadl_ir::thin_vec![Exp::variable(merged)],
            },
            si,
        ));
        sim.push(Slot::val(Exp::variable(ret)));
    }

    /// Record a direct call's argument count so a bodyless external stub with
    /// enough parameters is synthesized for a called-but-undefined name.
    fn record_external_call(&mut self, style: &CallStyle, argc: usize) {
        if let CallStyle::DirectCall {
            call_edges: CallEdges::Explicit(edges),
        } = style
            && let Some(name) = edges.first()
        {
            let entry = self.external_calls.entry(name.to_string()).or_insert(0);
            *entry = (*entry).max(argc);
        }
    }

    /// Model a call to a well-known container-mutating method by routing the added
    /// element(s) into the receiver's shared `.item` field, so a later
    /// subscript/iteration recovers the taint. Unknown method names are ignored
    /// here (the ordinary call is still emitted by the caller).
    fn model_container_method(
        &mut self,
        name: &str,
        receiver: Exp,
        args: &[Exp],
        stmts: &mut Vec<Statement>,
        si: SourceInfo,
    ) {
        let rvar = self.as_variable(stmts, receiver, si);
        match name {
            // Single value appended/added: `list.append`, `set.add`,
            // `deque.appendleft`, `set.discard`.
            "append" | "add" | "appendleft" | "discard" => {
                if let Some(v) = args.first() {
                    self.store_attr(stmts, rvar, ITEM_FIELD, v.clone(), si);
                }
            }
            // `list.insert(i, value)`: the value is the last argument.
            "insert" => {
                if let Some(v) = args.last() {
                    self.store_attr(stmts, rvar, ITEM_FIELD, v.clone(), si);
                }
            }
            // Bulk merge from another container: pull the source's elements
            // (`other.item`) into the receiver's `.item`.
            "extend" | "extendleft" | "update" => {
                if let Some(other) = args.first() {
                    let ovar = self.as_variable(stmts, other.clone(), si);
                    let elt = self.load_attr(stmts, ovar, ITEM_FIELD, si);
                    self.store_attr(stmts, rvar, ITEM_FIELD, Exp::variable(elt), si);
                }
            }
            _ => {}
        }
    }

    /// The call style for a resolved callee slot: an indirect call through the
    /// value of a global in [`Lowering::func_ptr_globals`], else a direct call to a
    /// named target, else an indirect call through the callee value.
    fn call_style_for(&mut self, callee: Slot) -> CallStyle {
        if callee.call_by_value
            && let Exp::Path(v) = callee.exp
        {
            CallStyle::FuncPtrCall {
                callee: v,
                signature: None,
            }
        } else if let Some(name) = &callee.name {
            CallStyle::DirectCall {
                call_edges: CallEdges::Explicit(ctadl_ir::thin_vec![name.clone()]),
            }
        } else if let Exp::Path(v) = callee.exp {
            CallStyle::FuncPtrCall {
                callee: v,
                signature: None,
            }
        } else {
            CallStyle::FuncPtrCall {
                callee: AccessPath::from(self.local("<callee>")),
                signature: None,
            }
        }
    }

    /// Create a bodyless (external) function for every called-but-undefined name,
    /// so JSON models' `find: methods` can match callees like `source` / `sink`.
    fn create_external_stubs(&mut self) {
        let calls: Vec<(String, usize)> = self
            .external_calls
            .iter()
            .filter(|(name, _)| !self.defined_names.contains(name.as_str()))
            .map(|(n, c)| (n.clone(), *c))
            .collect();
        for (name, argc) in calls {
            if !self.name_taken(&name) {
                self.create_external_stub(name, argc);
            }
        }
    }

    /// A bodyless external function `name` taking `argc` arguments.
    fn create_external_stub(&mut self, name: String, argc: usize) {
        let idx = self.program.new_function();
        self.program[idx].set_name(name.clone());
        self.program[idx].set_return_type(ReturnType { arity: 1 });
        for _ in 0..argc {
            self.program[idx]
                .params
                .parameters
                .push(ParameterType::SharedFields);
        }
        // External stubs stay bare (their edges are never in `simple_index`, so
        // they resolve to themselves): record a class-less VMT row whose simple
        // name, signature, and fq are all the bare name, so `name:"source"`
        // still matches.
        self.vmt_rows
            .push((None, name.clone(), name.clone(), name.clone()));
        if argc >= 1 {
            self.emit_external_stub_body(idx, argc);
        }
    }

    /// Give an external stub a conservative taint summary: its return value
    /// carries every argument, so an unknown callee is assumed to derive its
    /// result from its inputs. The result also exposes the arguments as its
    /// elements (`.item`, for container-like builtins) and as its `.args` tuple
    /// (for exception constructors, so `except E as e: e.args[0]` recovers them).
    fn emit_external_stub_body(&mut self, idx: FunctionIdx, argc: usize) {
        self.current_function = Some(idx);
        let si = self.zero_source_info();
        let params: Vec<Exp> = (0..argc)
            .map(|i| Exp::variable(VariableRef::new_parameter(ParameterIdx::new(i))))
            .collect();
        let mut stmts: Vec<Statement> = Vec::new();

        let ret = self.fresh();
        // ret aliases the arguments (identity / transfer-style callees).
        stmts.push(Statement::new(
            StatementKind::assign(ret.clone(), params.clone()),
            si,
        ));
        // ret.item := each argument (container-returning callees).
        for p in &params {
            self.store_attr(&mut stmts, ret.clone(), ITEM_FIELD, p.clone(), si);
        }
        // ret.args := (args...) with each argument an element (exceptions).
        let argtuple = self.new_container(&mut stmts, si);
        for p in &params {
            self.store_attr(&mut stmts, argtuple.clone(), ITEM_FIELD, p.clone(), si);
        }
        self.store_attr(
            &mut stmts,
            ret.clone(),
            ARGS_FIELD,
            Exp::variable(argtuple),
            si,
        );

        let block_idx = self.program[idx].blocks.new_block();
        let block = &mut self.program[idx].blocks.blocks_mut()[block_idx];
        for s in stmts {
            block.push_back(s);
        }
        block.terminator = Some(Terminator::new_kind(TerminatorKind::Return {
            args: smallvec![Exp::variable(ret)],
        }));
    }

    // --- Value helpers ----------------------------------------------------

    /// A variable reference for local slot `idx`: a parameter if `idx < nparams`,
    /// else a named local.
    fn local_ref(&mut self, co: &CodeObject, nparams: usize, idx: usize) -> VariableRef {
        if idx < nparams {
            VariableRef::new_parameter(ParameterIdx::new(idx))
        } else {
            let name = co
                .varnames
                .get(idx)
                .cloned()
                .unwrap_or_else(|| format!("v{idx}"));
            self.local(name)
        }
    }

    /// The symbolic name operand (`co_names[arg]`), falling back to `argval`.
    fn name_operand(&self, co: &CodeObject, insn: &Instruction) -> String {
        if let ConstEntry::Str(s) = &insn.argval {
            return s.clone();
        }
        insn.arg
            .and_then(|a| co.names.get(a as usize))
            .cloned()
            .unwrap_or_else(|| "<name>".to_string())
    }

    /// Materialize a `LOAD_CONST` operand as an expression (used by `RETURN_CONST`).
    fn const_exp(&self, co: &CodeObject, insn: &Instruction) -> Exp {
        self.const_slot(co, insn).0
    }

    /// A `LOAD_CONST` slot: an expression plus (for a code constant) the target
    /// function name so a following call resolves to it.
    fn const_slot(&self, co: &CodeObject, insn: &Instruction) -> (Exp, Option<String>) {
        // Prefer the const table (arg index) but fall back to argval. 3.14's
        // `LOAD_SMALL_INT` has no const: its arg is the value itself.
        let entry = insn
            .arg
            .filter(|_| insn.opname != "LOAD_SMALL_INT")
            .and_then(|a| co.consts.get(a as usize))
            .unwrap_or(&insn.argval);
        self.entry_to_slot(entry)
    }

    fn entry_to_slot(&self, entry: &ConstEntry) -> (Exp, Option<String>) {
        match entry {
            ConstEntry::None => (Exp::new_bytes(Vec::new()), None),
            ConstEntry::Bool(b) => (Exp::new_bytes(vec![*b as u8]), None),
            ConstEntry::Int(i) => (Exp::new_bytes(i.to_be_bytes().to_vec()), None),
            ConstEntry::Float(s) | ConstEntry::Other(s) => (Exp::new_str(s), None),
            ConstEntry::Str(s) => (Exp::new_str(s), None),
            ConstEntry::Bytes(s) => (Exp::new_bytes(s.bytes().collect()), None),
            ConstEntry::Code(id) => {
                let name = self.func_names.get(id).cloned();
                match &name {
                    Some(n) => (
                        Exp::ObjectRef(ctadl_ir::CallObject::FunctionPtr(n.as_str().into())),
                        name,
                    ),
                    None => (Exp::new_bytes(Vec::new()), None),
                }
            }
        }
    }

    /// Pop the top of the stack as an expression (fresh temp on underflow).
    fn pop_exp(&mut self, sim: &mut StackSim) -> Exp {
        let mut counter = self.counter;
        let slot = sim.pop(&mut || {
            let v = self.local(format!("temp_{counter}"));
            counter += 1;
            v
        });
        self.counter = counter;
        slot.exp
    }

    fn pop_n(&mut self, sim: &mut StackSim, n: usize) -> Vec<Exp> {
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.pop_exp(sim));
        }
        out.reverse();
        out
    }

    /// Pop the top slot (name/null metadata preserved), fresh temp on underflow.
    fn pop_slot(&mut self, sim: &mut StackSim) -> Slot {
        let mut counter = self.counter;
        let slot = sim.pop(&mut || {
            let v = self.local(format!("temp_{counter}"));
            counter += 1;
            v
        });
        self.counter = counter;
        slot
    }

    fn pop_n_slots(&mut self, sim: &mut StackSim, n: usize) -> Vec<Slot> {
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let mut counter = self.counter;
            let slot = sim.pop(&mut || {
                let v = self.local(format!("temp_{counter}"));
                counter += 1;
                v
            });
            self.counter = counter;
            out.push(slot);
        }
        out
    }

    /// Push the success bool that 3.10's `MATCH_KEYS` and `MATCH_CLASS` leave
    /// above their result (3.11 dropped it). A no-op on 3.11+.
    fn push_match_success_flag(&mut self, sim: &mut StackSim) {
        if self.pre_3_11 {
            sim.push(Slot::val(Exp::variable(self.fresh())));
        }
    }

    /// A fresh, empty container temporary usable as a load/store base for its
    /// element (`.item`) field.
    fn new_container(&mut self, stmts: &mut Vec<Statement>, si: SourceInfo) -> VariableRef {
        let tmp = self.fresh();
        stmts.push(Statement::new(StatementKind::assign(tmp.clone(), []), si));
        tmp
    }

    /// `LOAD_FAST` pushes the local itself, not its value, so before a store to
    /// `local` copy it into a fresh temp and point every stack slot that reads it
    /// there. Otherwise `a, b = b, a` reads `a` after the first store overwrote it.
    fn snapshot_stacked_local(
        &mut self,
        sim: &mut StackSim,
        stmts: &mut Vec<Statement>,
        local: &VariableRef,
        si: SourceInfo,
    ) {
        let readers: Vec<&mut AccessPath> = sim
            .stack
            .iter_mut()
            .filter_map(|slot| match &mut slot.exp {
                Exp::Path(p) | Exp::Value(p) if p.base == *local => Some(p),
                _ => None,
            })
            .collect();
        if readers.is_empty() {
            return;
        }
        let tmp = self.fresh();
        stmts.push(Statement::new(
            StatementKind::assign(tmp.clone(), [Exp::variable(local.clone())]),
            si,
        ));
        for p in readers {
            p.base = tmp.clone();
        }
    }

    /// Ensure `exp` is a bare variable, materializing a copy if it is a
    /// constant/access-path (so it can be used as a load/store base).
    fn as_variable(&mut self, stmts: &mut Vec<Statement>, exp: Exp, si: SourceInfo) -> VariableRef {
        match exp {
            Exp::Path(p) if p.segments.is_empty() => p.base,
            other => {
                let tmp = self.fresh();
                stmts.push(Statement::new(
                    StatementKind::assign(tmp.clone(), [other]),
                    si,
                ));
                tmp
            }
        }
    }

    /// Record (or clear) whether local `idx` currently holds a function pointer,
    /// so a later `LOAD_FAST` + call through it becomes a direct call.
    fn track_func_ptr_local(&mut self, co: &CodeObject, idx: usize, slot: &Slot) {
        let Some(varname) = co.varnames.get(idx).cloned() else {
            return;
        };
        if let Exp::ObjectRef(ctadl_ir::CallObject::FunctionPtr(n)) = &slot.exp {
            self.func_ptr_locals.insert(varname, n.to_string());
        } else {
            self.func_ptr_locals.remove(&varname);
        }
    }

    /// The resolved name of a cell/free variable, taken from the instruction's
    /// `argval` (which `dis` fills in for `*_DEREF` and cell `*_FAST` ops).
    fn deref_name(&self, co: &CodeObject, insn: &Instruction) -> String {
        if let ConstEntry::Str(s) = &insn.argval {
            return s.clone();
        }
        insn.arg
            .and_then(|a| co.varnames.get(a as usize))
            .cloned()
            .unwrap_or_else(|| format!("cell{}", insn.arg.unwrap_or(0)))
    }

    /// Load a closure cell from the shared cell namespace.
    fn load_cell(&mut self, stmts: &mut Vec<Statement>, name: &str, si: SourceInfo) -> VariableRef {
        self.load_attr(
            stmts,
            VariableRef::global(self.globals),
            &format!("{CELL_PREFIX}{name}"),
            si,
        )
    }

    /// Store a closure cell into the shared cell namespace.
    fn store_cell(&mut self, stmts: &mut Vec<Statement>, name: &str, src: Exp, si: SourceInfo) {
        self.store_attr(
            stmts,
            VariableRef::global(self.globals),
            &format!("{CELL_PREFIX}{name}"),
            src,
            si,
        );
    }

    /// Load the global `name` of the module being lowered: the access path an
    /// import bound it to, if any, else the module's own field.
    fn load_global(
        &mut self,
        stmts: &mut Vec<Statement>,
        name: &str,
        si: SourceInfo,
    ) -> VariableRef {
        let path = match self.import_bindings.get(name) {
            Some(path) => path.clone(),
            None => {
                let mut global = self.module_path(&self.module_prefix);
                global.push(PathSegment::field(name));
                global
            }
        };
        let dest = self.fresh();
        stmts.push(Statement::new(
            StatementKind::assign(dest.clone(), [Exp::Path(path)]),
            si,
        ));
        dest
    }

    /// Store the global `name` of the module being lowered. Storing what an
    /// import read binds `name` to that import's access path, unless the module
    /// also binds `name` some other way, or to another import.
    fn store_global(&mut self, stmts: &mut Vec<Statement>, name: &str, src: Exp, si: SourceInfo) {
        if let Exp::Path(p) = &src
            && p.is_pathless()
            && let Some(read) = self.import_reads.get(&p.base)
            && !self.non_import_globals.contains(name)
        {
            match self.import_bindings.get(name) {
                Some(bound) if bound != read => {
                    self.import_bindings.remove(name);
                    self.non_import_globals.insert(name.to_string());
                }
                _ => {
                    self.import_bindings.insert(name.to_string(), read.clone());
                }
            }
        }
        let module = self.module_path(&self.module_prefix);
        self.store_attr(stmts, module, name, src, si);
    }

    /// `dest = path`, for a path an import reads.
    fn load_import(
        &mut self,
        stmts: &mut Vec<Statement>,
        path: AccessPath,
        si: SourceInfo,
    ) -> VariableRef {
        let dest = self.fresh();
        stmts.push(Statement::new(
            StatementKind::assign(dest.clone(), [Exp::Path(path.clone())]),
            si,
        ));
        self.import_reads.insert(dest.clone(), path);
        dest
    }

    /// `dest = base.field` (a symbolic field load).
    fn load_attr(
        &mut self,
        stmts: &mut Vec<Statement>,
        base: impl Into<AccessPath>,
        field: &str,
        si: SourceInfo,
    ) -> VariableRef {
        let dest = self.fresh();
        stmts.push(Statement::new(
            StatementKind::load(dest.clone(), base, PathSegment::field(field)),
            si,
        ));
        dest
    }

    /// `store base.field := src` (a symbolic field store).
    fn store_attr(
        &mut self,
        stmts: &mut Vec<Statement>,
        base: impl Into<AccessPath>,
        field: &str,
        src: Exp,
        si: SourceInfo,
    ) {
        stmts.push(Statement::new(
            StatementKind::store(base, PathSegment::field(field), src),
            si,
        ));
    }

    fn return_terminator(&mut self, exp: Exp) -> Terminator {
        // A generator hands its caller the result object accumulating every
        // `yield`, not the bytecode-level return value (which is `None` / the
        // `StopIteration` payload).
        let arg = if self.in_generator {
            Exp::variable(self.local(GEN_RESULT))
        } else {
            exp
        };
        Terminator::new_kind(TerminatorKind::Return {
            args: smallvec![arg],
        })
    }

    /// What local `idx` of the function being lowered was last assigned.
    fn local_origin(&self, idx: usize) -> Origin {
        self.local_origins.get(&idx).cloned().unwrap_or_default()
    }

    fn local(&mut self, name: impl AsRef<str>) -> VariableRef {
        let idx = self.program[self.current_function.expect("lowering a function")]
            .intern_local(name.as_ref());
        VariableRef::new_local_idx(idx)
    }

    fn fresh(&mut self) -> VariableRef {
        let n = self.counter;
        self.counter += 1;
        self.local(format!("temp_{n}"))
    }

    /// Source info for an instruction, mapping its position to a byte span in the
    /// source (so SARIF reports the right line). Falls back to a zero span.
    fn source_info_for(&mut self, insn: &Instruction) -> SourceInfo {
        // Prefer the full source span (3.11+, via PEP 657 `co_positions`). <=3.10
        // has no per-instruction column info, so fall back to `starts_line` at
        // column 0: without it every instruction collapses onto line 1, which both
        // misreports lines and merges otherwise-distinct code-flow steps (source and
        // sink landing on the same location), breaking the source->sink connection.
        // (line, column, has_real_column). <=3.10 supplies no column, so it is
        // synthesized below to keep same-line steps distinct.
        let line_col = match &insn.position {
            Some(p) if p.start_line >= 1 => {
                Some((p.start_line, p.start_column.max(0) as usize, true))
            }
            _ => insn
                .starts_line
                .filter(|&l| l >= 1)
                .map(|l| (l, 0usize, false)),
        };
        let (start, len) = match line_col {
            Some((line1, col, has_column)) => {
                let line = (line1 - 1) as usize;
                let base = self.line_starts.get(line).copied().unwrap_or(0);
                // Bytes remaining on this line, so a synthetic column never spills
                // onto the next line and misreports `startLine`.
                let line_len = self
                    .line_starts
                    .get(line + 1)
                    .copied()
                    .unwrap_or(self.source_len)
                    .saturating_sub(base);
                let col = if has_column {
                    col
                } else {
                    // Distinct per-instruction column within the line (see
                    // `line_column_cursor`), clamped to stay on the line.
                    let cursor = self.line_column_cursor.entry(line1).or_insert(0);
                    let c = (*cursor).min(line_len.saturating_sub(1));
                    *cursor += 1;
                    c
                };
                let start = (base + col).min(self.source_len.max(1).saturating_sub(1)) as u32;
                (start, 1u32)
            }
            None => (0, 1),
        };
        SourceInfo::new(self.source_info_builder.span_for(
            self.artifact_key.clone(),
            start,
            source_info::SpanLen::ByteLen(len),
        ))
    }

    /// A `SourceInfo` with no meaningful span, for synthesized statements that do
    /// not correspond to a source location (external-stub bodies).
    fn zero_source_info(&mut self) -> SourceInfo {
        SourceInfo::new(self.source_info_builder.span_for(
            self.artifact_key.clone(),
            0,
            source_info::SpanLen::ByteLen(1),
        ))
    }

    fn finish(mut self) -> Result<PythonImport, Error> {
        // Now every module is registered: rewrite the bare callee names stamped
        // onto call edges into the qualified ids the IR functions now carry.
        self.resolve_call_edges();
        let names = self
            .vmt_rows
            .iter()
            .map(|(cls, simple, sig, fq)| {
                let mut names =
                    FunctionNames::new(fq.as_str(), simple.as_str()).with_signature(sig.as_str());
                if let Some(cls) = cls {
                    names = names.with_parent(cls.as_str());
                }
                names
            })
            .collect();
        log::trace!("python IR program:\n{}", self.program);
        self.program
            .verify()
            .map_err(|e| Error::PythonConversion(format!("IR verification failed: {e}")))?;
        let mut notifications = Notifications::new();
        notifications.push_syntax_not_lowered(
            self.unhandled_opcodes
                .iter()
                .map(|(op, n)| (op.as_str(), *n)),
        );
        notifications.push_code_dropped("files", std::mem::take(&mut self.skipped_files));
        Ok(PythonImport {
            program_info: ProgramInfo {
                program: self.program,
                vmt: VirtualMethodTable {
                    names,
                    dispatch: self.classes.dispatch(&self.internal_modules),
                },
                source_info: self.source_info_builder.finish(),
            },
            notifications,
        })
    }

    /// Rewrite every direct call edge's bare callee name into the qualified IR
    /// id(s) that share that simple name (built in [`Lowering::register_code`]).
    /// A name absent from the index — a genuinely external callee (`source`,
    /// `sink`), or an already-qualified id (a funcptr / `__init__` edge) — is kept
    /// verbatim, so it still resolves to its external stub or exact function.
    /// Ambiguous bare names emit *all* candidates (sound over-approximation).
    /// A call through an attribute of a value of known origin goes where
    /// [`hierarchy::Dispatcher::targets`] says instead, which may be the library
    /// stub of a name the program also defines.
    /// A method call whose every callee is a static method or a module's function
    /// loses its receiver, since neither binds self.
    fn resolve_call_edges(&mut self) {
        use ctadl_ir::cir::call::{CallEdges, CallStyle};
        let mut ambiguous = 0usize;
        let dispatcher = self.classes.dispatcher(&self.internal_modules);
        let mut census: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        let dispatched: BTreeMap<&(FunctionIdx, VariableRef), Targets> = self
            .call_receivers
            .iter()
            .map(|(site, (method, receiver))| {
                (site, ("attribute", dispatcher.targets(receiver, method)))
            })
            .chain(
                self.plain_calls
                    .iter()
                    .map(|(site, callee)| (site, ("name", dispatcher.binding(callee)))),
            )
            .map(|(site, (through, targets))| {
                let kind = match targets {
                    Targets::Functions(_) | Targets::ModuleFunction(_) => "program",
                    Targets::Stub => "library",
                    Targets::ByName => "by name",
                };
                *census.entry((through, kind)).or_default() += 1;
                (site, targets)
            })
            .collect();
        log::debug!("python: calls through an attribute or a name, by target: {census:?}");
        let mut stubs: BTreeSet<String> = BTreeSet::new();
        for (func_idx, func) in self.program.functions.iter_enumerated_mut() {
            for block in func.blocks.blocks_mut().raw.iter_mut() {
                for stmt in block.statements.iter_mut() {
                    let StatementKind::CallAssign {
                        style:
                            CallStyle::DirectCall {
                                call_edges: CallEdges::Explicit(edges),
                            },
                        rets,
                        args,
                    } = &mut stmt.kind
                    else {
                        continue;
                    };
                    let mut resolved: ctadl_ir::ThinVec<String> = ctadl_ir::ThinVec::new();
                    let site = rets.first().map(|ret| (func_idx, ret.clone()));
                    let targets = site.as_ref().and_then(|site| dispatched.get(site));
                    match targets {
                        Some(Targets::Functions(funcs)) => resolved.extend(funcs.iter().cloned()),
                        Some(Targets::ModuleFunction(funcs)) => {
                            resolved.extend(funcs.iter().cloned())
                        }
                        Some(Targets::Stub) => {
                            stubs.extend(edges.iter().cloned());
                            resolved.extend(edges.iter().cloned());
                        }
                        Some(Targets::ByName) | None => {}
                    }
                    let by_name = resolved.is_empty();
                    for edge in edges.iter().filter(|_| by_name) {
                        match self.simple_index.get(edge) {
                            Some(fqs) => {
                                if fqs.len() > 1 {
                                    ambiguous += 1;
                                }
                                for fq in fqs {
                                    if !resolved.contains(fq) {
                                        resolved.push(fq.clone());
                                    }
                                }
                            }
                            // External / already-qualified: keep verbatim.
                            None => {
                                if !resolved.contains(edge) {
                                    resolved.push(edge.clone());
                                }
                            }
                        }
                    }
                    let binds_no_self = matches!(targets, Some(Targets::ModuleFunction(_)))
                        || !resolved.is_empty()
                            && resolved.iter().all(|fq| self.static_methods.contains(fq));
                    if binds_no_self
                        && site
                            .as_ref()
                            .is_some_and(|site| self.receiver_calls.contains(site))
                    {
                        args.remove(0);
                    }
                    *edges = resolved;
                }
            }
        }
        for name in stubs {
            if !self.name_taken(&name) {
                let argc = self.external_calls.get(&name).copied().unwrap_or(0);
                self.create_external_stub(name, argc);
            }
        }
        self.ambiguous_edges += ambiguous;
        if self.ambiguous_edges > 0 {
            log::debug!(
                "python: {} call edge(s) resolved to multiple same-named targets",
                self.ambiguous_edges
            );
        }
    }
}

/// The symbolic field used to model a container element (subscript, iteration,
/// append). All elements of a collection alias this single field — a
/// field-insensitive but sound model of collection contents.
const ITEM_FIELD: &str = "item";

/// `co_flags` bit for a `*args` collector parameter (`CO_VARARGS`).
const CO_VARARGS: i64 = 0x04;
/// `co_flags` bit for a `**kwargs` collector parameter (`CO_VARKEYWORDS`).
const CO_VARKEYWORDS: i64 = 0x08;
/// `co_flags` bit marking a generator function (`CO_GENERATOR`).
const CO_GENERATOR: i64 = 0x20;
/// `co_flags` bit marking an async generator (`async def` with `yield`,
/// `CO_ASYNC_GENERATOR`). It yields like a generator but does not set
/// `CO_GENERATOR`, so `<gen_result>` wiring must key on this bit too. (A plain
/// coroutine, `CO_COROUTINE` = 0x80, has no `yield` and is deliberately excluded:
/// its return is the real returned value, not a yielded sequence.)
const CO_ASYNC_GENERATOR: i64 = 0x200;

/// The synthetic local modeling a generator's produced sequence: each `yield`
/// stores into its `.item` field, and the generator's returns hand back this
/// object, so a caller iterating the generator recovers the yielded taint.
const GEN_RESULT: &str = "<gen_result>";

/// The synthetic per-function local carrying the in-flight exception, connecting
/// a `raise` (which stores into it) to a handler's `PUSH_EXC_INFO` (which loads
/// it) — the raise→catch edge is not present in `jump_targets`.
const EXC_LOCAL: &str = "<exc>";

/// The symbolic field modeling `BaseException.args` (the tuple of constructor
/// arguments), so `except E as e: e.args[0]` recovers a raised value.
const ARGS_FIELD: &str = "args";

/// Field-name prefix for a closure cell variable, kept in a shared namespace so a
/// value stored into a cell by the enclosing function is read back by the nested
/// function that closes over it.
const CELL_PREFIX: &str = "cell:";

/// A value on the simulated operand stack.
#[derive(Clone)]
struct Slot {
    exp: Exp,
    /// A symbolic name for a callable operand (global/attr/method/code), used to
    /// resolve a following `CALL` to a direct target.
    name: Option<String>,
    /// A `PUSH_NULL` / self-or-null placeholder.
    is_null: bool,
    /// A load of a name in [`Lowering::module_imports`].
    module: bool,
    /// For a plain attribute load, the object it was read from: the receiver of
    /// a call through it (see `LOAD_ATTR`).
    receiver: Option<Exp>,
    /// The self a method load pushes, which this simulation keeps below the method.
    is_self: bool,
    /// A load of a name in [`Lowering::func_ptr_globals`].
    call_by_value: bool,
    /// The elements of a `BUILD_TUPLE`, bottom first.
    elements: Option<Vec<Slot>>,
    /// A function that never returns, as [`stops_process`] says: a call through it ends its
    /// block with [`TerminatorKind::Unreachable`].
    stops: bool,
    /// Where the value came from, to resolve a class's bases and a method call's receiver.
    origin: Origin,
}

/// Whether attribute `name` of the loaded `obj` is `sys.exit` or `os._exit`, which never
/// return.
fn stops_process(obj: &Slot, name: &str) -> bool {
    obj.module
        && matches!(
            (obj.name.as_deref(), name),
            (Some("sys"), "exit") | (Some("os"), "_exit")
        )
}

impl Slot {
    fn val(exp: Exp) -> Self {
        Slot {
            exp,
            name: None,
            is_null: false,
            module: false,
            receiver: None,
            is_self: false,
            call_by_value: false,
            elements: None,
            stops: false,
            origin: Origin::Unknown,
        }
    }
    fn null() -> Self {
        Slot {
            exp: Exp::new_bytes(Vec::new()),
            name: None,
            is_null: true,
            module: false,
            receiver: None,
            is_self: false,
            call_by_value: false,
            elements: None,
            stops: false,
            origin: Origin::Unknown,
        }
    }
    fn named(exp: Exp, name: Option<String>) -> Self {
        Slot {
            exp,
            name,
            is_null: false,
            module: false,
            receiver: None,
            is_self: false,
            call_by_value: false,
            elements: None,
            stops: false,
            origin: Origin::Unknown,
        }
    }
    fn method_self(exp: Exp) -> Self {
        Slot {
            is_self: true,
            ..Slot::val(exp)
        }
    }
}

/// The simulated operand stack for one basic block.
struct StackSim {
    stack: Vec<Slot>,
}

impl StackSim {
    /// Start the simulation from a known entry stack (threaded from a predecessor
    /// block), or empty (`vec![]`) for the entry block.
    fn with_entry(stack: Vec<Slot>) -> Self {
        StackSim { stack }
    }

    /// A snapshot of the current stack, for threading to successor blocks.
    fn snapshot(&self) -> Vec<Slot> {
        self.stack.clone()
    }

    fn push(&mut self, slot: Slot) {
        self.stack.push(slot);
    }

    /// Pop, synthesizing a fresh-temp value on underflow (a value that came from a
    /// predecessor block's stack).
    fn pop(&mut self, fresh: &mut dyn FnMut() -> VariableRef) -> Slot {
        self.stack
            .pop()
            .unwrap_or_else(|| Slot::val(Exp::variable(fresh())))
    }

    /// Peek the top's expression without popping (fresh temp if empty).
    fn peek_exp(&mut self, fresh: &mut dyn FnMut() -> VariableRef) -> Exp {
        match self.stack.last() {
            Some(s) => s.exp.clone(),
            None => {
                let slot = Slot::val(Exp::variable(fresh()));
                let exp = slot.exp.clone();
                self.stack.push(slot);
                exp
            }
        }
    }

    /// The slot `i` positions from the top (1 = top).
    fn peek_at(&self, i: usize) -> Option<&Slot> {
        if i == 0 || i > self.stack.len() {
            return None;
        }
        self.stack.get(self.stack.len() - i)
    }

    /// Move the top down to the slot `n` positions from the top, lifting the
    /// slots above it by one (`ROT_N(n)`).
    fn rot(&mut self, n: usize) {
        let len = self.stack.len();
        if n >= 2 && n <= len {
            self.stack[len - n..].rotate_right(1);
        }
    }

    /// Swap the top with the slot `i` positions down (`SWAP(i)`).
    fn swap(&mut self, i: usize) {
        let len = self.stack.len();
        if i >= 1 && i <= len {
            self.stack.swap(len - 1, len - i);
        }
    }
}

// --- Free functions -------------------------------------------------------

/// Add to `out` the names `co` and the code nested in it store as module
/// globals other than by an import: by `STORE_GLOBAL`, or by `STORE_NAME` at
/// module scope. An import stores right after its `IMPORT_NAME` or
/// `IMPORT_FROM`, or, for `import a.b as c`, after swapping the module out from
/// under what the `IMPORT_FROM` read and popping it.
fn non_import_stores(co: &CodeObject, out: &mut BTreeSet<String>) {
    for (i, insn) in co.instructions.iter().enumerate() {
        let global =
            insn.opname == "STORE_GLOBAL" || (insn.opname == "STORE_NAME" && co.name == "<module>");
        let before = |n: usize| i.checked_sub(n).map(|j| co.instructions[j].opname.as_str());
        let import = matches!(before(1), Some("IMPORT_NAME" | "IMPORT_FROM"))
            || (before(1) == Some("POP_TOP")
                && matches!(before(2), Some("SWAP" | "ROT_TWO"))
                && before(3) == Some("IMPORT_FROM"));
        if global
            && !import
            && let ConstEntry::Str(name) = &insn.argval
        {
            out.insert(name.clone());
        }
    }
    for nested in &co.nested_code_objects {
        non_import_stores(nested, out);
    }
}

/// Derive a dotted module prefix from a file `path`, relative to the crawl
/// `root`. `.../plugins/banktransfer/views.py` under `.../` becomes
/// `plugins.banktransfer.views`; a bare `t.py` becomes `t`; an `__init__.py`
/// collapses to its package (the trailing `__init__` segment is dropped). This is
/// a best-effort filename derivation — no real module `__name__` is consulted.
fn module_prefix_from(path: &Path, root: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let comps: Vec<std::path::Component<'_>> = rel.components().collect();
    let mut segments: Vec<String> = Vec::new();
    for (i, comp) in comps.iter().enumerate() {
        let std::path::Component::Normal(os) = comp else {
            continue;
        };
        let s = os.to_string_lossy().to_string();
        if i + 1 == comps.len() {
            // Last component: strip the file extension.
            let stem = match s.rsplit_once('.') {
                Some((stem, _ext)) => stem.to_string(),
                None => s,
            };
            if !stem.is_empty() && stem != "__init__" {
                segments.push(stem);
            }
        } else {
            segments.push(s);
        }
    }
    segments.join(".")
}

/// The modules and packages of an import, by dotted name as [`module_prefix_from`]
/// derives it (the crawl root's own package is `""`), and the crawl root's name.
#[derive(Default)]
pub(crate) struct InternalModules {
    names: BTreeSet<String>,
    root: Option<String>,
}

impl InternalModules {
    /// The module of the import that the absolute name `module` names, if any:
    /// itself, or, for a name of the crawl root's own package by its directory
    /// name (`pkg.models`, crawled from `pkg/`), the module this import calls
    /// `models`.
    pub(crate) fn get<'a>(&self, module: &'a str) -> Option<&'a str> {
        if self.names.contains(module) {
            return Some(module);
        }
        let root = self.root.as_deref()?;
        if module == root {
            return Some("");
        }
        module
            .strip_prefix(root)?
            .strip_prefix('.')
            .filter(|rest| self.names.contains(*rest))
    }

    pub(crate) fn contains(&self, module: &str) -> bool {
        self.names.contains(module)
    }
}

/// The absolute name of the module an `IMPORT_NAME` of `name` at `level` names,
/// from a module named `module_prefix`. Level 0 is absolute. Otherwise the
/// importing module's package (the module itself for an `__init__`) loses
/// `level - 1` more trailing segments, and `name` (empty for `from . import x`)
/// is appended: `from . import dc` in `a.b.t` names `a.b`, `from ..m import y`
/// names `a.m`. A package above every module of the import is the crawl root
/// itself, named after its directory.
fn absolute_module(
    module_prefix: &str,
    is_package: bool,
    level: usize,
    name: &str,
    crawl_root: &Path,
) -> String {
    if level == 0 {
        return name.to_string();
    }
    let mut package: Vec<&str> = module_prefix.split('.').filter(|s| !s.is_empty()).collect();
    let drop = level - 1 + usize::from(!is_package);
    package.truncate(package.len().saturating_sub(drop));
    if !name.is_empty() {
        package.push(name);
    }
    if package.is_empty() {
        let root = crawl_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty());
        return root.unwrap_or_else(|| "__main__".to_string());
    }
    package.join(".")
}

/// The integer a constant operand holds: a `LOAD_CONST` int is lowered as its
/// big-endian bytes (see [`Lowering::entry_to_slot`]).
fn const_int(exp: &Exp) -> Option<i64> {
    match exp {
        Exp::Bytes(bytes) => Some(i64::from_be_bytes(bytes.as_slice().try_into().ok()?)),
        _ => exp.as_int(),
    }
}

/// The qualified dotted id for a function: `{module_prefix}.{co.qualname}`, or just
/// `co.qualname` when the module prefix is empty (so no stray leading dot).
fn qualify(module_prefix: &str, qualname: &str) -> String {
    if module_prefix.is_empty() {
        qualname.to_string()
    } else {
        format!("{module_prefix}.{qualname}")
    }
}

/// The class a function belongs to, derived from `co.qualname` by stripping the
/// trailing `.{simple_name}`. `ImportView.get` (name `get`) → `Some("ImportView")`.
/// Returns `None` for a module-level function (`qualname == name`) or when the
/// enclosing segment is a `<locals>` / `<module>` scope rather than a class.
fn containing_class(qualname: &str, simple_name: &str) -> Option<String> {
    let prefix = qualname.strip_suffix(simple_name)?;
    let prefix = prefix.strip_suffix('.')?;
    let last = prefix.rsplit('.').next().unwrap_or(prefix);
    if last.is_empty() || last == "<locals>" || last == "<module>" {
        None
    } else {
        Some(last.to_string())
    }
}

/// Byte offset of the start of each source line.
fn compute_line_starts(source: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (i, b) in source.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

/// Block leaders: the first instruction, every jump target, and the instruction
/// following any branch/jump/return.
fn compute_leaders(instructions: &[Instruction]) -> BTreeSet<i64> {
    let mut leaders = BTreeSet::new();
    if let Some(first) = instructions.first() {
        leaders.insert(first.offset);
    }
    let offsets: Vec<i64> = instructions.iter().map(|i| i.offset).collect();
    for (i, insn) in instructions.iter().enumerate() {
        let op = insn.opname.as_str();
        if is_branch(op) || is_setup_exception(op) {
            // Jump targets are leaders. For `SETUP_*` (<=3.11 exception setup) the
            // target is the handler block, reached on the implicit exception edge.
            for t in &insn.jump_targets {
                leaders.insert(*t);
            }
            // The fallthrough instruction is a leader.
            if let Some(next) = offsets.get(i + 1) {
                leaders.insert(*next);
            }
        } else if is_return(op)
            && let Some(next) = offsets.get(i + 1)
        {
            leaders.insert(*next);
        }
        // Any instruction Python marked as a jump target is a leader.
        if insn.is_jump_target {
            leaders.insert(insn.offset);
        }
    }
    leaders
}

/// Whether an instruction pushes an extra NULL/self slot alongside its named
/// operand for a following `CALL` — the 3.11+ `LOAD_GLOBAL` NULL and the 3.12+
/// `LOAD_ATTR` method-load self. `dis` records it in `argrepr` as a prefix on
/// 3.11/3.12 ("NULL + name", "NULL|self + name") and a suffix on 3.13+
/// ("name + NULL", "name + NULL|self"), while <=3.10/<=3.11 (respectively) push
/// no such slot and encode a plain name index in `arg` — so a low-bit test on
/// `arg` misfires there. Only the whole marker counts: a name such as `DEVNULL`
/// pushes nothing.
fn pushes_null_marker(insn: &Instruction) -> bool {
    insn.argrepr.as_deref().is_some_and(|s| {
        s.starts_with("NULL + ")
            || s.starts_with("NULL|self + ")
            || s.ends_with(" + NULL")
            || s.ends_with(" + NULL|self")
    })
}

/// Extract the string elements of a Python tuple constant from its `repr`.
///
/// A tuple const survives lowering as its `repr` string (`ConstEntry::Other`,
/// materialized to `Exp::Str`), e.g. `('x', 'y')` or `('x',)`. `MATCH_CLASS`'s
/// keyword-attribute names arrive this way; recover them by pulling every
/// single-quoted segment. Returns empty for any non-`Str` expression or a tuple
/// with no quoted elements.
fn parse_str_tuple(exp: &Exp) -> Vec<String> {
    let Some(s) = exp.str() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut rest: &str = s;
    while let Some(open) = rest.find('\'') {
        rest = &rest[open + 1..];
        let Some(close) = rest.find('\'') else { break };
        out.push(rest[..close].to_string());
        rest = &rest[close + 1..];
    }
    out
}

fn is_return(op: &str) -> bool {
    matches!(
        op,
        "RETURN_VALUE" | "RETURN_CONST" | "RAISE_VARARGS" | "RERAISE"
    )
}

fn is_unconditional_jump(op: &str) -> bool {
    matches!(
        op,
        "JUMP_FORWARD" | "JUMP_BACKWARD" | "JUMP_ABSOLUTE" | "JUMP_BACKWARD_NO_INTERRUPT"
    )
}

fn is_conditional_jump(op: &str) -> bool {
    op.starts_with("POP_JUMP_IF")
        || op.starts_with("POP_JUMP_FORWARD_IF")
        || op.starts_with("POP_JUMP_BACKWARD_IF")
        || matches!(op, "JUMP_IF_TRUE_OR_POP" | "JUMP_IF_FALSE_OR_POP" | "SEND")
}

fn is_branch(op: &str) -> bool {
    is_unconditional_jump(op) || is_conditional_jump(op) || op == "FOR_ITER"
}

/// `SETUP_*` block-setup ops (<=3.11) whose jump target is an exception handler
/// entered on the implicit exception edge (3.12+ uses a zero-cost exception table
/// instead). The frontend treats those targets as handler blocks.
fn is_setup_exception(op: &str) -> bool {
    matches!(
        op,
        "SETUP_FINALLY" | "SETUP_EXCEPT" | "SETUP_WITH" | "SETUP_CLEANUP" | "SETUP_ASYNC_WITH"
    )
}

fn is_binary_op(op: &str) -> bool {
    matches!(
        op,
        "BINARY_OP"
            | "COMPARE_OP"
            | "IS_OP"
            | "CONTAINS_OP"
            | "BINARY_ADD"
            | "BINARY_SUBTRACT"
            | "BINARY_MULTIPLY"
            | "BINARY_TRUE_DIVIDE"
            | "BINARY_FLOOR_DIVIDE"
            | "BINARY_MODULO"
            | "BINARY_POWER"
            | "BINARY_AND"
            | "BINARY_OR"
            | "BINARY_XOR"
            | "BINARY_LSHIFT"
            | "BINARY_RSHIFT"
            | "BINARY_MATRIX_MULTIPLY"
            // <=3.10 augmented assignment (`x += v`); 3.11+ uses `BINARY_OP`.
            | "INPLACE_ADD"
            | "INPLACE_SUBTRACT"
            | "INPLACE_MULTIPLY"
            | "INPLACE_TRUE_DIVIDE"
            | "INPLACE_FLOOR_DIVIDE"
            | "INPLACE_MODULO"
            | "INPLACE_POWER"
            | "INPLACE_AND"
            | "INPLACE_OR"
            | "INPLACE_XOR"
            | "INPLACE_LSHIFT"
            | "INPLACE_RSHIFT"
            | "INPLACE_MATRIX_MULTIPLY"
    )
}

fn is_unary_op(op: &str) -> bool {
    matches!(
        op,
        "UNARY_NEGATIVE"
            | "UNARY_POSITIVE"
            | "UNARY_NOT"
            | "UNARY_INVERT"
            | "TO_BOOL"
            | "FORMAT_SIMPLE"
            | "FORMAT_VALUE"
            | "CONVERT_VALUE"
            | "COPY_FREE_VARS"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small hand-written stable-text document exercising locals, globals, a
    /// call, an attribute store, and a branch — lowered without spawning Python.
    /// Guards that the frontend produces `CirVerify`-clean IR.
    const STABLE: &str = r#"
bytecode_format 1
code_object {
  name "transfer"
  qualname "transfer"
  filename "t.py"
  first_line 1
  flags 3
  arg_count 1
  kwonly_count 0
  names []
  varnames ["a", "b"]
  consts [none]
  instruction { offset 0 opname RESUME opcode 149 arg 0 argval int 0 argrepr "" starts_line 1 is_jump_target false jump_targets [] position 1:0-1:0 }
  instruction { offset 2 opname LOAD_FAST opcode 85 arg 0 argval str "a" argrepr "a" starts_line 2 is_jump_target false jump_targets [] position 2:8-2:9 }
  instruction { offset 4 opname STORE_FAST opcode 110 arg 1 argval str "b" argrepr "b" starts_line 2 is_jump_target false jump_targets [] position 2:4-2:5 }
  instruction { offset 6 opname LOAD_FAST opcode 85 arg 1 argval str "b" argrepr "b" starts_line 3 is_jump_target false jump_targets [] position 3:11-3:12 }
  instruction { offset 8 opname RETURN_VALUE opcode 36 arg none argval none argrepr "" starts_line 3 is_jump_target false jump_targets [] position 3:4-3:12 }
}
"#;

    /// A file CPython cannot compile is skipped only within a directory that has
    /// another file to lower: alone, or as the only file, it fails the import.
    /// A skipped file is listed in the import's notifications.
    #[test]
    fn a_file_that_does_not_compile_fails_unless_another_lowers() {
        use ctadl_import::notifications::{CODE_DROPPED, property, property_u64};
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old.py");
        std::fs::write(&old, "print \"python 2\"\n").unwrap();
        assert!(import_python(&old).is_err());
        assert!(import_python(dir.path()).is_err());

        std::fs::write(dir.path().join("new.py"), "def f():\n    pass\n").unwrap();
        let import = import_python(dir.path()).unwrap();
        assert!(
            import
                .program_info
                .program
                .functions
                .iter()
                .any(|f| f.name.contains("new"))
        );
        let dropped: Vec<_> = import.notifications.of(&CODE_DROPPED).collect();
        assert_eq!(dropped.len(), 1, "{:#?}", import.notifications);
        assert_eq!(dropped[0].message.id.as_deref(), Some("files"));
        assert_eq!(property_u64(dropped[0], "count"), Some(1));
        assert_eq!(
            property(dropped[0], "dropped").unwrap()[0]["name"],
            old.display().to_string()
        );
    }

    /// Unknown opcodes are skipped and counted by opcode in one notification; a
    /// file with none gets no notification.
    #[test]
    fn unhandled_opcodes_are_counted_in_notifications() {
        use ctadl_import::notifications::{SYNTAX_NOT_LOWERED, property, property_u64};
        let unknown = |op: &str| {
            format!(
                "  instruction {{ offset 1 opname {op} opcode 250 arg none argval none \
                 argrepr \"\" starts_line 2 is_jump_target false jump_targets [] position 2:4-2:5 }}\n"
            )
        };
        let text = STABLE.replacen(
            "  instruction { offset 2 ",
            &format!(
                "{}{}{}  instruction {{ offset 2 ",
                unknown("FUTURE_OP"),
                unknown("FUTURE_OP"),
                unknown("OTHER_OP")
            ),
            1,
        );
        let notes = lower_stable_text(Path::new("t.py"), &text, None)
            .unwrap()
            .notifications;
        let found: Vec<_> = notes.of(&SYNTAX_NOT_LOWERED).collect();
        assert_eq!(found.len(), 1, "{notes:#?}");
        assert_eq!(found[0].message.id.as_deref(), Some("kinds"));
        let kinds = property(found[0], "kinds").unwrap().as_object().unwrap();
        let kinds: Vec<_> = kinds
            .iter()
            .map(|(k, n)| (k.as_str(), n.as_u64()))
            .collect();
        assert_eq!(kinds, [("FUTURE_OP", Some(2)), ("OTHER_OP", Some(1))]);
        assert_eq!(property_u64(found[0], "count"), Some(3));

        let notes = lower_stable_text(Path::new("t.py"), STABLE, None)
            .unwrap()
            .notifications;
        assert!(notes.is_empty(), "{notes:#?}");
    }

    #[test]
    fn a_relative_import_names_the_module_from_its_package() {
        let root = Path::new("/src/top");
        let cases = [
            // (module, is __init__, level, name, absolute name)
            ("test.modules.aaa.t", false, 0, "os.path", "os.path"),
            ("test.modules.aaa.t", false, 1, "", "test.modules.aaa"),
            ("test.modules.aaa.t", false, 1, "m", "test.modules.aaa.m"),
            ("test.modules.aaa.t", false, 2, "m", "test.modules.m"),
            ("test.modules.aaa", true, 1, "", "test.modules.aaa"),
            ("test.modules.aaa", true, 2, "m", "test.modules.m"),
            ("t", false, 1, "m", "m"),
            ("t", false, 1, "", "top"),
            ("pkg.t", false, 3, "", "top"),
        ];
        for (module, is_package, level, name, want) in cases {
            assert_eq!(
                absolute_module(module, is_package, level, name, root),
                want,
                "{module} {is_package} {level} {name:?}"
            );
        }
    }

    #[test]
    fn lowers_and_verifies() {
        let info = lower_stable_text(Path::new("t.py"), STABLE, Some("x\ny\nz\n".to_string()))
            .unwrap()
            .program_info;
        // One function, qualified by its (bare-filename) module prefix `t`, with
        // one by-ref parameter.
        assert_eq!(info.program.functions.len(), 1);
        let f = &info.program.functions[FunctionIdx::new(0)];
        assert_eq!(f.name, "t.transfer");
        assert_eq!(f.num_parameters(), 1);
        // The IR verifies (Load/Store invariants hold) — `finish` already called
        // `verify`, but assert the structure is non-empty too.
        assert!(!f.blocks.is_empty());
    }

    #[test]
    fn external_stub_created_for_undefined_call() {
        // A module that calls an undefined global `sink` should get a bodyless
        // `sink` stub so models can match it by name.
        let text = r#"
bytecode_format 1
code_object {
  name "<module>"
  qualname "<module>"
  filename "t.py"
  first_line 1
  flags 0
  arg_count 0
  kwonly_count 0
  names ["sink"]
  varnames []
  consts [none]
  instruction { offset 0 opname RESUME opcode 149 arg 0 argval int 0 argrepr "" starts_line 0 is_jump_target false jump_targets [] position 0:0-1:0 }
  instruction { offset 2 opname LOAD_GLOBAL opcode 91 arg 1 argval str "sink" argrepr "sink + NULL" starts_line 1 is_jump_target false jump_targets [] position 1:0-1:4 }
  instruction { offset 12 opname CALL opcode 53 arg 0 argval int 0 argrepr "" starts_line 1 is_jump_target false jump_targets [] position 1:0-1:6 }
  instruction { offset 20 opname POP_TOP opcode 32 arg none argval none argrepr "" starts_line 1 is_jump_target false jump_targets [] position 1:0-1:6 }
  instruction { offset 22 opname RETURN_CONST opcode 103 arg 0 argval none argrepr "None" starts_line 1 is_jump_target false jump_targets [] position 1:0-1:6 }
}
"#;
        let info = lower_stable_text(Path::new("t.py"), text, None)
            .unwrap()
            .program_info;
        assert!(
            info.program.functions.iter().any(|f| f.name == "sink"),
            "expected a `sink` external stub function"
        );
    }

    #[test]
    fn qualified_ids_distinguish_same_named_methods_and_edges_resolve() {
        // A module that defines a module-level `target`, two same-named `handler`
        // methods in classes `A` and `B`, and calls `target()`. The two `handler`
        // methods must get distinct qualified ids, and the module's bare `target`
        // call edge must be rewritten to the qualified id. `target` is defined
        // twice (as in `if`/`else`) and so is `A.handler` (as a property setter):
        // each second definition gets `#1` and stays a function of its own.
        let text = r#"
bytecode_format 1
code_object {
  name "<module>"
  qualname "<module>"
  filename "t.py"
  first_line 1
  flags 0
  arg_count 0
  kwonly_count 0
  names ["target"]
  varnames []
  consts [none]
  instruction { offset 0 opname RESUME opcode 149 arg 0 argval int 0 argrepr "" starts_line 0 is_jump_target false jump_targets [] position 0:0-1:0 }
  instruction { offset 2 opname LOAD_GLOBAL opcode 91 arg 1 argval str "target" argrepr "target + NULL" starts_line 1 is_jump_target false jump_targets [] position 1:0-1:6 }
  instruction { offset 12 opname CALL opcode 53 arg 0 argval int 0 argrepr "" starts_line 1 is_jump_target false jump_targets [] position 1:0-1:8 }
  instruction { offset 20 opname POP_TOP opcode 32 arg none argval none argrepr "" starts_line 1 is_jump_target false jump_targets [] position 1:0-1:8 }
  instruction { offset 22 opname RETURN_CONST opcode 103 arg 0 argval none argrepr "None" starts_line 1 is_jump_target false jump_targets [] position 1:0-1:8 }
  code_object {
    name "target"
    qualname "target"
    filename "t.py"
    first_line 2
    flags 0
    arg_count 0
    kwonly_count 0
    names []
    varnames []
    consts [none]
    instruction { offset 0 opname RESUME opcode 149 arg 0 argval int 0 argrepr "" starts_line 2 is_jump_target false jump_targets [] position 2:0-2:0 }
    instruction { offset 2 opname RETURN_CONST opcode 103 arg 0 argval none argrepr "None" starts_line 2 is_jump_target false jump_targets [] position 2:0-2:4 }
  }
  code_object {
    name "handler"
    qualname "A.handler"
    filename "t.py"
    first_line 4
    flags 0
    arg_count 0
    kwonly_count 0
    names []
    varnames []
    consts [none]
    instruction { offset 0 opname RESUME opcode 149 arg 0 argval int 0 argrepr "" starts_line 4 is_jump_target false jump_targets [] position 4:0-4:0 }
    instruction { offset 2 opname RETURN_CONST opcode 103 arg 0 argval none argrepr "None" starts_line 4 is_jump_target false jump_targets [] position 4:0-4:4 }
  }
  code_object {
    name "target"
    qualname "target"
    filename "t.py"
    first_line 3
    flags 0
    arg_count 0
    kwonly_count 0
    names []
    varnames []
    consts [none]
    instruction { offset 0 opname RESUME opcode 149 arg 0 argval int 0 argrepr "" starts_line 3 is_jump_target false jump_targets [] position 3:0-3:0 }
    instruction { offset 2 opname RETURN_CONST opcode 103 arg 0 argval none argrepr "None" starts_line 3 is_jump_target false jump_targets [] position 3:0-3:4 }
  }
  code_object {
    name "handler"
    qualname "A.handler"
    filename "t.py"
    first_line 5
    flags 0
    arg_count 0
    kwonly_count 0
    names []
    varnames []
    consts [none]
    instruction { offset 0 opname RESUME opcode 149 arg 0 argval int 0 argrepr "" starts_line 5 is_jump_target false jump_targets [] position 5:0-5:0 }
    instruction { offset 2 opname RETURN_CONST opcode 103 arg 0 argval none argrepr "None" starts_line 5 is_jump_target false jump_targets [] position 5:0-5:4 }
  }
  code_object {
    name "handler"
    qualname "B.handler"
    filename "t.py"
    first_line 6
    flags 0
    arg_count 0
    kwonly_count 0
    names []
    varnames []
    consts [none]
    instruction { offset 0 opname RESUME opcode 149 arg 0 argval int 0 argrepr "" starts_line 6 is_jump_target false jump_targets [] position 6:0-6:0 }
    instruction { offset 2 opname RETURN_CONST opcode 103 arg 0 argval none argrepr "None" starts_line 6 is_jump_target false jump_targets [] position 6:0-6:4 }
  }
}
"#;
        let info = lower_stable_text(Path::new("t.py"), text, None)
            .unwrap()
            .program_info;
        let names: BTreeSet<&str> = info
            .program
            .functions
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        // The two same-named `handler` methods are distinguished by class, not by
        // an unstable `#N` suffix.
        assert!(names.contains("t.A.handler"), "names were {names:?}");
        assert!(names.contains("t.B.handler"), "names were {names:?}");
        assert!(names.contains("t.target"), "names were {names:?}");
        assert!(names.contains("t.target#1"), "names were {names:?}");
        assert!(names.contains("t.A.handler#1"), "names were {names:?}");

        // The module's `target()` call edge was rewritten from the bare name to the
        // qualified ids of both definitions.
        let module = info
            .program
            .functions
            .iter()
            .find(|f| f.name == "t.<module>")
            .expect("module function");
        let mut edges: Vec<String> = Vec::new();
        for block in module.blocks.iter() {
            for stmt in block.statements.iter() {
                if let StatementKind::CallAssign {
                    style:
                        CallStyle::DirectCall {
                            call_edges: CallEdges::Explicit(e),
                        },
                    ..
                } = &stmt.kind
                {
                    edges.extend(e.iter().cloned());
                }
            }
        }
        assert_eq!(
            edges,
            vec!["t.target".to_string(), "t.target#1".to_string()],
            "call edge should resolve to the qualified ids"
        );

        // The emitted VMT carries the class column for the classed methods.
        let a_handler = info
            .vmt
            .names
            .iter()
            .find(|names| &*names.fq == "t.A.handler")
            .expect("A.handler row");
        assert_eq!(
            a_handler.parent.as_ref().map(|c| c.to_string()),
            Some("A".to_string())
        );
        assert_eq!(a_handler.simple.to_string(), "handler");
        assert_eq!(
            a_handler.signature.as_ref().unwrap().to_string(),
            "t.A.handler"
        );
        // The duplicate's row keeps the suffix only in its fq name.
        let setter = info
            .vmt
            .names
            .iter()
            .find(|names| &*names.fq == "t.A.handler#1")
            .expect("A.handler#1 row");
        assert_eq!(setter.simple.to_string(), "handler");
        assert_eq!(
            setter.signature.as_ref().unwrap().to_string(),
            "t.A.handler"
        );
    }

    /// A method call on an imported module passes only its arguments; on any
    /// other object it passes the object as `self` too. Before 3.11 that holds
    /// for `LOAD_METHOD` calls and for `LOAD_ATTR` + `CALL_FUNCTION_KW` (a call
    /// with keywords).
    #[test]
    fn a_method_call_on_an_imported_module_passes_no_receiver() {
        // `import helper` / `def main(): helper.identity(1); obj.meth(1);
        // helper.kwid(x=1); obj.kwmeth(x=1)` as CPython 3.10 compiles it.
        let text = r#"
bytecode_format 1
code_object {
  name "<module>"
  qualname "<module>"
  filename "t.py"
  first_line 1
  flags 64
  arg_count 0
  kwonly_count 0
  names ["helper", "main"]
  varnames []
  consts [int 0, none, code 1, str "main"]
  instruction { offset 0 opname LOAD_CONST opcode 100 arg 0 argval int 0 argrepr "0" starts_line 1 is_jump_target false jump_targets [] position none }
  instruction { offset 2 opname LOAD_CONST opcode 100 arg 1 argval none argrepr "None" starts_line 1 is_jump_target false jump_targets [] position none }
  instruction { offset 4 opname IMPORT_NAME opcode 108 arg 0 argval str "helper" argrepr "helper" starts_line 1 is_jump_target false jump_targets [] position none }
  instruction { offset 6 opname STORE_NAME opcode 90 arg 0 argval str "helper" argrepr "helper" starts_line 1 is_jump_target false jump_targets [] position none }
  instruction { offset 8 opname LOAD_CONST opcode 100 arg 2 argval code 1 argrepr none starts_line 4 is_jump_target false jump_targets [] position none }
  instruction { offset 10 opname LOAD_CONST opcode 100 arg 3 argval str "main" argrepr "'main'" starts_line 4 is_jump_target false jump_targets [] position none }
  instruction { offset 12 opname MAKE_FUNCTION opcode 132 arg 0 argval int 0 argrepr "" starts_line 4 is_jump_target false jump_targets [] position none }
  instruction { offset 14 opname STORE_NAME opcode 90 arg 1 argval str "main" argrepr "main" starts_line 4 is_jump_target false jump_targets [] position none }
  instruction { offset 16 opname LOAD_CONST opcode 100 arg 1 argval none argrepr "None" starts_line 4 is_jump_target false jump_targets [] position none }
  instruction { offset 18 opname RETURN_VALUE opcode 83 arg none argval none argrepr "" starts_line 4 is_jump_target false jump_targets [] position none }
  code_object {
    name "main"
    qualname "main"
    filename "t.py"
    first_line 4
    flags 67
    arg_count 0
    kwonly_count 0
    names ["helper", "identity", "obj", "meth", "kwid", "kwmeth"]
    varnames []
    consts [none, int 1, other "('x',)"]
    instruction { offset 0 opname LOAD_GLOBAL opcode 116 arg 0 argval str "helper" argrepr "helper" starts_line 5 is_jump_target false jump_targets [] position none }
    instruction { offset 2 opname LOAD_METHOD opcode 160 arg 1 argval str "identity" argrepr "identity" starts_line 5 is_jump_target false jump_targets [] position none }
    instruction { offset 4 opname LOAD_CONST opcode 100 arg 1 argval int 1 argrepr "1" starts_line 5 is_jump_target false jump_targets [] position none }
    instruction { offset 6 opname CALL_METHOD opcode 161 arg 1 argval int 1 argrepr "" starts_line 5 is_jump_target false jump_targets [] position none }
    instruction { offset 8 opname POP_TOP opcode 1 arg none argval none argrepr "" starts_line 5 is_jump_target false jump_targets [] position none }
    instruction { offset 10 opname LOAD_GLOBAL opcode 116 arg 2 argval str "obj" argrepr "obj" starts_line 6 is_jump_target false jump_targets [] position none }
    instruction { offset 12 opname LOAD_METHOD opcode 160 arg 3 argval str "meth" argrepr "meth" starts_line 6 is_jump_target false jump_targets [] position none }
    instruction { offset 14 opname LOAD_CONST opcode 100 arg 1 argval int 1 argrepr "1" starts_line 6 is_jump_target false jump_targets [] position none }
    instruction { offset 16 opname CALL_METHOD opcode 161 arg 1 argval int 1 argrepr "" starts_line 6 is_jump_target false jump_targets [] position none }
    instruction { offset 18 opname POP_TOP opcode 1 arg none argval none argrepr "" starts_line 6 is_jump_target false jump_targets [] position none }
    instruction { offset 20 opname LOAD_GLOBAL opcode 116 arg 0 argval str "helper" argrepr "helper" starts_line 7 is_jump_target false jump_targets [] position none }
    instruction { offset 22 opname LOAD_ATTR opcode 106 arg 4 argval str "kwid" argrepr "kwid" starts_line 7 is_jump_target false jump_targets [] position none }
    instruction { offset 24 opname LOAD_CONST opcode 100 arg 1 argval int 1 argrepr "1" starts_line 7 is_jump_target false jump_targets [] position none }
    instruction { offset 26 opname LOAD_CONST opcode 100 arg 2 argval other "('x',)" argrepr "('x',)" starts_line 7 is_jump_target false jump_targets [] position none }
    instruction { offset 28 opname CALL_FUNCTION_KW opcode 141 arg 1 argval int 1 argrepr "" starts_line 7 is_jump_target false jump_targets [] position none }
    instruction { offset 30 opname POP_TOP opcode 1 arg none argval none argrepr "" starts_line 7 is_jump_target false jump_targets [] position none }
    instruction { offset 32 opname LOAD_GLOBAL opcode 116 arg 2 argval str "obj" argrepr "obj" starts_line 8 is_jump_target false jump_targets [] position none }
    instruction { offset 34 opname LOAD_ATTR opcode 106 arg 5 argval str "kwmeth" argrepr "kwmeth" starts_line 8 is_jump_target false jump_targets [] position none }
    instruction { offset 36 opname LOAD_CONST opcode 100 arg 1 argval int 1 argrepr "1" starts_line 8 is_jump_target false jump_targets [] position none }
    instruction { offset 38 opname LOAD_CONST opcode 100 arg 2 argval other "('x',)" argrepr "('x',)" starts_line 8 is_jump_target false jump_targets [] position none }
    instruction { offset 40 opname CALL_FUNCTION_KW opcode 141 arg 1 argval int 1 argrepr "" starts_line 8 is_jump_target false jump_targets [] position none }
    instruction { offset 42 opname POP_TOP opcode 1 arg none argval none argrepr "" starts_line 8 is_jump_target false jump_targets [] position none }
    instruction { offset 44 opname LOAD_CONST opcode 100 arg 0 argval none argrepr "None" starts_line 8 is_jump_target false jump_targets [] position none }
    instruction { offset 46 opname RETURN_VALUE opcode 83 arg none argval none argrepr "" starts_line 8 is_jump_target false jump_targets [] position none }
  }
}
"#;
        let info = lower_stable_text(Path::new("t.py"), text, None)
            .unwrap()
            .program_info;
        let main = info
            .program
            .functions
            .iter()
            .find(|f| f.name == "t.main")
            .expect("main function");
        let mut argc: BTreeMap<String, usize> = BTreeMap::new();
        for block in main.blocks.iter() {
            for stmt in block.statements.iter() {
                if let StatementKind::CallAssign {
                    style:
                        CallStyle::DirectCall {
                            call_edges: CallEdges::Explicit(e),
                        },
                    args,
                    ..
                } = &stmt.kind
                {
                    for edge in e.iter() {
                        argc.insert(edge.clone(), args.len());
                    }
                }
            }
        }
        assert_eq!(argc.get("identity"), Some(&1), "calls were {argc:?}");
        assert_eq!(argc.get("meth"), Some(&2), "calls were {argc:?}");
        assert_eq!(argc.get("kwid"), Some(&1), "calls were {argc:?}");
        assert_eq!(argc.get("kwmeth"), Some(&2), "calls were {argc:?}");
    }

    #[test]
    fn zero_argument_super_reads_the_method_off_self() {
        // `def leak(self): return super().r()` as CPython 3.10 compiles it.
        let text = r#"
bytecode_format 1
code_object {
  name "<module>"
  qualname "<module>"
  filename "t.py"
  first_line 1
  flags 64
  arg_count 0
  kwonly_count 0
  names ["leak"]
  varnames []
  consts [code 1, str "leak", none]
  instruction { offset 0 opname LOAD_CONST opcode 100 arg 0 argval code 1 argrepr none starts_line 1 is_jump_target false jump_targets [] position none }
  instruction { offset 2 opname LOAD_CONST opcode 100 arg 1 argval str "leak" argrepr "'leak'" starts_line 1 is_jump_target false jump_targets [] position none }
  instruction { offset 4 opname MAKE_FUNCTION opcode 132 arg 0 argval int 0 argrepr "" starts_line 1 is_jump_target false jump_targets [] position none }
  instruction { offset 6 opname STORE_NAME opcode 90 arg 0 argval str "leak" argrepr "leak" starts_line 1 is_jump_target false jump_targets [] position none }
  instruction { offset 8 opname LOAD_CONST opcode 100 arg 2 argval none argrepr "None" starts_line 1 is_jump_target false jump_targets [] position none }
  instruction { offset 10 opname RETURN_VALUE opcode 83 arg none argval none argrepr "" starts_line 1 is_jump_target false jump_targets [] position none }
  code_object {
    name "leak"
    qualname "leak"
    filename "t.py"
    first_line 1
    flags 3
    arg_count 1
    kwonly_count 0
    names ["super", "r"]
    varnames ["self"]
    consts [none]
    instruction { offset 0 opname LOAD_GLOBAL opcode 116 arg 0 argval str "super" argrepr "super" starts_line 2 is_jump_target false jump_targets [] position none }
    instruction { offset 2 opname CALL_FUNCTION opcode 131 arg 0 argval int 0 argrepr "" starts_line 2 is_jump_target false jump_targets [] position none }
    instruction { offset 4 opname LOAD_METHOD opcode 160 arg 1 argval str "r" argrepr "r" starts_line 2 is_jump_target false jump_targets [] position none }
    instruction { offset 6 opname CALL_METHOD opcode 161 arg 0 argval int 0 argrepr "" starts_line 2 is_jump_target false jump_targets [] position none }
    instruction { offset 8 opname RETURN_VALUE opcode 83 arg none argval none argrepr "" starts_line 2 is_jump_target false jump_targets [] position none }
  }
}
"#;
        let info = lower_stable_text(Path::new("t.py"), text, None)
            .unwrap()
            .program_info;
        let leak = info
            .program
            .functions
            .iter()
            .find(|f| f.name == "t.leak")
            .expect("leak function");
        let mut calls: BTreeMap<String, Vec<Exp>> = BTreeMap::new();
        for block in leak.blocks.iter() {
            for stmt in block.statements.iter() {
                if let StatementKind::CallAssign {
                    style:
                        CallStyle::DirectCall {
                            call_edges: CallEdges::Explicit(e),
                        },
                    args,
                    ..
                } = &stmt.kind
                {
                    for edge in e.iter() {
                        calls.insert(edge.clone(), args.to_vec());
                    }
                }
            }
        }
        let this = Exp::variable(VariableRef::new_parameter(ParameterIdx::new(0)));
        assert_eq!(calls.get("r"), Some(&vec![this]), "calls were {calls:?}");
        assert!(!calls.contains_key("super"), "calls were {calls:?}");
    }
}
