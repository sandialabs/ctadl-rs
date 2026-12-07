//! PHP language frontend (tree-sitter).
//!
//! This crate parses PHP source with the tree-sitter PHP grammar and lowers it into CTADL IR
//! ([`ProgramInfo`]). It is what `ctadl_frontends::import_artifact` dispatches to for
//! `ctadl import -l php` (and for a `.php` file or a directory of them, by autodetection).
//! `docs/php.md` says why the front end reads source rather than Zend bytecode, and how the
//! dynamic oracle in `cargo xtask regression` checks it.
//!
//! # What it does
//!
//! An import is a single `.php` file or a directory tree, of which it reads only the `.php`
//! files (not following symbolic links). Each file's top-level code becomes a function
//! `__php_main__::<path>` (the path relative to the import root). Every `function`, every method
//! with a body and every closure becomes a function too. Lowering runs in two passes over the
//! whole import: [`Lowerer::collect`] records every declaration (functions, classes and their
//! methods, supertypes and parameter shapes) so that a call in one file can resolve to a
//! definition in another, then [`Lowerer::lower_function`] lowers each body.
//!
//! # Conventions (S19)
//!
//! Each of these is made in one place, named in parentheses.
//!
//! - **Names** ([`Lowerer::collect`]). A free function is named by its namespace-qualified name
//!   (`App\helper`), a method by `<class>::<name>` with the class namespace-qualified, a closure
//!   by `{closure}@<path>:<line>:<column>`. PHP function and class names are case-insensitive, so
//!   call sites resolve by the lowercased name, after the `use` imports of the namespace and file
//!   they are written in ([`Lowerer::qualify_class`], [`Lowerer::resolve_function`]). A second
//!   definition of a name already taken (two files that each define `helper()`) is renamed
//!   `helper%1` and logged, never merged.
//! - **Locals.** `$x` is the local `x`. A parameter is copied into the local of its name on entry,
//!   so the body can rebind it; `$this` is parameter 0 of a non-static method.
//! - **Fields** ([`Lowerer::key_segment`]). A property `$o->p` is the field `p`. An array element
//!   whose key is a string literal is the field named by the key; every other element (an integer
//!   or computed key, an append `$a[]`, a positional array literal) is
//!   [`ELEMENT_FIELD`](ctadl_ir::cir::ELEMENT_FIELD) (`[]`), the field the Dex, JVM and CIL front
//!   ends keep elements at. A computed key's own value is stored at the field `%key`, which is
//!   where a `foreach` key variable reads it. An array literal nested in another is stored
//!   at the composed access path ([`Lowerer::fill_array`]).
//! - **Globals** ([`Lowerer::global_ref`]). Each superglobal (`$_GET`, `$_POST`, ...) is the
//!   global of its name, and an element of it is a field: `$_GET['id']` is `$_GET.id`. A write
//!   to a whole superglobal (`$_POST = ...`, or passing one by reference) is dropped and counted
//!   in a notification ([`Lowerer::store`], [`SYNTAX_NOT_LOWERED`]). The PHP
//!   global symbol table is the global `GLOBALS`: `global $g` and `$GLOBALS['g']` both name
//!   `$GLOBALS.g`. PHP declares `GLOBALS` and the superglobals, so they have no declaration
//!   (no span) and a result on one has a logical location only; every other global is declared
//!   at its first use. Top-level code keeps its variables as locals of its function, so a later
//!   assignment kills an earlier one, and also stores every assignment to `$x`, or to an
//!   element or property of it, at the same path under `$GLOBALS.x` ([`Lowerer::mirror`]);
//!   after each call it re-reads the names some function reaches as globals. A function's
//!   `static $s` is the field `s` of the global `<function>::static`. A static property `C::$p`
//!   is the field `p` of the global `C`.
//! - **Calls** ([`Lowerer::eval_call`]). Every function returns one value. A call to a named
//!   function is a direct call by its resolved name. `new C(...)` tags a fresh value with the
//!   class (`CallObject::LuaClass`) and calls `C`'s constructor, if any class in its hierarchy
//!   declares one, with the new value as argument 0. `new $c(...)` does the same for each class
//!   the import declares that `$c` can name ([`Lowerer::name_classes`]), and otherwise makes an
//!   untagged value and calls no constructor. A method call `$o->m(...)` passes `$o` as
//!   argument 0. When the source says which class `$o` is ([`Lowerer::receiver_classes`]), by a
//!   declared type, by `new`, or as a property every write of which in the import is `new` or
//!   `null` ([`Lowerer::infer_property_classes`]), it is a direct call of every `m` that class
//!   or, unless `$o` came from `new`, a subclass runs ([`Lowerer::dispatch_targets`]);
//!   `static::m()` is the same for the enclosing class. Else,
//!   when some class in the import declares `m` it is a [`CallStyle::LuaCall`], resolved by
//!   method name through the class hierarchy (interfaces and used traits count as supertypes),
//!   and otherwise a direct call of the external `m` (`%method::m` when a free function is named
//!   `m`). A call through a value (`$f(...)`) is a [`CallStyle::FuncPtrCall`]. A function the
//!   import calls but does not define is declared with no body and as many parameters as its
//!   widest call site passes.
//! - **Dispatch.** PHP reuses the Lua front end's name-based dispatch ([`Dispatch::Lua`],
//!   [`CallStyle::LuaCall`], `CallObject::LuaClass`): both languages resolve a method by its
//!   name and the receiver's run-time class. The import's language, not the table, says it is
//!   PHP, and makes the mixed strategy resolve a PHP `LuaCall` only through the receiver's
//!   allocation tag (`CallResolutionStrategy::for_language` in ctadl-ascent).
//! - **Magic methods** ([`Lowerer::magic_args`]). A method call `$o->m(...)` of an `m` no class
//!   declares is also a `LuaCall` of `__call`, when some class declares one, with the name `m`
//!   and an array of the arguments. `C::m(...)` of an `m` that `C` does not resolve calls
//!   `C::__callStatic` the same way. `$o(...)` on an `$o` of a known class calls its `__invoke`.
//! - **String callables** ([`Lowerer::callable_functions`]). `$f(...)`, `call_user_func($f,
//!   ...)` and `call_user_func_array($f, [...])` whose `$f` the source spells out, as
//!   [`Lowerer::name_patterns`] reads it, are a direct call of each free function `$f` can name:
//!   for an exact name, the function of that name (from the global namespace) or else the
//!   external of that name; for a name with computed parts, each function the import defines
//!   that matches. Otherwise `$f(...)` stays a call through a value, and the other two calls of
//!   externals.
//! - **References** ([`Lowerer::lower_params`], [`Lowerer::pass_by_ref`]). A by-reference
//!   parameter `&$p` receives a cell: the caller stores the argument at the cell's field `%ref`,
//!   the callee reads `p` from it on entry and writes `p` back to it at every return, and the
//!   caller reads the argument back from it after the call. A reference assignment `$a = &$b` is
//!   a copy, after which, to the end of the enclosing block, a write to `$a` also writes `$b`
//!   ([`Lowerer::bind_reference`]).
//! - **Closures** ([`Lowerer::eval_closure`]). A closure value is a pointer to its function. Each
//!   capture `use ($x)` (or each free variable of an arrow function) is stored at the field `x`
//!   of the global named after the closure where the closure is created, and the closure body
//!   reads `x` from there. A by-reference capture is also read back into `$x` right after the
//!   closure is created.
//! - **Exceptions** ([`Lowerer::lower_try`]). `throw e` inside a `try` assigns `e` to the local
//!   `%exc` and jumps to the `catch` clauses, each of which binds its variable to `%exc`. A throw
//!   outside a `try` returns from the function; exceptions do not cross calls.
//! - **Operators.** `.` (concatenation), `??`, `?:` and `c ? a : b` flow their operands whole.
//!   Arithmetic, comparison and logical operators, and the unary operators, supply values only
//!   (`value(v)`, S19). The right operand of `||`, `&&`, `or`, `and` and `??`, and each arm of
//!   `?:`, is evaluated on a branch of its own when it may not return ([`may_stop`]), so that
//!   `$f = fopen(...) or die()` stops only on the branch that calls `die`.
//! - **`exit` and `die`** call the external `exit` or `die` and end their block with
//!   [`TerminatorKind::Unreachable`], so the code after them is unreachable.
//!
//! # What it leaves out
//!
//! A write through a reference after the block that made it ends, or through another name of its
//! place (after `$a = &$arr['k']`, a write to `$arr['k']` does not reach `$a`), `__call` for a
//! method some class declares, other magic methods (`__get`, `__set`, `__toString` and
//! `ArrayAccess` are never called: a property or element is a field whatever the class), string
//! callables the source does not spell out and method callables (`'C::m'`, `[$o, 'm']`),
//! `include`/`require` (each is lowered as an ordinary call), exceptions that cross a
//! call, and
//! `eval`. A file with a syntax error is skipped in a directory import and fails a single-file
//! import. A node kind the lowering does not handle is evaluated for its operands only, and the
//! count of such nodes, by kind, is one [`SYNTAX_NOT_LOWERED`] notification of the import (an
//! unhandled node inside another is part of it and not counted, nor is a comment).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use ctadl_ir::ThinVec;
use ctadl_ir::cir::call::{Dispatch, FunctionNames, VirtualMethodTable};
use ctadl_ir::cir::*;
use ctadl_ir::index::idx::Idx;
use smallvec::SmallVec;
use source_info::{ArtifactKey, ArtifactMetadata, SourceInfoBuilder, SpanLen};
use tree_sitter::{Node, Parser, Tree};

use ctadl_import::error::{Error, ErrorContext};
use ctadl_import::notifications::{Level, Notifications, SYNTAX_NOT_LOWERED};

/// The field a by-reference cell keeps its value at.
const REF_FIELD: &str = "%ref";
/// The field a computed array key's own value is kept at.
const KEY_FIELD: &str = "%key";
/// The local a thrown value travels through to the `catch` clauses of the enclosing `try`.
const EXC_LOCAL: &str = "%exc";
/// The global standing for PHP's global symbol table.
const GLOBALS: &str = "GLOBALS";

/// Whether `name` (without its `$`) is a superglobal other than `$GLOBALS`.
fn is_superglobal(name: &str) -> bool {
    matches!(
        name,
        "_SERVER" | "_GET" | "_POST" | "_FILES" | "_COOKIE" | "_SESSION" | "_REQUEST" | "_ENV"
    )
}

/// Node kinds that declare a named type whose body holds methods.
fn is_type_declaration(kind: &str) -> bool {
    matches!(
        kind,
        "class_declaration" | "interface_declaration" | "trait_declaration" | "enum_declaration"
    )
}

/// Node kinds that are assignable places.
fn is_place_kind(kind: &str) -> bool {
    matches!(
        kind,
        "variable_name"
            | "member_access_expression"
            | "nullsafe_member_access_expression"
            | "scoped_property_access_expression"
            | "subscript_expression"
    )
}

/// One PHP file of an import.
struct SourceUnit {
    path: PathBuf,
    /// The path relative to the import root, `/`-separated; names the file's main function.
    rel: String,
    source: String,
}

/// A PHP import: the IR, and what the import has to say about it.
pub struct PhpImport {
    pub program_info: ProgramInfo,
    pub notifications: Notifications,
}

/// Parses a PHP artifact, a `.php` file or a directory of them, and translates it into CTADL IR.
pub fn import_php(path: &Path) -> Result<PhpImport, Error> {
    lower_units(collect_units(path)?)
}

/// Gathers the source units under `path`, in a stable order.
fn collect_units(path: &Path) -> Result<Vec<SourceUnit>, Error> {
    let (root, files) = if path.is_dir() {
        let mut files = Vec::new();
        collect_php_files(path, &mut files)?;
        files.sort();
        (path.to_path_buf(), files)
    } else {
        let root = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        (root, vec![path.to_path_buf()])
    };
    if files.is_empty() {
        return Err(Error::TreeSitterParse(format!(
            "no .php files found under {}",
            path.display()
        )));
    }
    files
        .into_iter()
        .map(|file| {
            let source = source_info::read_source(&file)
                .err_context(|| format!("reading PHP source: {}", file.display()))?;
            let rel = file
                .strip_prefix(&root)
                .unwrap_or(&file)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            Ok(SourceUnit {
                path: file,
                rel,
                source,
            })
        })
        .collect()
}

/// Recursively collects `.php` files under `dir`.
fn collect_php_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), Error> {
    let entries =
        std::fs::read_dir(dir).err_context(|| format!("listing directory: {}", dir.display()))?;
    for entry in entries {
        let path = entry
            .err_context(|| format!("listing directory: {}", dir.display()))?
            .path();
        let meta = std::fs::symlink_metadata(&path)
            .err_context(|| format!("reading file metadata: {}", path.display()))?;
        if meta.is_dir() {
            collect_php_files(&path, out)?;
        } else if meta.is_file() && path.extension().and_then(|e| e.to_str()) == Some("php") {
            out.push(path);
        }
    }
    Ok(())
}

/// Parses and lowers every unit of an import into one [`PhpImport`].
fn lower_units(units: Vec<SourceUnit>) -> Result<PhpImport, Error> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
        .map_err(Error::TreeSitterLanguage)?;

    let single = units.len() == 1;
    let mut parsed = Vec::with_capacity(units.len());
    let mut trees = Vec::with_capacity(units.len());
    let mut skipped = 0usize;
    for unit in units {
        match parser.parse(&unit.source, None) {
            Some(tree) if !tree.root_node().has_error() => {
                parsed.push(unit);
                trees.push(tree);
            }
            _ if single => {
                return Err(Error::TreeSitterParse(format!(
                    "syntax error while parsing {}",
                    unit.path.display()
                )));
            }
            _ => {
                log::warn!("php: skipping {}: syntax error", unit.path.display());
                skipped += 1;
            }
        }
    }
    if parsed.is_empty() {
        return Err(Error::TreeSitterParse(
            "every PHP file in the import failed to parse".to_string(),
        ));
    }
    if skipped > 0 {
        log::warn!("php: {skipped} file(s) skipped due to syntax errors");
    }

    let mut lowerer = Lowerer::new(&parsed, &trees);
    lowerer.run();
    let vmt = lowerer.build_vmt();
    let notifications = lowerer.notifications();
    let program = std::mem::take(&mut lowerer.program);
    let source_info = lowerer.sib.finish();
    Ok(PhpImport {
        program_info: ProgramInfo {
            program,
            source_info,
            vmt,
        },
        notifications,
    })
}

/// A method a class declares.
#[derive(Clone)]
struct MethodInfo {
    fidx: FunctionIdx,
    is_static: bool,
}

/// The names one namespace of one file imports with `use`, by lowercased alias.
#[derive(Default)]
struct Imports {
    /// Classes and namespaces (`use A\B;`, `use A\B as C;`).
    classes: HashMap<String, String>,
    /// Functions (`use function A\f;`).
    functions: HashMap<String, String>,
}

/// A class, interface, trait or enum.
#[derive(Default, Clone)]
struct ClassInfo {
    /// The namespace-qualified name, as declared.
    fq: String,
    /// Lowercased names of its supertypes: the class it extends, the interfaces it implements or
    /// extends, and the traits it uses.
    parents: Vec<String>,
    /// Lowercased name of the class it extends, which `parent::` names.
    extends: Option<String>,
    /// Its methods with a body, by lowercased name.
    methods: BTreeMap<String, MethodInfo>,
    /// Whether it can be instantiated: a class that is not abstract, or an enum.
    concrete: bool,
    /// The classes its instance properties declare, by property name.
    property_classes: BTreeMap<String, Vec<KnownClass>>,
}

/// A class the source says a receiver is.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct KnownClass {
    /// The class's lowercased qualified name.
    class: String,
    /// Whether the receiver may also be a subclass (a declared type, `$this`), not only the class
    /// itself (`new C`).
    or_subclass: bool,
}

/// What a call site needs to know about a callee's parameters.
#[derive(Default, Clone)]
struct Signature {
    /// The declared parameters' names, without `$`, after any `$this`.
    names: Vec<String>,
    /// Positions (among `names`) of the by-reference parameters.
    by_ref: Vec<usize>,
    /// Position (among `names`) of a variadic parameter, which is always last.
    variadic: Option<usize>,
    /// Whether parameter 0 is `$this`, which `names` does not count.
    has_this: bool,
}

impl Signature {
    /// Widens this shape to pass arguments as `other` does too: by reference where either takes
    /// them so, and with the longer list of parameter names.
    fn widen(&mut self, other: &Signature) {
        for &b in &other.by_ref {
            if !self.by_ref.contains(&b) {
                self.by_ref.push(b);
            }
        }
        if self.names.len() < other.names.len() {
            self.names = other.names.clone();
        }
    }
}

/// What kind of body a function lowers.
#[derive(Clone)]
enum BodyKind {
    /// A file's top-level code.
    Main,
    /// A free function or a method. `class` is the declaring type's lowercased name.
    Function {
        class: Option<String>,
        is_static: bool,
    },
    /// A closure, created in a function whose class context was `class`. `captures` are the
    /// names it reads from its global; `arrow` says its body is one expression.
    Closure {
        class: Option<String>,
        captures: Vec<String>,
        arrow: bool,
        has_this: bool,
    },
}

/// A function to lower.
#[derive(Clone)]
struct Work<'a> {
    fidx: FunctionIdx,
    unit: usize,
    node: Node<'a>,
    namespace: String,
    kind: BodyKind,
}

/// What a name means inside the function being lowered.
#[derive(Clone)]
enum Binding {
    /// A path rooted at a global (from `global`, `static`, or a closure capture).
    Global(AccessPath),
}

/// One `try` being lowered: where a `throw` goes.
struct TryFrame {
    handler: BasicBlockIdx,
}

struct Lowerer<'a> {
    units: &'a [SourceUnit],
    trees: &'a [Tree],
    keys: Vec<ArtifactKey>,
    program: Program,
    sib: SourceInfoBuilder,

    // ---- declarations (filled by `collect`) ----
    /// Free functions by lowercased qualified name.
    functions: HashMap<String, FunctionIdx>,
    /// Types by lowercased qualified name.
    classes: BTreeMap<String, ClassInfo>,
    /// The `use` imports of each file (by unit) and namespace in it.
    imports: HashMap<(usize, String), Imports>,
    /// Every lowercased method name some type declares with a body.
    method_names: HashSet<String>,
    /// Each type's direct subtypes (classes extending it, implementing it or using it), by
    /// lowercased name.
    subtypes: HashMap<String, Vec<String>>,
    signatures: HashMap<FunctionIdx, Signature>,
    /// The simple name each function's definition wrote, and its declaring class.
    simple_names: HashMap<FunctionIdx, (String, Option<String>)>,
    used_names: HashSet<String>,
    renamed: usize,
    /// Names some function reaches as globals (`global $x`, `$GLOBALS['x']`).
    global_names: BTreeSet<String>,
    work: Vec<Work<'a>>,
    /// Called names no definition claims, with the widest argument count passed.
    externals: BTreeMap<String, usize>,
    /// Node kinds the lowering does not handle, with how many were counted
    /// ([`Lowerer::lower_unhandled`]).
    unhandled: BTreeMap<&'static str, usize>,
    /// How many unhandled nodes enclose the node being lowered.
    unhandled_depth: usize,
    /// For each instance property name, the classes of the objects the import writes to it, or
    /// `None` when some write may store anything else ([`Lowerer::infer_property_classes`]).
    property_writes: HashMap<String, Option<BTreeSet<KnownClass>>>,
    /// Classes some of whose objects may have a property written under a computed name.
    dynamic_property_classes: HashSet<String>,
    /// Writes to a whole superglobal (`$_POST = ...`), which are dropped.
    whole_global_writes: usize,

    // ---- per-function state ----
    unit: usize,
    fidx: FunctionIdx,
    cur: Option<BasicBlockIdx>,
    temp_counter: usize,
    bindings: HashMap<String, Binding>,
    is_main: bool,
    /// In top-level code, the names in `global_names` the file itself names, which it re-reads
    /// after each call.
    main_globals: Vec<String>,
    class: Option<String>,
    this: Option<ParameterIdx>,
    /// The classes each local is known to hold ([`Lowerer::local_classes`]).
    known_locals: HashMap<String, Vec<KnownClass>>,
    namespace: String,
    loops: Vec<(BasicBlockIdx, BasicBlockIdx)>,
    tries: Vec<TryFrame>,
    by_ref_params: Vec<(ParameterIdx, String)>,
    /// The places each local is bound to by a reference assignment ([`Lowerer::bind_reference`]).
    references: HashMap<VariableRef, Vec<Node<'a>>>,
    /// The locals whose write [`Lowerer::store`] is passing on to their references.
    writing_references: Vec<VariableRef>,
}

impl<'a> Lowerer<'a> {
    fn new(units: &'a [SourceUnit], trees: &'a [Tree]) -> Self {
        let keys = units
            .iter()
            .map(|u| ArtifactKey {
                path: u.path.to_string_lossy().into_owned(),
                sub_artifact_id: 0,
                hash: Vec::new(),
                encoding: source_info::ArtifactEncoding::Utf8,
            })
            .collect();
        Self {
            units,
            trees,
            keys,
            program: Program::default(),
            sib: SourceInfoBuilder::new(ArtifactMetadata::new()),
            functions: HashMap::new(),
            classes: BTreeMap::new(),
            imports: HashMap::new(),
            method_names: HashSet::new(),
            subtypes: HashMap::new(),
            signatures: HashMap::new(),
            simple_names: HashMap::new(),
            used_names: HashSet::new(),
            renamed: 0,
            global_names: BTreeSet::new(),
            work: Vec::new(),
            externals: BTreeMap::new(),
            unhandled: BTreeMap::new(),
            unhandled_depth: 0,
            property_writes: HashMap::new(),
            dynamic_property_classes: HashSet::new(),
            whole_global_writes: 0,
            unit: 0,
            fidx: FunctionIdx::new(0),
            cur: None,
            temp_counter: 0,
            bindings: HashMap::new(),
            is_main: false,
            main_globals: Vec::new(),
            class: None,
            this: None,
            known_locals: HashMap::new(),
            namespace: String::new(),
            loops: Vec::new(),
            tries: Vec::new(),
            by_ref_params: Vec::new(),
            references: HashMap::new(),
            writing_references: Vec::new(),
        }
    }

    fn run(&mut self) {
        for unit in 0..self.units.len() {
            self.unit = unit;
            let root = self.trees[unit].root_node();
            let main = self.new_named_function(format!("__php_main__::{}", self.units[unit].rel));
            self.simple_names
                .insert(main, ("__php_main__".to_string(), None));
            self.work.push(Work {
                fidx: main,
                unit,
                node: root,
                namespace: String::new(),
                kind: BodyKind::Main,
            });
            self.collect(root, String::new(), None);
        }
        for (key, info) in &self.classes {
            for p in &info.parents {
                self.subtypes
                    .entry(p.clone())
                    .or_default()
                    .push(key.clone());
            }
        }
        self.infer_property_classes();
        // Closures are found while lowering, and pushed onto `work` behind everything else.
        let mut i = 0;
        while i < self.work.len() {
            let w = self.work[i].clone();
            self.lower_function(&w);
            i += 1;
        }
        self.declare_externals();
        log::info!("php: parsed {} .php file(s)", self.units.len());
        if self.renamed > 0 {
            log::warn!(
                "php: {} definition(s) reused a name already defined and were renamed",
                self.renamed
            );
        }
    }

    /// The import's [`SYNTAX_NOT_LOWERED`] notifications: the node kinds lowered for their
    /// operands only, and the writes to a whole superglobal dropped.
    fn notifications(&self) -> Notifications {
        let mut out = Notifications::default();
        out.push_syntax_not_lowered(self.unhandled.iter().map(|(k, n)| (*k, *n)));
        if self.whole_global_writes > 0 {
            log::warn!(
                "php: {} write(s) to a whole superglobal dropped",
                self.whole_global_writes
            );
            out.push(
                &SYNTAX_NOT_LOWERED,
                "wholeGlobalWrites",
                Level::Warning,
                vec![self.whole_global_writes.to_string()],
                [(
                    "count".to_string(),
                    serde_json::json!(self.whole_global_writes),
                )]
                .into(),
            );
        }
        out
    }

    // ------------------------------------------------------------------
    // Declarations
    // ------------------------------------------------------------------

    fn src(&self) -> &'a str {
        self.units[self.unit].source.as_str()
    }

    fn text(&self, node: Node<'_>) -> &'a str {
        node.utf8_text(self.src().as_bytes()).unwrap_or("")
    }

    /// Adds the name of every variable under `node` to `out`, outside the functions and types it
    /// declares (closures' captures are the enclosing code's variables, so they count).
    fn variable_names(&self, node: Node<'_>, out: &mut BTreeSet<String>) {
        match node.kind() {
            "variable_name" => {
                out.insert(self.var_name(node).to_string());
            }
            "function_definition" => return,
            k if is_type_declaration(k) => return,
            _ => {}
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.variable_names(child, out);
        }
    }

    /// A `$name` without its `$`.
    fn var_name(&self, node: Node<'_>) -> &'a str {
        let t = self.text(node);
        t.strip_prefix('$').unwrap_or(t)
    }

    fn qualify(namespace: &str, name: &str) -> String {
        if let Some(abs) = name.strip_prefix('\\') {
            abs.to_string()
        } else if namespace.is_empty() {
            name.to_string()
        } else {
            format!("{namespace}\\{name}")
        }
    }

    /// The imports of `namespace` in the file being read.
    fn imports_of(&self, namespace: &str) -> Option<&Imports> {
        self.imports.get(&(self.unit, namespace.to_string()))
    }

    /// The qualified name a class reference `name` written in `namespace` denotes: its first
    /// segment replaced by what a `use` imports under that alias, else qualified by `namespace`.
    fn qualify_class(&self, namespace: &str, name: &str) -> String {
        if !name.starts_with('\\') {
            let (first, rest) = match name.split_once('\\') {
                Some((first, rest)) => (first, Some(rest)),
                None => (name, None),
            };
            if let Some(fq) = self
                .imports_of(namespace)
                .and_then(|i| i.classes.get(&first.to_lowercase()))
            {
                return match rest {
                    Some(rest) => format!("{fq}\\{rest}"),
                    None => fq.clone(),
                };
            }
        }
        Self::qualify(namespace, name)
    }

    /// Records the classes, namespaces and functions a `use` declaration imports into
    /// `namespace`. Imported constants are not recorded.
    fn collect_imports(&mut self, decl: Node<'a>, namespace: &str) {
        let kind_of = |n: Node<'_>| {
            n.child_by_field_name("type")
                .map(|t| self.text(t).to_lowercase())
        };
        let decl_kind = kind_of(decl);
        // `use A\{B, C}` names the prefix `A` once, for every clause in the group.
        let prefix = named_of(decl)
            .into_iter()
            .find(|n| n.kind() == "namespace_name")
            .map(|n| self.text(n).trim_matches('\\'));
        let clauses = decl
            .child_by_field_name("body")
            .map_or_else(|| named_of(decl), named_of);
        let mut imported = Vec::new();
        for clause in clauses {
            if clause.kind() != "namespace_use_clause" {
                continue;
            }
            let kind = kind_of(clause).or(decl_kind.clone());
            let Some(target) = nth_named(clause, 0) else {
                continue;
            };
            let target = self.text(target).trim_start_matches('\\');
            let fq = match prefix {
                Some(p) => format!("{p}\\{target}"),
                None => target.to_string(),
            };
            let alias = match clause.child_by_field_name("alias") {
                Some(a) => self.text(a).to_string(),
                None => fq.rsplit('\\').next().unwrap_or_default().to_string(),
            };
            imported.push((kind, alias.to_lowercase(), fq));
        }
        let imports = self
            .imports
            .entry((self.unit, namespace.to_string()))
            .or_default();
        for (kind, alias, fq) in imported {
            match kind.as_deref() {
                Some("const") => {}
                Some("function") => {
                    imports.functions.insert(alias, fq);
                }
                _ => {
                    imports.classes.insert(alias, fq);
                }
            }
        }
    }

    /// Allocates a function named `base`, or `base%N` if `base` is taken.
    fn new_named_function(&mut self, base: String) -> FunctionIdx {
        let name = if self.used_names.contains(&base) {
            self.renamed += 1;
            log::debug!("php: renaming a second definition of {base}");
            (1..)
                .map(|i| format!("{base}%{i}"))
                .find(|c| !self.used_names.contains(c))
                .expect("some suffix is free")
        } else {
            base
        };
        let fidx = self.program.new_function();
        self.program[fidx].name = name.clone();
        self.program[fidx].set_return_type(ReturnType { arity: 1 });
        self.used_names.insert(name);
        fidx
    }

    /// Records every declaration under `node`: functions, types and their methods, and the names
    /// functions reach as globals.
    fn collect(&mut self, node: Node<'a>, mut namespace: String, class: Option<String>) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "namespace_definition" => {
                    let name = child
                        .child_by_field_name("name")
                        .map(|n| self.text(n).to_string())
                        .unwrap_or_default();
                    match child.child_by_field_name("body") {
                        // `namespace N { ... }` scopes its body.
                        Some(body) => self.collect(body, name, class.clone()),
                        // `namespace N;` scopes the rest of the file.
                        None => namespace = name,
                    }
                }
                "namespace_use_declaration" => self.collect_imports(child, &namespace),
                kind if is_type_declaration(kind) => {
                    let name = child
                        .child_by_field_name("name")
                        .map(|n| self.text(n).to_string())
                        .unwrap_or_default();
                    let fq = Self::qualify(&namespace, &name);
                    let mut parents = Vec::new();
                    let mut extends: Option<String> = None;
                    for c in named_of(child) {
                        if matches!(c.kind(), "base_clause" | "class_interface_clause") {
                            for n in named_of(c) {
                                if matches!(n.kind(), "name" | "qualified_name") {
                                    if c.kind() == "base_clause" && extends.is_none() {
                                        extends = Some(
                                            self.qualify_class(&namespace, self.text(n))
                                                .to_lowercase(),
                                        );
                                    }
                                    parents.push(
                                        self.qualify_class(&namespace, self.text(n)).to_lowercase(),
                                    );
                                }
                            }
                        }
                    }
                    if let Some(body) = child.child_by_field_name("body") {
                        for member in named_of(body) {
                            if member.kind() == "use_declaration" {
                                for n in named_of(member) {
                                    if matches!(n.kind(), "name" | "qualified_name") {
                                        parents.push(
                                            self.qualify_class(&namespace, self.text(n))
                                                .to_lowercase(),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    let key = fq.to_lowercase();
                    let concrete = kind == "enum_declaration"
                        || (kind == "class_declaration"
                            && !named_of(child)
                                .iter()
                                .any(|m| m.kind() == "abstract_modifier"));
                    let info = self.classes.entry(key.clone()).or_default();
                    info.fq = fq;
                    info.parents.extend(parents);
                    info.extends = info.extends.take().or(extends);
                    info.concrete |= concrete;
                    if let Some(body) = child.child_by_field_name("body") {
                        self.collect(body, namespace.clone(), Some(key));
                    }
                }
                "method_declaration" => {
                    let Some(cls) = class.clone() else { continue };
                    let Some(body) = child.child_by_field_name("body") else {
                        // Abstract and interface methods have no body to dispatch to.
                        continue;
                    };
                    let _ = body;
                    let name = child
                        .child_by_field_name("name")
                        .map(|n| self.text(n).to_string())
                        .unwrap_or_default();
                    let is_static = named_of(child)
                        .iter()
                        .any(|m| m.kind() == "static_modifier");
                    if name.eq_ignore_ascii_case("__construct") {
                        for p in self.param_nodes(child) {
                            if p.kind() == "property_promotion_parameter" {
                                let ty = p.child_by_field_name("type");
                                let name = p.child_by_field_name("name");
                                self.declare_property(&cls, &namespace, name, ty);
                            }
                        }
                    }
                    let cls_fq = self.classes[&cls].fq.clone();
                    let fidx = self.new_named_function(format!("{cls_fq}::{name}"));
                    let sig = self.signature_of(child, !is_static);
                    self.signatures.insert(fidx, sig);
                    self.simple_names
                        .insert(fidx, (name.clone(), Some(cls_fq.clone())));
                    self.method_names.insert(name.to_lowercase());
                    self.classes
                        .get_mut(&cls)
                        .expect("collected above")
                        .methods
                        .insert(name.to_lowercase(), MethodInfo { fidx, is_static });
                    self.work.push(Work {
                        fidx,
                        unit: self.unit,
                        node: child,
                        namespace: namespace.clone(),
                        kind: BodyKind::Function {
                            class: Some(cls),
                            is_static,
                        },
                    });
                    self.collect_globals(child);
                }
                "property_declaration" => {
                    let Some(cls) = class.as_deref() else {
                        continue;
                    };
                    if !named_of(child)
                        .iter()
                        .any(|m| m.kind() == "static_modifier")
                    {
                        let ty = child.child_by_field_name("type");
                        let hooked = named_of(child)
                            .iter()
                            .any(|c| c.kind() == "property_hook_list");
                        for element in named_of(child) {
                            if element.kind() == "property_element" {
                                let name = element.child_by_field_name("name");
                                // Hooks may store or return anything, and a constant may be an
                                // enum case, an object.
                                if let Some(name) = name
                                    && (hooked
                                        || element
                                            .child_by_field_name("default_value")
                                            .is_some_and(names_a_constant))
                                {
                                    self.property_writes
                                        .insert(self.var_name(name).to_string(), None);
                                }
                                self.declare_property(cls, &namespace, name, ty);
                            }
                        }
                    }
                }
                "function_definition" => {
                    let name = child
                        .child_by_field_name("name")
                        .map(|n| self.text(n).to_string())
                        .unwrap_or_default();
                    let fq = Self::qualify(&namespace, &name);
                    let fidx = self.new_named_function(fq.clone());
                    let sig = self.signature_of(child, false);
                    self.signatures.insert(fidx, sig);
                    self.simple_names.insert(fidx, (name, None));
                    self.functions.entry(fq.to_lowercase()).or_insert(fidx);
                    self.work.push(Work {
                        fidx,
                        unit: self.unit,
                        node: child,
                        namespace: namespace.clone(),
                        kind: BodyKind::Function {
                            class: None,
                            is_static: false,
                        },
                    });
                    self.collect_globals(child);
                    // A function declared inside another is still a global declaration.
                    if let Some(body) = child.child_by_field_name("body") {
                        self.collect(body, namespace.clone(), class.clone());
                    }
                }
                _ => {
                    if !named_of(child).is_empty() {
                        self.collect(child, namespace.clone(), class.clone());
                    }
                }
            }
        }
    }

    /// Records the names `decl`'s body reaches as globals.
    fn collect_globals(&mut self, decl: Node<'a>) {
        let mut stack = vec![decl];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "global_declaration" => {
                    for v in named_of(n) {
                        if v.kind() == "variable_name" {
                            self.global_names.insert(self.var_name(v).to_string());
                        }
                    }
                }
                "subscript_expression" => {
                    if let (Some(obj), Some(idx)) = (nth_named(n, 0), nth_named(n, 1))
                        && obj.kind() == "variable_name"
                        && self.var_name(obj) == GLOBALS
                        && let Some(key) = self.string_literal(idx)
                    {
                        self.global_names.insert(key);
                    }
                }
                _ => {}
            }
            stack.extend(named_of(n));
        }
    }

    /// Records the classes the instance property `name` of `class` is declared (`ty`) to hold.
    fn declare_property(
        &mut self,
        class: &str,
        namespace: &str,
        name: Option<Node<'a>>,
        ty: Option<Node<'a>>,
    ) {
        let (Some(name), Some(ty)) = (name, ty) else {
            return;
        };
        let name = self.var_name(name).to_string();
        if let Some(known) = self.type_classes(ty, namespace, Some(class))
            && let Some(info) = self.classes.get_mut(class)
        {
            info.property_classes.insert(name, known);
        }
    }

    /// The classes a value of the declared type `ty` may be, or `None` when the type admits an
    /// object of any class (`object`, `mixed`, an intersection type) or no object at all. A
    /// scalar member of a union (`C|false`) cannot receive a method call, so it is left out.
    /// `class` is the type declaring `ty`, which `self` and `parent` name.
    fn type_classes(
        &self,
        ty: Node<'_>,
        namespace: &str,
        class: Option<&str>,
    ) -> Option<Vec<KnownClass>> {
        let mut out = Vec::new();
        self.add_type_classes(ty, namespace, class, &mut out)?;
        (!out.is_empty()).then_some(out)
    }

    fn add_type_classes(
        &self,
        ty: Node<'_>,
        namespace: &str,
        class: Option<&str>,
        out: &mut Vec<KnownClass>,
    ) -> Option<()> {
        match ty.kind() {
            "named_type" => {
                let text = self.text(ty).trim();
                let class = match text.to_lowercase().as_str() {
                    "self" | "static" => class?.to_string(),
                    "parent" => self.classes.get(class?)?.extends.clone()?,
                    _ => self.qualify_class(namespace, text).to_lowercase(),
                };
                out.push(KnownClass {
                    class,
                    or_subclass: true,
                });
            }
            "optional_type" | "union_type" => {
                for t in named_of(ty) {
                    self.add_type_classes(t, namespace, class, out)?;
                }
            }
            "primitive_type" => {
                let name = self.text(ty).trim().to_lowercase();
                if matches!(name.as_str(), "mixed" | "object" | "iterable" | "callable") {
                    return None;
                }
            }
            _ => return None,
        }
        Some(())
    }

    /// The parameter shape of a function, method or closure node.
    fn signature_of(&self, decl: Node<'a>, has_this: bool) -> Signature {
        let mut sig = Signature {
            has_this,
            ..Default::default()
        };
        for p in self.param_nodes(decl) {
            let name = p
                .child_by_field_name("name")
                .map(|n| self.var_name(n).to_string())
                .unwrap_or_default();
            let i = sig.names.len();
            if named_of(p).iter().any(|c| c.kind() == "reference_modifier")
                || self.text(p).trim_start().starts_with('&')
            {
                sig.by_ref.push(i);
            }
            if p.kind() == "variadic_parameter" {
                sig.variadic = Some(i);
            }
            sig.names.push(name);
        }
        // A body that reads `func_get_args()` takes any number of arguments: give it a trailing
        // variadic parameter to receive the ones it does not declare.
        if sig.variadic.is_none()
            && decl
                .child_by_field_name("body")
                .is_some_and(|b| self.calls_func_get_args(b))
        {
            sig.variadic = Some(sig.names.len());
            sig.names.push("%args".to_string());
        }
        sig
    }

    /// Whether `body` calls `func_get_args()`, not counting nested closures and functions.
    fn calls_func_get_args(&self, body: Node<'a>) -> bool {
        let mut stack = vec![body];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "function_definition" | "anonymous_function" | "arrow_function" => continue,
                "function_call_expression"
                    if n.child_by_field_name("function")
                        .is_some_and(|f| self.text(f).eq_ignore_ascii_case("func_get_args")) =>
                {
                    return true;
                }
                _ => stack.extend(named_of(n)),
            }
        }
        false
    }

    fn param_nodes(&self, decl: Node<'a>) -> Vec<Node<'a>> {
        decl.child_by_field_name("parameters")
            .map(|ps| {
                named_of(ps)
                    .into_iter()
                    .filter(|p| {
                        matches!(
                            p.kind(),
                            "simple_parameter"
                                | "variadic_parameter"
                                | "property_promotion_parameter"
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Declares a body-less function for every called name nothing defines. A call that names a
    /// definition the lowering did not resolve to calls that definition.
    fn declare_externals(&mut self) {
        let externals = std::mem::take(&mut self.externals);
        let defined: HashSet<String> = self
            .program
            .functions
            .iter()
            .map(|f| f.name.clone())
            .collect();
        for (name, argc) in &externals {
            if defined.contains(name) {
                continue;
            }
            let fidx = self.program.new_function();
            self.program[fidx].name = name.clone();
            self.program[fidx].set_return_type(ReturnType { arity: 1 });
            for _ in 0..*argc {
                self.program[fidx]
                    .params
                    .parameters
                    .push(ParameterType::SharedFields);
            }
            let simple = name.rsplit(['\\', ':']).next().unwrap_or(name).to_string();
            self.simple_names.insert(fidx, (simple, None));
        }
        self.externals = externals;
    }

    fn build_vmt(&mut self) -> VirtualMethodTable {
        let mut methods: Vec<(Symbol, Symbol, Symbol)> = Vec::new();
        let mut hierarchy: hashbrown::HashMap<Symbol, SmallVec<[Symbol; 2]>> =
            hashbrown::HashMap::new();
        for (key, info) in &self.classes {
            let cls = Symbol::from(info.fq.as_str());
            for (m, mi) in &info.methods {
                methods.push((
                    cls.clone(),
                    Symbol::from(m.as_str()),
                    Symbol::from(self.program[mi.fidx].name.as_str()),
                ));
            }
            let parents: SmallVec<[Symbol; 2]> = info
                .parents
                .iter()
                .map(|p| {
                    Symbol::from(
                        self.classes
                            .get(p)
                            .map(|c| c.fq.as_str())
                            .unwrap_or(p.as_str()),
                    )
                })
                .collect();
            if !parents.is_empty() {
                hierarchy.insert(cls, parents);
            }
            let _ = key;
        }
        methods.sort_unstable();
        let mut names: Vec<FunctionNames> = self
            .program
            .functions
            .iter_enumerated()
            .map(|(fidx, f)| {
                let (simple, parent) = self
                    .simple_names
                    .get(&fidx)
                    .cloned()
                    .unwrap_or_else(|| (f.name.clone(), None));
                let names = FunctionNames::new(f.name.as_str(), simple.as_str());
                match parent {
                    Some(p) => names.with_parent(p.as_str()),
                    None => names,
                }
            })
            .collect();
        names.sort_by(|a, b| a.fq.cmp(&b.fq));
        VirtualMethodTable {
            names,
            dispatch: Dispatch::Lua { methods, hierarchy },
        }
    }

    // ------------------------------------------------------------------
    // Functions
    // ------------------------------------------------------------------

    /// Sets the per-function state that says what names mean in the body of `w`.
    fn enter(&mut self, w: &Work<'a>) {
        self.unit = w.unit;
        self.fidx = w.fidx;
        self.bindings = HashMap::new();
        self.namespace = w.namespace.clone();
        self.is_main = matches!(w.kind, BodyKind::Main);
        self.main_globals = if self.is_main {
            let mut named = BTreeSet::new();
            self.variable_names(w.node, &mut named);
            named.intersection(&self.global_names).cloned().collect()
        } else {
            Vec::new()
        };
        self.class = match &w.kind {
            BodyKind::Main => None,
            BodyKind::Function { class, .. } | BodyKind::Closure { class, .. } => class.clone(),
        };
        let has_this = match &w.kind {
            BodyKind::Function { class, is_static } => class.is_some() && !is_static,
            BodyKind::Closure { has_this, .. } => *has_this,
            BodyKind::Main => false,
        };
        self.this = has_this.then(|| ParameterIdx::new(0));
    }

    fn lower_function(&mut self, w: &Work<'a>) {
        self.enter(w);
        self.temp_counter = 0;
        self.loops = Vec::new();
        self.tries = Vec::new();
        self.by_ref_params = Vec::new();
        self.references = HashMap::new();
        let entry = self.new_block();
        self.cur = Some(entry);

        if self.this.is_some() {
            self.program[self.fidx]
                .params
                .parameters
                .push(ParameterType::SharedFields);
        }
        if let BodyKind::Closure { captures, .. } = &w.kind {
            let g = self.closure_global(w.fidx);
            for name in captures {
                self.bindings.insert(
                    name.clone(),
                    Binding::Global(AccessPath::new(g.clone(), [PathSegment::field(name)])),
                );
            }
        }
        self.known_locals = self.local_classes(w);
        if !self.is_main {
            self.lower_params(w.node);
        }

        match &w.kind {
            BodyKind::Closure { arrow: true, .. } => {
                if let Some(body) = w.node.child_by_field_name("body") {
                    let v = self.eval(body);
                    self.ret(Some(v), body);
                }
            }
            BodyKind::Main => self.lower_stmts(w.node),
            _ => {
                if let Some(body) = w.node.child_by_field_name("body") {
                    self.lower_stmts(body);
                }
            }
        }
        if self.cur.is_some() {
            self.ret(None, w.node);
        }
        // Blocks left without a terminator are unreachable continuations; close them.
        let n = self.program[self.fidx].blocks.len();
        for i in 0..n {
            let b = BasicBlockIdx::new(i);
            if self.program[self.fidx][b].terminator.is_none() {
                self.program[self.fidx][b].terminator =
                    Some(Terminator::new_kind(TerminatorKind::Return {
                        args: vec![empty_exp()].into(),
                    }));
            }
        }
    }

    /// Declares the parameters of the function being lowered and binds each to a local.
    fn lower_params(&mut self, decl: Node<'a>) {
        let sig = self.signatures.get(&self.fidx).cloned().unwrap_or_else(|| {
            let s = self.signature_of(decl, self.this.is_some());
            self.signatures.insert(self.fidx, s.clone());
            s
        });
        let offset = usize::from(sig.has_this);
        let params = self.param_nodes(decl);
        for (i, name) in sig.names.iter().enumerate() {
            let pidx = ParameterIdx::new(i + offset);
            self.program[self.fidx]
                .params
                .parameters
                .push(ParameterType::SharedFields);
            let node = params.get(i).copied().unwrap_or(decl);
            let local = self.local_ref(name);
            let mut src = AccessPath::from(VariableRef::new_parameter(pidx));
            if sig.by_ref.contains(&i) {
                src.push(PathSegment::field(REF_FIELD));
                self.by_ref_params.push((pidx, name.clone()));
            }
            self.emit(StatementKind::assign(local.clone(), [Exp::from(src)]), node);
            // `function __construct(private $p)` also sets the property.
            if node.kind() == "property_promotion_parameter"
                && let Some(this) = self.this
            {
                let dest =
                    AccessPath::new(VariableRef::new_parameter(this), [PathSegment::field(name)]);
                self.emit(
                    StatementKind::assign(dest, [Exp::variable(local.clone())]),
                    node,
                );
            }
        }
    }

    /// Ends the current block with a return of `value`, writing by-reference parameters back.
    fn ret(&mut self, value: Option<Exp>, node: Node<'a>) {
        for (pidx, name) in self.by_ref_params.clone() {
            let local = self.local_ref(&name);
            let dest = AccessPath::new(
                VariableRef::new_parameter(pidx),
                [PathSegment::field(REF_FIELD)],
            );
            self.emit(
                StatementKind::assign(dest, [Exp::variable(local.clone())]),
                node,
            );
        }
        let blk = self.blk();
        let span = self.span(node);
        self.program[self.fidx][blk].terminator = Some(Terminator::new(
            TerminatorKind::Return {
                args: vec![value.unwrap_or_else(empty_exp)].into(),
            },
            span,
        ));
        self.cur = None;
    }

    /// Ends the current block (if any) with [`TerminatorKind::Unreachable`].
    fn unreachable(&mut self, node: Node<'a>) {
        if let Some(b) = self.cur {
            let span = self.span(node);
            self.program[self.fidx][b].terminator =
                Some(Terminator::new(TerminatorKind::Unreachable, span));
        }
        self.cur = None;
    }

    // ------------------------------------------------------------------
    // Blocks
    // ------------------------------------------------------------------

    fn new_block(&mut self) -> BasicBlockIdx {
        self.program[self.fidx]
            .blocks
            .blocks_mut()
            .push(BasicBlockData::new(None))
    }

    /// The current block. After a `return`, `break` or `throw` there is none, and code that
    /// follows (unreachable) goes into a fresh block.
    fn blk(&mut self) -> BasicBlockIdx {
        match self.cur {
            Some(b) => b,
            None => {
                let b = self.new_block();
                self.cur = Some(b);
                b
            }
        }
    }

    /// Ends the current block (if any) with a jump to `targets`.
    fn goto(&mut self, targets: &[BasicBlockIdx], node: Node<'a>) {
        if let Some(b) = self.cur {
            let span = self.span(node);
            self.program[self.fidx][b].terminator = Some(Terminator::new(
                TerminatorKind::Goto {
                    targets: targets.to_vec().into(),
                },
                span,
            ));
        }
        self.cur = None;
    }

    fn emit(&mut self, kind: StatementKind, node: Node<'_>) {
        let span = self.span(node);
        let blk = self.blk();
        self.program[self.fidx][blk].push_back(Statement::new(kind, span));
    }

    fn span(&mut self, node: Node<'_>) -> SourceInfo {
        let start = node.start_byte() as u32;
        let len = (node.end_byte() - node.start_byte()) as u32;
        let key = self.keys[self.unit].clone();
        SourceInfo::new(self.sib.span_for(key, start, SpanLen::ByteLen(len)))
    }

    fn local_ref(&mut self, name: &str) -> VariableRef {
        let fidx = self.fidx;
        VariableRef::new_local_idx(self.program[fidx].locals.get_or_intern(name))
    }

    fn fresh_temp(&mut self) -> VariableRef {
        let n = self.temp_counter;
        self.temp_counter += 1;
        self.local_ref(&format!("%t{n}"))
    }

    /// The global `name`, declared at `node` on first use. PHP itself declares `$GLOBALS` and
    /// the superglobals, so they have no span.
    fn global_ref(&mut self, name: &str, node: Node<'_>) -> VariableRef {
        if let Some(g) = self.program.global_named(name) {
            return VariableRef::global(g);
        }
        let span = if name == GLOBALS || is_superglobal(name) {
            None
        } else {
            Some(self.span(node).span_id)
        };
        VariableRef::global(self.program.declare_global(name, span))
    }

    fn closure_global(&mut self, closure: FunctionIdx) -> VariableRef {
        let name = self.program[closure].name.clone();
        let node = self.trees[self.unit].root_node();
        self.global_ref(&name, node)
    }

    // ------------------------------------------------------------------
    // Statements
    // ------------------------------------------------------------------

    fn lower_stmts(&mut self, node: Node<'a>) {
        for child in named_of(node) {
            self.lower_stmt(child);
        }
    }

    fn lower_stmt(&mut self, node: Node<'a>) {
        match node.kind() {
            "php_tag"
            | "text_interpolation"
            | "comment"
            | "php_end_tag"
            | "empty_statement"
            | "function_definition"
            | "namespace_use_declaration"
            | "const_declaration"
            | "use_declaration" => {}
            k if is_type_declaration(k) => {}
            "namespace_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                match node.child_by_field_name("body") {
                    Some(body) => {
                        let outer = std::mem::replace(&mut self.namespace, name);
                        self.lower_stmts(body);
                        self.namespace = outer;
                    }
                    None => self.namespace = name,
                }
            }
            "compound_statement" | "declaration_list" | "colon_block" => {
                let saved = self.references.clone();
                self.lower_stmts(node);
                self.references = saved;
            }
            "expression_statement" => {
                for e in named_of(node) {
                    self.eval(e);
                }
            }
            "exit_statement" => {
                let v = nth_named(node, 0)
                    .map(|n| self.eval(n))
                    .unwrap_or_else(empty_exp);
                self.call_named("exit", vec![v], node);
                self.unreachable(node);
            }
            "echo_statement" => {
                for e in named_of(node) {
                    let arg = if e.kind() == "sequence_expression" {
                        named_of(e)
                    } else {
                        vec![e]
                    };
                    for a in arg {
                        let v = self.eval(a);
                        self.call_named("echo", vec![v], node);
                    }
                }
            }
            "unset_statement" => {}
            "return_statement" => {
                let v = nth_named(node, 0).map(|e| self.eval(e));
                self.ret(v, node);
            }
            "if_statement" => self.lower_if(node),
            "while_statement" => {
                let cond = self.new_block();
                let body = self.new_block();
                let exit = self.new_block();
                self.goto(&[cond], node);
                self.cur = Some(cond);
                if let Some(c) = node.child_by_field_name("condition") {
                    self.eval(c);
                }
                self.goto(&[body, exit], node);
                self.cur = Some(body);
                self.loops.push((exit, cond));
                if let Some(b) = node.child_by_field_name("body") {
                    self.lower_stmt(b);
                }
                self.loops.pop();
                self.goto(&[cond], node);
                self.cur = Some(exit);
            }
            "do_statement" => {
                let body = self.new_block();
                let cond = self.new_block();
                let exit = self.new_block();
                self.goto(&[body], node);
                self.cur = Some(body);
                self.loops.push((exit, cond));
                if let Some(b) = node.child_by_field_name("body") {
                    self.lower_stmt(b);
                }
                self.loops.pop();
                self.goto(&[cond], node);
                self.cur = Some(cond);
                if let Some(c) = node.child_by_field_name("condition") {
                    self.eval(c);
                }
                self.goto(&[body, exit], node);
                self.cur = Some(exit);
            }
            "for_statement" => {
                for i in children_by_field(node, "initialize") {
                    self.eval(i);
                }
                let cond = self.new_block();
                let body = self.new_block();
                let update = self.new_block();
                let exit = self.new_block();
                self.goto(&[cond], node);
                self.cur = Some(cond);
                for c in children_by_field(node, "condition") {
                    self.eval(c);
                }
                self.goto(&[body, exit], node);
                self.cur = Some(body);
                self.loops.push((exit, update));
                if let Some(b) = node.child_by_field_name("body") {
                    self.lower_stmt(b);
                }
                self.loops.pop();
                self.goto(&[update], node);
                self.cur = Some(update);
                for u in children_by_field(node, "update") {
                    self.eval(u);
                }
                self.goto(&[cond], node);
                self.cur = Some(exit);
            }
            "foreach_statement" => self.lower_foreach(node),
            "switch_statement" => self.lower_switch(node),
            "break_statement" | "continue_statement" => {
                let depth = nth_named(node, 0)
                    .and_then(|n| self.text(n).trim().parse::<usize>().ok())
                    .unwrap_or(1)
                    .max(1);
                if self.loops.len() >= depth {
                    let (brk, cont) = self.loops[self.loops.len() - depth];
                    let target = if node.kind() == "break_statement" {
                        brk
                    } else {
                        cont
                    };
                    self.goto(&[target], node);
                } else {
                    self.cur = None;
                }
            }
            "try_statement" => self.lower_try(node),
            "global_declaration" => {
                for v in named_of(node) {
                    if v.kind() == "variable_name" {
                        let name = self.var_name(v).to_string();
                        let g = self.global_ref(GLOBALS, v);
                        self.bindings.insert(
                            name.clone(),
                            Binding::Global(AccessPath::new(
                                g.clone(),
                                [PathSegment::field(&name)],
                            )),
                        );
                    }
                }
            }
            "function_static_declaration" => {
                let fname = self.program[self.fidx].name.clone();
                for decl in named_of(node) {
                    if decl.kind() != "static_variable_declaration" {
                        continue;
                    }
                    let Some(name_node) = decl.child_by_field_name("name") else {
                        continue;
                    };
                    let name = self.var_name(name_node).to_string();
                    let g = self.global_ref(&format!("{fname}::static"), decl);
                    let ap = AccessPath::new(g.clone(), [PathSegment::field(&name)]);
                    self.bindings
                        .insert(name.clone(), Binding::Global(ap.clone()));
                    if let Some(value) = decl.child_by_field_name("value") {
                        let v = self.eval(value);
                        self.emit(StatementKind::assign(ap, [v]), decl);
                    }
                }
            }
            kind => {
                // Anything else is evaluated for its effects.
                self.lower_unhandled(kind, |this| {
                    for c in named_of(node) {
                        this.lower_stmt(c);
                    }
                });
            }
        }
    }

    /// Evaluates each of `arms` on a branch of its own, `None` being a branch that evaluates
    /// nothing, and joins them. The value is a temp each evaluated arm assigns.
    fn eval_arms(&mut self, arms: &[Option<Node<'a>>], node: Node<'a>) -> Exp {
        self.blk();
        let blocks: Vec<BasicBlockIdx> = arms.iter().map(|_| self.new_block()).collect();
        let join = self.new_block();
        self.goto(&blocks, node);
        let t = self.fresh_temp();
        for (arm, b) in arms.iter().zip(blocks) {
            self.cur = Some(b);
            if let Some(n) = arm {
                let v = self.eval(*n);
                self.emit(StatementKind::assign(t.clone(), [v]), *n);
            }
            self.goto(&[join], node);
        }
        self.cur = Some(join);
        Exp::variable(t)
    }

    /// Whether evaluating `node` may not return: it holds a call, `exit`, `die` or a `throw`,
    /// outside any closure body.
    fn may_stop(&self, node: Node<'a>) -> bool {
        match node.kind() {
            "function_call_expression"
            | "member_call_expression"
            | "nullsafe_member_call_expression"
            | "scoped_call_expression"
            | "throw_expression"
            | "exit_statement" => true,
            "anonymous_function" | "arrow_function" => false,
            _ => self.is_exit(node) || named_of(node).into_iter().any(|c| self.may_stop(c)),
        }
    }

    /// Whether `node` is `die`, or a call to `die` or `exit`, inside an expression: each stops
    /// the script. The grammar has no `die` keyword: it parses `die;` as a constant and
    /// `die(...)` as a call, and `exit(...)` too where it is not a statement.
    fn is_exit(&self, node: Node<'a>) -> bool {
        match node.kind() {
            "function_call_expression" => node.child_by_field_name("function").is_some_and(|n| {
                n.kind() == "name"
                    && ["die", "exit"]
                        .iter()
                        .any(|s| self.text(n).eq_ignore_ascii_case(s))
            }),
            "name" => self.text(node).eq_ignore_ascii_case("die"),
            _ => false,
        }
    }

    /// Lowers a node of `kind` the lowering does not handle through `lower`, counting it unless
    /// it is a comment or another such node encloses it (its operands are not gaps of their own).
    fn lower_unhandled<R>(&mut self, kind: &str, lower: impl FnOnce(&mut Self) -> R) -> R {
        if self.unhandled_depth == 0 && kind != "comment" {
            // `&'static str` keys: tree-sitter kinds are static strings.
            let kind: &'static str = tree_sitter_kind(kind);
            *self.unhandled.entry(kind).or_default() += 1;
        }
        self.unhandled_depth += 1;
        let r = lower(self);
        self.unhandled_depth -= 1;
        r
    }

    fn lower_if(&mut self, node: Node<'a>) {
        if let Some(c) = node.child_by_field_name("condition") {
            self.eval(c);
        }
        let then_blk = self.new_block();
        let else_blk = self.new_block();
        let join = self.new_block();
        self.goto(&[then_blk, else_blk], node);
        self.cur = Some(then_blk);
        if let Some(b) = node.child_by_field_name("body") {
            self.lower_stmt(b);
        }
        self.goto(&[join], node);
        self.cur = Some(else_blk);
        let alts = children_by_field(node, "alternative");
        if let Some((first, rest)) = alts.split_first() {
            self.lower_else(*first, rest, join);
        }
        self.goto(&[join], node);
        self.cur = Some(join);
    }

    /// Lowers an `elseif`/`else` chain into the current block, ending each arm at `join`.
    fn lower_else(&mut self, clause: Node<'a>, rest: &[Node<'a>], join: BasicBlockIdx) {
        if clause.kind() == "else_if_clause" {
            if let Some(c) = clause.child_by_field_name("condition") {
                self.eval(c);
            }
            let then_blk = self.new_block();
            let else_blk = self.new_block();
            self.goto(&[then_blk, else_blk], clause);
            self.cur = Some(then_blk);
            if let Some(b) = clause.child_by_field_name("body") {
                self.lower_stmt(b);
            }
            self.goto(&[join], clause);
            self.cur = Some(else_blk);
            if let Some((first, rest)) = rest.split_first() {
                self.lower_else(*first, rest, join);
            }
        } else if let Some(b) = clause.child_by_field_name("body") {
            self.lower_stmt(b);
        }
    }

    fn lower_switch(&mut self, node: Node<'a>) {
        if let Some(c) = node.child_by_field_name("condition") {
            self.eval(c);
        }
        let exit = self.new_block();
        let cases: Vec<Node<'a>> = node
            .child_by_field_name("body")
            .map(named_of)
            .unwrap_or_default()
            .into_iter()
            .filter(|c| matches!(c.kind(), "case_statement" | "default_statement"))
            .collect();
        let blocks: Vec<BasicBlockIdx> = cases.iter().map(|_| self.new_block()).collect();
        // Every case can be the one taken, and without a `default` so can none of them.
        let mut targets = blocks.clone();
        if !cases.iter().any(|c| c.kind() == "default_statement") {
            targets.push(exit);
        }
        for c in &cases {
            if let Some(v) = c.child_by_field_name("value") {
                self.eval(v);
            }
        }
        self.goto(&targets, node);
        self.loops.push((exit, exit));
        for (i, c) in cases.iter().enumerate() {
            // A case without `break` falls through into the next.
            if self.cur.is_some() {
                self.goto(&[blocks[i]], *c);
            }
            self.cur = Some(blocks[i]);
            let value = c.child_by_field_name("value");
            for s in named_of(*c) {
                if Some(s) != value {
                    self.lower_stmt(s);
                }
            }
        }
        self.loops.pop();
        self.goto(&[exit], node);
        self.cur = Some(exit);
    }

    fn lower_try(&mut self, node: Node<'a>) {
        let handler = self.new_block();
        let join = self.new_block();
        // The try body can throw anywhere, so the handlers are reachable from its start.
        let body_blk = self.new_block();
        self.goto(&[body_blk, handler], node);
        self.cur = Some(body_blk);
        self.tries.push(TryFrame { handler });
        if let Some(b) = node.child_by_field_name("body") {
            self.lower_stmt(b);
        }
        self.tries.pop();
        // Leaving the body normally can also reach the handlers: a call in it may have thrown.
        self.goto(&[join, handler], node);

        let clauses = named_of(node);
        let catches: Vec<Node<'a>> = clauses
            .iter()
            .copied()
            .filter(|c| c.kind() == "catch_clause")
            .collect();
        let catch_blocks: Vec<BasicBlockIdx> = catches.iter().map(|_| self.new_block()).collect();
        self.cur = Some(handler);
        let mut targets = catch_blocks.clone();
        targets.push(join);
        self.goto(&targets, node);
        for (c, b) in catches.iter().zip(catch_blocks) {
            self.cur = Some(b);
            if let Some(name) = c.child_by_field_name("name") {
                let exc = self.local_ref(EXC_LOCAL);
                let dest = self.place(name);
                self.store(dest, Exp::variable(exc.clone()), name);
            }
            if let Some(body) = c.child_by_field_name("body") {
                self.lower_stmt(body);
            }
            self.goto(&[join], *c);
        }
        self.cur = Some(join);
        if let Some(fin) = clauses.iter().find(|c| c.kind() == "finally_clause")
            && let Some(body) = fin.child_by_field_name("body")
        {
            self.lower_stmt(body);
        }
    }

    fn lower_throw(&mut self, node: Node<'a>) -> Exp {
        let v = nth_named(node, 0)
            .map(|e| self.eval(e))
            .unwrap_or_else(empty_exp);
        let exc = self.local_ref(EXC_LOCAL);
        self.emit(StatementKind::assign(exc.clone(), [v]), node);
        match self.tries.last() {
            Some(frame) => {
                let h = frame.handler;
                self.goto(&[h], node);
            }
            None => self.ret(None, node),
        }
        empty_exp()
    }

    /// `foreach (C as [K =>] V)`: which element `V` takes is unknown, so `V` is both `C`'s
    /// shared element field and the whole collection, and `K` is the collection's `%key`. By
    /// reference (`as &$v`), the body's writes to `V` reach the collection's elements.
    fn lower_foreach(&mut self, node: Node<'a>) {
        let body = node.child_by_field_name("body");
        let header: Vec<Node<'a>> = named_of(node)
            .into_iter()
            .filter(|c| Some(*c) != body)
            .collect();
        let (Some(&coll_node), Some(&target)) = (header.first(), header.get(1)) else {
            return;
        };
        let coll_place = self.place_or_temp(coll_node);
        let cond = self.new_block();
        let body_blk = self.new_block();
        let exit = self.new_block();
        self.goto(&[cond], node);
        self.cur = Some(cond);
        self.goto(&[body_blk, exit], node);
        self.cur = Some(body_blk);

        let (key, value) = if target.kind() == "pair" {
            (nth_named(target, 0), nth_named(target, 1))
        } else {
            (None, Some(target))
        };
        // The value is an element: one at the shared element field, or one under a string key,
        // which only the whole collection reaches.
        let mut elem_path = coll_place.clone();
        elem_path.push(PathSegment::field(ELEMENT_FIELD));
        let elem = self.fresh_temp();
        self.emit(
            StatementKind::assign(
                elem.clone(),
                [Exp::from(elem_path), Exp::from(coll_place.clone())],
            ),
            coll_node,
        );
        let coll = Exp::variable(elem);
        if let Some(k) = key {
            let mut kp = coll_place.clone();
            kp.push(PathSegment::field(KEY_FIELD));
            let kv = self.read(kp, coll_node);
            self.assign_pattern(k, kv);
        }
        let mut by_ref = None;
        if let Some(v) = value {
            let v = if v.kind() == "by_ref" {
                let inner = nth_named(v, 0).unwrap_or(v);
                by_ref = Some(inner);
                inner
            } else {
                v
            };
            self.assign_pattern(v, coll.clone());
        }
        self.loops.push((exit, cond));
        if let Some(b) = body {
            self.lower_stmt(b);
        }
        self.loops.pop();
        if let Some(v) = by_ref {
            let val = self.eval(v);
            let mut elem = coll_place;
            elem.push(PathSegment::field(ELEMENT_FIELD));
            self.store(elem, val, v);
        }
        self.goto(&[cond], node);
        self.cur = Some(exit);
    }

    /// Assigns `value` to a target that may be a destructuring pattern (`[$a, $b]`, `list(...)`).
    fn assign_pattern(&mut self, target: Node<'a>, value: Exp) {
        match target.kind() {
            "list_literal" | "array_creation_expression" => {
                let src = self.spill(value, target);
                for el in named_of(target) {
                    let (key, t) = match el.kind() {
                        "array_element_initializer" | "pair" if named_of(el).len() == 2 => {
                            (nth_named(el, 0), nth_named(el, 1))
                        }
                        "array_element_initializer" | "by_ref" => (None, nth_named(el, 0)),
                        _ => (None, Some(el)),
                    };
                    let Some(t) = t else { continue };
                    let seg = match key {
                        Some(k) => self.key_segment(k),
                        None => PathSegment::field(ELEMENT_FIELD),
                    };
                    let p = AccessPath::new(src.clone(), [seg]);
                    let v = self.read(p, el);
                    self.assign_pattern(t, v);
                }
            }
            // `$a[$k] = v` also keeps `$k`, for a `foreach` over `$a` to bind its key to.
            "subscript_expression"
                if nth_named(target, 1)
                    .is_some_and(|i| i.kind() != "integer" && self.string_literal(i).is_none()) =>
            {
                let (Some(obj), Some(idx)) = (nth_named(target, 0), nth_named(target, 1)) else {
                    return;
                };
                let base = self.place_or_temp(obj);
                let key = self.eval(idx);
                let mut elem = base.clone();
                elem.push(PathSegment::field(ELEMENT_FIELD));
                self.store(elem.clone(), value.clone(), target);
                self.mirror(target, &elem, value);
                let mut key_path = base;
                key_path.push(PathSegment::field(KEY_FIELD));
                self.store(key_path.clone(), key.clone(), target);
                self.mirror(target, &key_path, key);
            }
            k if is_place_kind(k) => {
                let p = self.place(target);
                self.store(p.clone(), value.clone(), target);
                self.mirror(target, &p, value);
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------
    // Places
    // ------------------------------------------------------------------

    /// The access path a place expression denotes, without reading it.
    fn place(&mut self, node: Node<'a>) -> AccessPath {
        match node.kind() {
            "variable_name" => self.var_path(node),
            "member_access_expression" | "nullsafe_member_access_expression" => {
                let mut ap = node
                    .child_by_field_name("object")
                    .map(|o| self.place_or_temp(o))
                    .unwrap_or_else(|| AccessPath::from(self.fresh_temp()));
                if let Some(n) = node.child_by_field_name("name") {
                    let seg = if n.kind() == "name" {
                        PathSegment::field(self.text(n))
                    } else {
                        // `$o->$p`: a computed property name.
                        self.eval(n);
                        PathSegment::field(ELEMENT_FIELD)
                    };
                    ap.push(seg);
                }
                ap
            }
            "scoped_property_access_expression" => {
                let cls = node
                    .child_by_field_name("scope")
                    .map(|s| self.resolve_class(s))
                    .unwrap_or_default();
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.var_name(n).to_string())
                    .unwrap_or_default();
                let g = self.global_ref(&cls, node);
                AccessPath::new(g.clone(), [PathSegment::field(&name)])
            }
            "subscript_expression" => {
                let obj = nth_named(node, 0);
                let idx = nth_named(node, 1);
                // `$GLOBALS['g']` is the global `g`.
                if let Some(o) = obj
                    && o.kind() == "variable_name"
                    && self.var_name(o) == GLOBALS
                {
                    let g = self.global_ref(GLOBALS, o);
                    let seg = match idx {
                        Some(i) => self.key_segment(i),
                        None => PathSegment::field(ELEMENT_FIELD),
                    };
                    return AccessPath::new(g.clone(), [seg]);
                }
                let mut ap = obj
                    .map(|o| self.place_or_temp(o))
                    .unwrap_or_else(|| AccessPath::from(self.fresh_temp()));
                let seg = match idx {
                    Some(i) => self.key_segment(i),
                    None => PathSegment::field(ELEMENT_FIELD),
                };
                ap.push(seg);
                ap
            }
            "parenthesized_expression" => match nth_named(node, 0) {
                Some(inner) => self.place_or_temp(inner),
                None => AccessPath::from(self.fresh_temp()),
            },
            _ => self.place_or_temp(node),
        }
    }

    /// A place for `node`: its own if it is one, else a temporary holding its value.
    fn place_or_temp(&mut self, node: Node<'a>) -> AccessPath {
        if is_place_kind(node.kind()) || node.kind() == "parenthesized_expression" {
            return self.place(node);
        }
        let v = self.eval(node);
        AccessPath::from(self.spill(v, node))
    }

    /// A variable holding `v`: `v`'s own if it is a bare variable, else a fresh temporary.
    fn spill(&mut self, v: Exp, node: Node<'_>) -> VariableRef {
        match v {
            Exp::Path(ap) if ap.is_pathless() => ap.base,
            other => {
                let t = self.fresh_temp();
                self.emit(StatementKind::assign(t.clone(), [other]), node);
                t
            }
        }
    }

    /// The path a `$name` denotes here.
    fn var_path(&mut self, node: Node<'a>) -> AccessPath {
        let name = self.var_name(node);
        if name == "this"
            && let Some(this) = self.this
        {
            return AccessPath::from(VariableRef::new_parameter(this));
        }
        if name == GLOBALS {
            return AccessPath::from(self.global_ref(GLOBALS, node));
        }
        if is_superglobal(name) {
            return AccessPath::from(self.global_ref(name, node));
        }
        if let Some(Binding::Global(ap)) = self.bindings.get(name) {
            return ap.clone();
        }
        AccessPath::from(self.local_ref(name))
    }

    /// The field an array key names: a string literal's contents, or the shared element field.
    fn key_segment(&mut self, key: Node<'a>) -> PathSegment {
        if let Some(s) = self.string_literal(key)
            && !s.is_empty()
        {
            return PathSegment::field(s);
        }
        if key.kind() != "integer" {
            self.eval(key);
        }
        PathSegment::field(ELEMENT_FIELD)
    }

    /// The contents of a string literal with no interpolation.
    fn string_literal(&self, node: Node<'_>) -> Option<String> {
        match node.kind() {
            "string" => Some(
                named_of(node)
                    .iter()
                    .filter(|c| c.kind() == "string_content")
                    .map(|c| self.text(*c))
                    .collect(),
            ),
            "encapsed_string" if named_of(node).iter().all(|c| c.kind() == "string_content") => {
                Some(named_of(node).iter().map(|c| self.text(*c)).collect())
            }
            _ => None,
        }
    }

    /// Reads `ap` into a temporary (or returns it as it is when it is a bare variable).
    fn read(&mut self, ap: AccessPath, node: Node<'_>) -> Exp {
        if ap.is_pathless() {
            return Exp::from(ap);
        }
        let t = self.fresh_temp();
        self.emit(StatementKind::assign(t.clone(), [Exp::from(ap)]), node);
        Exp::variable(t.clone())
    }

    /// Writes `value` to `dest`: a copy to a bare variable, a store to a longer path. A write to a
    /// whole global (`$_POST = ...`) is dropped, since a global is never rebound (G4); its elements
    /// keep what they held. A write to a local bound by reference also writes the places it is
    /// bound to.
    fn store(&mut self, dest: AccessPath, value: Exp, node: Node<'_>) {
        if dest.is_pathless() && dest.base.variable.is_global() {
            self.whole_global_writes += 1;
            return;
        }
        let bound = dest
            .is_pathless()
            .then(|| dest.base.clone())
            .filter(|v| !self.writing_references.contains(v))
            .and_then(|v| Some((self.references.get(&v)?.clone(), v)));
        self.emit(StatementKind::assign(dest, [value.clone()]), node);
        if let Some((places, local)) = bound {
            self.writing_references.push(local);
            for p in places {
                let ap = self.place(p);
                self.store(ap.clone(), value.clone(), node);
                self.mirror(p, &ap, value.clone());
            }
            self.writing_references.pop();
        }
    }

    /// Binds the local `$x` of `$x = &place` to `place`: from here to the end of the enclosing
    /// block, a write to `$x` also writes `place`, and for `$x = &$y` a write to `$y` also writes
    /// `$x`. A write to `place` by any other name does not reach `$x`.
    fn bind_reference(&mut self, left: Node<'a>, right: Node<'a>) {
        if left.kind() != "variable_name" || !is_place_kind(right.kind()) {
            return;
        }
        let local = |this: &mut Self, n: Node<'a>| {
            let ap = this.var_path(n);
            (ap.is_pathless() && !ap.base.variable.is_global()).then_some(ap.base)
        };
        if let Some(x) = local(self, left) {
            self.references.entry(x).or_default().push(right);
        }
        if right.kind() == "variable_name"
            && let Some(y) = local(self, right)
        {
            self.references.entry(y).or_default().push(left);
        }
    }

    /// At top level, an assignment to `$x`, or to an element or property of it (`dest`, the path
    /// `target` denotes), also stores `$GLOBALS.x` at the same path: the global symbol table
    /// every function's `global $x` reads.
    fn mirror(&mut self, target: Node<'a>, dest: &AccessPath, value: Exp) {
        if !self.is_main {
            return;
        }
        let mut root = target;
        while let Some(obj) = match root.kind() {
            "subscript_expression" => nth_named(root, 0),
            "member_access_expression" | "nullsafe_member_access_expression" => {
                root.child_by_field_name("object")
            }
            _ => None,
        } {
            root = obj;
        }
        if root.kind() != "variable_name" {
            return;
        }
        let name = self.var_name(root).to_string();
        if name == "this" || name == GLOBALS || is_superglobal(&name) {
            return;
        }
        if self.bindings.contains_key(&name) {
            return;
        }
        let g = self.global_ref(GLOBALS, root);
        let mut ap = AccessPath::new(g.clone(), [PathSegment::field(&name)]);
        ap.extend(dest.segments.iter().cloned());
        self.store(ap, value, target);
    }

    /// At top level, after a call, re-reads each variable of the file that some function reaches
    /// as a global, since the call may have written it.
    fn reload_globals(&mut self, node: Node<'a>) {
        if self.main_globals.is_empty() {
            return;
        }
        let g = self.global_ref(GLOBALS, node);
        for name in self.main_globals.clone() {
            let local = self.local_ref(&name);
            let src = AccessPath::new(g.clone(), [PathSegment::field(&name)]);
            self.emit(StatementKind::assign(local.clone(), [Exp::from(src)]), node);
        }
    }

    // ------------------------------------------------------------------
    // Expressions
    // ------------------------------------------------------------------

    fn eval(&mut self, node: Node<'a>) -> Exp {
        if self.is_exit(node) {
            if node.kind() == "function_call_expression" {
                self.eval_call(node);
            }
            self.unreachable(node);
            return empty_exp();
        }
        match node.kind() {
            k if is_place_kind(k) => {
                let ap = self.place(node);
                self.read(ap, node)
            }
            "parenthesized_expression" => match nth_named(node, 0) {
                Some(inner) => self.eval(inner),
                None => empty_exp(),
            },
            "string"
            | "integer"
            | "float"
            | "boolean"
            | "null"
            | "name"
            | "qualified_name"
            | "nowdoc"
            | "class_constant_access_expression" => Exp::new_str(self.text(node)),
            "encapsed_string" | "heredoc" | "shell_command_expression" => {
                let mut parts = Vec::new();
                self.interpolated_parts(node, &mut parts);
                if parts.is_empty() {
                    return Exp::new_str(self.text(node));
                }
                let t = self.fresh_temp();
                self.emit(StatementKind::assign(t.clone(), parts), node);
                Exp::variable(t.clone())
            }
            "assignment_expression" | "reference_assignment_expression" => {
                let Some(left) = node.child_by_field_name("left") else {
                    return empty_exp();
                };
                let rhs = node
                    .child_by_field_name("right")
                    .map(|r| self.eval(r))
                    .unwrap_or_else(empty_exp);
                // Keep a value in hand to return: the store's source, read once.
                let rhs = if matches!(&rhs, Exp::Path(ap) if ap.is_pathless()) {
                    rhs
                } else {
                    Exp::variable(self.spill(rhs, node))
                };
                self.assign_pattern(left, rhs.clone());
                if node.kind() == "reference_assignment_expression"
                    && let Some(right) = node.child_by_field_name("right")
                {
                    self.bind_reference(left, right);
                }
                rhs
            }
            "augmented_assignment_expression" => {
                let Some(left) = node.child_by_field_name("left") else {
                    return empty_exp();
                };
                let op = node
                    .child_by_field_name("operator")
                    .map(|o| self.text(o))
                    .unwrap_or("");
                let old = self.eval(left);
                let rhs = node
                    .child_by_field_name("right")
                    .map(|r| self.eval(r))
                    .unwrap_or_else(empty_exp);
                let sources = match op {
                    ".=" | "??=" => [old, rhs],
                    _ => [value_of(old), value_of(rhs)],
                };
                let t = self.fresh_temp();
                self.emit(StatementKind::assign(t.clone(), sources), node);
                let v = Exp::variable(t.clone());
                self.assign_pattern(left, v.clone());
                v
            }
            "update_expression" => {
                if let Some(arg) = node.child_by_field_name("argument").or(nth_named(node, 0)) {
                    let old = self.eval(arg);
                    let t = self.fresh_temp();
                    self.emit(StatementKind::assign(t.clone(), [value_of(old)]), node);
                    self.assign_pattern(arg, Exp::variable(t.clone()));
                    return Exp::variable(t.clone());
                }
                empty_exp()
            }
            "binary_expression" => {
                let op = node
                    .child_by_field_name("operator")
                    .map(|o| self.text(o))
                    .unwrap_or("");
                let left = node
                    .child_by_field_name("left")
                    .map(|n| self.eval(n))
                    .unwrap_or_else(empty_exp);
                let short_circuit = matches!(op, "||" | "&&" | "or" | "and" | "??");
                let right = node
                    .child_by_field_name("right")
                    .map(|n| {
                        if short_circuit && self.may_stop(n) {
                            self.eval_arms(&[Some(n), None], node)
                        } else {
                            self.eval(n)
                        }
                    })
                    .unwrap_or_else(empty_exp);
                let sources = match op {
                    "." | "??" => [left, right],
                    _ => [value_of(left), value_of(right)],
                };
                let t = self.fresh_temp();
                self.emit(StatementKind::assign(t.clone(), sources), node);
                Exp::variable(t.clone())
            }
            "conditional_expression" => {
                let cond = node
                    .child_by_field_name("condition")
                    .map(|n| self.eval(n))
                    .unwrap_or_else(empty_exp);
                let body = node.child_by_field_name("body");
                let alt = node.child_by_field_name("alternative");
                let sources = if [body, alt].into_iter().flatten().any(|n| self.may_stop(n)) {
                    let v = self.eval_arms(&[body, alt], node);
                    match body {
                        Some(_) => [v, empty_exp()],
                        None => [cond, v],
                    }
                } else {
                    let alt = alt.map(|n| self.eval(n)).unwrap_or_else(empty_exp);
                    match body {
                        Some(b) => [self.eval(b), alt],
                        // `a ?: b` is `a` when `a` is truthy.
                        None => [cond, alt],
                    }
                };
                let t = self.fresh_temp();
                self.emit(StatementKind::assign(t.clone(), sources), node);
                Exp::variable(t.clone())
            }
            "unary_op_expression" | "cast_expression" | "error_suppression_expression" => {
                let whole = node.kind() != "unary_op_expression";
                let arg = named_of(node)
                    .into_iter()
                    .rfind(|c| c.kind() != "cast_type")
                    .map(|n| self.eval(n))
                    .unwrap_or_else(empty_exp);
                let t = self.fresh_temp();
                let src = if whole { arg } else { value_of(arg) };
                self.emit(StatementKind::assign(t.clone(), [src]), node);
                Exp::variable(t.clone())
            }
            "clone_expression" => match nth_named(node, 0) {
                Some(n) => {
                    let v = self.eval(n);
                    let t = self.fresh_temp();
                    self.emit(StatementKind::assign(t.clone(), [v]), node);
                    Exp::variable(t.clone())
                }
                None => empty_exp(),
            },
            "array_creation_expression" => self.eval_array(node),
            "anonymous_function" | "arrow_function" => self.eval_closure(node),
            "function_call_expression"
            | "member_call_expression"
            | "nullsafe_member_call_expression"
            | "scoped_call_expression"
            | "object_creation_expression" => self.eval_call(node),
            "print_intrinsic" => {
                let v = nth_named(node, 0)
                    .map(|n| self.eval(n))
                    .unwrap_or_else(empty_exp);
                self.call_named("print", vec![v], node)
            }
            "include_expression"
            | "include_once_expression"
            | "require_expression"
            | "require_once_expression" => {
                let v = nth_named(node, 0)
                    .map(|n| self.eval(n))
                    .unwrap_or_else(empty_exp);
                let name = node.kind().trim_end_matches("_expression").to_string();
                self.call_named(&name, vec![v], node)
            }
            "throw_expression" => self.lower_throw(node),
            "match_expression" => {
                let mut sources = Vec::new();
                if let Some(c) = node.child_by_field_name("condition") {
                    self.eval(c);
                }
                let mut stack = vec![node];
                while let Some(n) = stack.pop() {
                    for c in named_of(n) {
                        match c.kind() {
                            "match_block"
                            | "match_conditional_expression"
                            | "match_default_expression" => stack.push(c),
                            _ => {}
                        }
                    }
                    if let Some(b) = n.child_by_field_name("return_expression") {
                        sources.push(self.eval(b));
                    }
                }
                let t = self.fresh_temp();
                if sources.is_empty() {
                    sources.push(empty_exp());
                }
                self.emit(StatementKind::assign(t.clone(), sources), node);
                Exp::variable(t.clone())
            }
            "sequence_expression" => {
                let mut last = empty_exp();
                for c in named_of(node) {
                    last = self.eval(c);
                }
                last
            }
            kind => {
                // An expression the lowering does not model: evaluate its operands, so the calls
                // and assignments inside still happen, and give it their values.
                let sources: Vec<Exp> = self.lower_unhandled(kind, |this| {
                    named_of(node).into_iter().map(|c| this.eval(c)).collect()
                });
                if sources.is_empty() {
                    return Exp::new_str(self.text(node));
                }
                let t = self.fresh_temp();
                self.emit(StatementKind::assign(t.clone(), sources), node);
                Exp::variable(t.clone())
            }
        }
    }

    /// The values a double-quoted string or heredoc interpolates.
    fn interpolated_parts(&mut self, node: Node<'a>, out: &mut Vec<Exp>) {
        for c in named_of(node) {
            match c.kind() {
                "string_content" | "escape_sequence" | "heredoc_start" | "heredoc_end"
                | "string_value" => {}
                "heredoc_body" => self.interpolated_parts(c, out),
                _ => out.push(self.eval(c)),
            }
        }
    }

    fn eval_array(&mut self, node: Node<'a>) -> Exp {
        let t = self.fresh_temp();
        self.emit(
            StatementKind::assign(t.clone(), [Exp::new_str("array")]),
            node,
        );
        self.fill_array(node, AccessPath::from(t.clone()));
        Exp::variable(t)
    }

    /// Stores the elements of the array literal `node` under `base`. An element that is itself
    /// an array literal is filled in place, at the access path it composes to
    /// (`[['k' => $v]]` stores `$v` at `.[].k`): the index follows a taint only onto access
    /// paths the program names, so a read of the outer array's element (`foreach`, `$a[0]`)
    /// finds `.k` under it only if that path is named.
    fn fill_array(&mut self, node: Node<'a>, base: AccessPath) {
        let at = |seg: PathSegment| {
            let mut ap = base.clone();
            ap.push(seg);
            ap
        };
        for el in named_of(node) {
            if el.kind() != "array_element_initializer" {
                continue;
            }
            let parts = named_of(el);
            match parts.as_slice() {
                [k, v] => {
                    let seg = self.key_segment(*k);
                    let computed = seg == PathSegment::field(ELEMENT_FIELD);
                    self.store_element(at(seg), *v, el);
                    if computed && k.kind() != "integer" {
                        let kv = self.eval(*k);
                        self.store(at(PathSegment::field(KEY_FIELD)), kv, el);
                    }
                }
                [v] if v.kind() == "variadic_unpacking" => {
                    if let Some(inner) = nth_named(*v, 0) {
                        let src = self.place_or_temp(inner);
                        let mut elems = src;
                        elems.push(PathSegment::field(ELEMENT_FIELD));
                        let val = self.read(elems, el);
                        self.store(at(PathSegment::field(ELEMENT_FIELD)), val, el);
                    }
                }
                [v] => self.store_element(at(PathSegment::field(ELEMENT_FIELD)), *v, el),
                _ => {}
            }
        }
    }

    /// Stores the array element `value` at `dest`, filling a nested array literal in place.
    fn store_element(&mut self, dest: AccessPath, value: Node<'a>, el: Node<'a>) {
        if value.kind() == "array_creation_expression" {
            self.fill_array(value, dest);
        } else {
            let val = self.eval(value);
            self.store(dest, val, el);
        }
    }

    /// A closure value: a pointer to a new function, whose captures are stored in its global.
    fn eval_closure(&mut self, node: Node<'a>) -> Exp {
        let pos = node.start_position();
        let name = format!(
            "{{closure}}@{}:{}:{}",
            self.units[self.unit].rel,
            pos.row + 1,
            pos.column + 1
        );
        let fidx = self.new_named_function(name.clone());
        self.simple_names
            .insert(fidx, ("{closure}".to_string(), None));
        let arrow = node.kind() == "arrow_function";
        let is_static = named_of(node).iter().any(|c| c.kind() == "static_modifier");
        let has_this = self.this.is_some() && !is_static;
        let sig = self.signature_of(node, has_this);
        let params: HashSet<String> = sig.names.iter().cloned().collect();
        self.signatures.insert(fidx, sig);

        // `use ($a, &$b)` lists the captures; an arrow function captures what it reads.
        let mut captures: Vec<(String, bool)> = Vec::new();
        if arrow {
            let mut seen = BTreeSet::new();
            if let Some(body) = node.child_by_field_name("body") {
                let mut stack = vec![body];
                while let Some(n) = stack.pop() {
                    if n.kind() == "variable_name" {
                        let v = self.var_name(n).to_string();
                        if !params.contains(&v)
                            && v != "this"
                            && v != GLOBALS
                            && !is_superglobal(&v)
                        {
                            seen.insert(v);
                        }
                    }
                    stack.extend(named_of(n));
                }
            }
            captures.extend(seen.into_iter().map(|v| (v, false)));
        } else {
            for c in named_of(node) {
                if c.kind() != "anonymous_function_use_clause" {
                    continue;
                }
                for v in named_of(c) {
                    match v.kind() {
                        "variable_name" => captures.push((self.var_name(v).to_string(), false)),
                        "by_ref" => {
                            if let Some(inner) = nth_named(v, 0) {
                                captures.push((self.var_name(inner).to_string(), true));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        let g = self.closure_global(fidx);
        for (cap, by_ref) in &captures {
            let slot = AccessPath::new(g.clone(), [PathSegment::field(cap)]);
            let outer = self.var_path_named(cap, node);
            let v = self.read(outer.clone(), node);
            self.store(slot.clone(), v, node);
            if *by_ref {
                // The closure has not run yet; this read stands for "whenever it runs".
                let back = self.read(slot, node);
                self.store(outer, back, node);
            }
        }
        self.work.push(Work {
            fidx,
            unit: self.unit,
            node,
            namespace: self.namespace.clone(),
            kind: BodyKind::Closure {
                class: self.class.clone(),
                captures: captures.into_iter().map(|(c, _)| c).collect(),
                arrow,
                has_this,
            },
        });
        let t = self.fresh_temp();
        self.emit(
            StatementKind::assign(
                t.clone(),
                [Exp::ObjectRef(CallObject::FunctionPtr(name.into()))],
            ),
            node,
        );
        Exp::variable(t.clone())
    }

    /// The path the variable `name` denotes here (as [`Self::var_path`], from a name).
    fn var_path_named(&mut self, name: &str, node: Node<'_>) -> AccessPath {
        if name == "this"
            && let Some(this) = self.this
        {
            return AccessPath::from(VariableRef::new_parameter(this));
        }
        if let Some(Binding::Global(ap)) = self.bindings.get(name) {
            return ap.clone();
        }
        let _ = node;
        AccessPath::from(self.local_ref(name))
    }

    // ------------------------------------------------------------------
    // Calls
    // ------------------------------------------------------------------

    /// The lowercased qualified name a class reference denotes (`self`, `static` and `parent`
    /// resolve against the class being lowered).
    fn resolve_class_key(&mut self, node: Node<'a>) -> String {
        let text = self.text(node).trim();
        match text.to_lowercase().as_str() {
            "self" | "static" => self.class.clone().unwrap_or_default(),
            "parent" => self
                .class
                .as_ref()
                .and_then(|c| self.classes.get(c))
                .and_then(|c| c.extends.clone())
                .unwrap_or_default(),
            _ => self.qualify_class(&self.namespace, text).to_lowercase(),
        }
    }

    /// The qualified name (as declared, when the import declares it) a class reference denotes.
    fn resolve_class(&mut self, node: Node<'a>) -> String {
        let key = self.resolve_class_key(node);
        self.classes.get(&key).map(|c| c.fq.clone()).unwrap_or(key)
    }

    /// Finds method `m` (lowercased) in `class` or its supertypes, in PHP's order: the class's own
    /// methods, then its traits', then those of the class it extends.
    fn find_method(&self, class: &str, m: &str) -> Option<MethodInfo> {
        let mut seen = HashSet::new();
        let mut stack = vec![class.to_string()];
        while let Some(c) = stack.pop() {
            if !seen.insert(c.clone()) {
                continue;
            }
            if let Some(info) = self.classes.get(&c) {
                if let Some(mi) = info.methods.get(m) {
                    return Some(mi.clone());
                }
                // The stack pops the class it extends last.
                stack.extend(info.extends.iter().cloned());
                stack.extend(
                    info.parents
                        .iter()
                        .filter(|p| info.extends.as_ref() != Some(*p))
                        .rev()
                        .cloned(),
                );
            }
        }
        None
    }

    /// The methods a call of `m` (lowercased) runs on a receiver of one of the classes `known`:
    /// for each, the `m` it resolves to and, when a subclass may be the receiver, the `m` each
    /// instantiable subclass resolves to. `None` when the import cannot say: a class it does not
    /// declare, or one that does not resolve `m` itself (it inherits `m` from outside the import,
    /// or handles it in `__call`).
    fn dispatch_targets(&self, known: &[KnownClass], m: &str) -> Option<Vec<FunctionIdx>> {
        let mut out = BTreeSet::new();
        for k in known {
            self.classes.get(&k.class)?;
            if !k.or_subclass {
                out.insert(self.find_method(&k.class, m)?.fidx);
                continue;
            }
            let mut seen = HashSet::new();
            let mut stack = vec![k.class.as_str()];
            while let Some(c) = stack.pop() {
                if !seen.insert(c) {
                    continue;
                }
                if self.classes[c].concrete {
                    out.insert(self.find_method(c, m)?.fidx);
                }
                if let Some(subs) = self.subtypes.get(c) {
                    stack.extend(subs.iter().map(String::as_str));
                }
            }
        }
        (!out.is_empty()).then(|| out.into_iter().collect())
    }

    /// The classes the source says the value of expression `node` is: `$this`, a local
    /// [`Lowerer::local_classes`] knows, `new C`, or a property of a known object whose classes
    /// [`Lowerer::property_classes`] knows.
    fn receiver_classes(&self, node: Node<'a>) -> Option<Vec<KnownClass>> {
        match node.kind() {
            "variable_name" => match self.var_name(node) {
                "this" => {
                    self.this?;
                    Some(vec![KnownClass {
                        class: self.class.clone()?,
                        or_subclass: true,
                    }])
                }
                name if self.bindings.contains_key(name) => None,
                name => self.known_locals.get(name).cloned(),
            },
            "parenthesized_expression" => self.receiver_classes(named_of(node).into_iter().next()?),
            "object_creation_expression" => self.created_classes(node),
            "member_access_expression" | "nullsafe_member_access_expression" => {
                let objects = self.receiver_classes(node.child_by_field_name("object")?)?;
                let name = node.child_by_field_name("name")?;
                if name.kind() != "name" {
                    return None;
                }
                let name = self.text(name);
                let mut out = BTreeSet::new();
                for o in objects {
                    out.extend(self.property_classes(&o, name)?);
                }
                Some(out.into_iter().collect())
            }
            _ => None,
        }
    }

    /// The classes property `name` of an object of class `o` holds: those `o`'s class or a
    /// supertype declares it to hold, else those every write to `name` in the import gives it
    /// ([`Lowerer::infer_property_classes`]), unless the object may be of a class whose properties
    /// change other than by name ([`Lowerer::has_dynamic_properties`]).
    fn property_classes(&self, o: &KnownClass, name: &str) -> Option<Vec<KnownClass>> {
        let mut seen = HashSet::new();
        let mut stack = vec![o.class.as_str()];
        while let Some(c) = stack.pop() {
            if !seen.insert(c) {
                continue;
            }
            let Some(info) = self.classes.get(c) else {
                continue;
            };
            if let Some(known) = info.property_classes.get(name) {
                return Some(known.clone());
            }
            stack.extend(info.parents.iter().map(String::as_str));
        }
        let written = self.property_writes.get(name)?.as_ref()?;
        let mut classes = vec![o.class.as_str()];
        let mut seen: HashSet<&str> = classes.iter().copied().collect();
        let mut i = 0;
        while o.or_subclass && i < classes.len() {
            for s in self.subtypes.get(classes[i]).into_iter().flatten() {
                if seen.insert(s) {
                    classes.push(s);
                }
            }
            i += 1;
        }
        if written.is_empty() || classes.iter().any(|c| self.has_dynamic_properties(c)) {
            return None;
        }
        Some(written.iter().cloned().collect())
    }

    /// Whether an object of exactly `class` may have its properties read or written other than by
    /// name: `class` or a supertype handles them in `__get` or `__set`, or is one of
    /// [`Lowerer::dynamic_property_classes`].
    fn has_dynamic_properties(&self, class: &str) -> bool {
        if self.find_method(class, "__get").is_some() || self.find_method(class, "__set").is_some()
        {
            return true;
        }
        let mut seen = HashSet::new();
        let mut stack = vec![class];
        while let Some(c) = stack.pop() {
            if !seen.insert(c) {
                continue;
            }
            if self.dynamic_property_classes.contains(c) {
                return true;
            }
            if let Some(info) = self.classes.get(c) {
                stack.extend(info.parents.iter().map(String::as_str));
            }
        }
        false
    }

    /// The classes each local of the function `w` lowers is known to hold, whatever the flow: its
    /// declared parameter type, and the class of each `$x = new C(...)` (`$x = null` adds none).
    /// A local written any other way (another assignment, by reference, by `foreach`, `list()`,
    /// `global`, `static` or `catch`, or as a by-reference argument) is not known, nor is any
    /// local of a body that names variables at run time (`$$x`, `extract()`). Neither is a
    /// top-level variable some function reaches as a global, since a call may rebind it.
    fn local_classes(&self, w: &Work<'a>) -> HashMap<String, Vec<KnownClass>> {
        let mut known: HashMap<String, Option<BTreeSet<KnownClass>>> = HashMap::new();
        fn unknown(known: &mut HashMap<String, Option<BTreeSet<KnownClass>>>, name: &str) {
            known.insert(name.to_string(), None);
        }
        fn add(
            known: &mut HashMap<String, Option<BTreeSet<KnownClass>>>,
            name: &str,
            k: KnownClass,
        ) {
            if let Some(set) = known
                .entry(name.to_string())
                .or_insert_with(|| Some(BTreeSet::new()))
            {
                set.insert(k);
            }
        }
        let forget_all = |known: &mut HashMap<String, Option<BTreeSet<KnownClass>>>,
                          n: Node<'a>| {
            let mut names = BTreeSet::new();
            self.variable_names(n, &mut names);
            for name in &names {
                unknown(known, name);
            }
        };
        let class = self.class.as_deref();
        let body = match w.kind {
            BodyKind::Main => {
                for name in &self.main_globals {
                    unknown(&mut known, name);
                }
                Some(w.node)
            }
            _ => {
                for p in self.param_nodes(w.node) {
                    let Some(name) = p.child_by_field_name("name") else {
                        continue;
                    };
                    let name = self.var_name(name);
                    let classes = p
                        .child_by_field_name("type")
                        .filter(|_| p.kind() != "variadic_parameter")
                        .and_then(|t| self.type_classes(t, &self.namespace, class));
                    match classes {
                        Some(classes) => classes.into_iter().for_each(|k| add(&mut known, name, k)),
                        None => unknown(&mut known, name),
                    }
                }
                w.node.child_by_field_name("body")
            }
        };
        let mut stack: Vec<Node<'a>> = body.into_iter().collect();
        while let Some(n) = stack.pop() {
            match n.kind() {
                // Other functions' bodies (an arrow function cannot rebind what it captures).
                "function_definition"
                | "method_declaration"
                | "arrow_function"
                | "anonymous_class" => continue,
                k if is_type_declaration(k) => continue,
                "anonymous_function" => {
                    stack.extend(
                        named_of(n)
                            .into_iter()
                            .filter(|c| c.kind() == "anonymous_function_use_clause"),
                    );
                    continue;
                }
                _ if self.names_variables_at_run_time(n) => return HashMap::new(),
                "assignment_expression" => {
                    if let (Some(left), Some(right)) = (
                        n.child_by_field_name("left"),
                        n.child_by_field_name("right"),
                    ) && left.kind() == "variable_name"
                    {
                        let name = self.var_name(left);
                        match right.kind() {
                            "null" => {}
                            "object_creation_expression" => match self.created_classes(right) {
                                Some(ks) => ks.into_iter().for_each(|k| add(&mut known, name, k)),
                                None => unknown(&mut known, name),
                            },
                            _ => unknown(&mut known, name),
                        }
                        stack.push(right);
                        continue;
                    }
                }
                "reference_assignment_expression"
                | "augmented_assignment_expression"
                | "by_ref"
                | "list_literal"
                | "global_declaration"
                | "function_static_declaration" => forget_all(&mut known, n),
                "catch_clause" => {
                    if let Some(v) = n.child_by_field_name("name") {
                        unknown(&mut known, self.var_name(v));
                    }
                }
                "foreach_statement" => {
                    let body = n.child_by_field_name("body");
                    for c in named_of(n).into_iter().skip(1) {
                        if Some(c) != body {
                            forget_all(&mut known, c);
                        }
                    }
                }
                _ => {}
            }
            if let Some(sig) = self.callee_signature(n) {
                for v in self.by_ref_arguments(n, &sig) {
                    if v.kind() == "variable_name" {
                        unknown(&mut known, self.var_name(v));
                    }
                }
            }
            stack.extend(named_of(n));
        }
        known
            .into_iter()
            .filter_map(|(name, k)| {
                Some((name, k.filter(|k| !k.is_empty())?.into_iter().collect()))
            })
            .collect()
    }

    /// Fills [`Lowerer::property_writes`] from every write `$o->p = v` in the import, whatever `$o`
    /// is and whatever the flow: `new C(...)` (or a `new $x(...)` [`Lowerer::created_classes`]
    /// knows) adds its classes to `p`, `null` adds none, and any other value makes `p` unknown, as
    /// does a write by reference, by `foreach`, `list()`, `++` or an operator assignment other
    /// than `??=`, a by-reference argument, an untyped promoted constructor parameter, a default
    /// that names a constant, and a property hook. A write under a computed name `$o->$x` makes
    /// unknown each name `$x` may be; when it may be any name, it is instead recorded against the
    /// classes [`Lowerer::receiver_classes`] knows for `$o` ([`Lowerer::dynamic_property_classes`]),
    /// and left out when it knows none.
    fn infer_property_classes(&mut self) {
        let mut writes = std::mem::take(&mut self.property_writes);
        let mut computed: Vec<Vec<NamePart>> = Vec::new();
        // Only these methods can take a property by reference; looking up any other
        // method's signature scans every class.
        let by_ref_methods: HashSet<String> = self
            .classes
            .values()
            .flat_map(|c| c.methods.iter())
            .filter(|(_, mi)| {
                self.signatures
                    .get(&mi.fidx)
                    .is_some_and(|s| !s.by_ref.is_empty())
            })
            .map(|(name, _)| name.clone())
            .collect();
        for w in self.work.clone() {
            self.enter(&w);
            self.known_locals = HashMap::new();
            let mut locals_known = false;
            if matches!(w.kind, BodyKind::Function { class: Some(_), .. }) {
                for p in self.param_nodes(w.node) {
                    if p.kind() != "property_promotion_parameter" {
                        continue;
                    }
                    let Some(name) = p.child_by_field_name("name") else {
                        continue;
                    };
                    // A by-reference promotion `&$p` makes `p` a reference.
                    let by_value = name.kind() == "variable_name";
                    let classes = p
                        .child_by_field_name("type")
                        .filter(|_| by_value)
                        .and_then(|t| self.type_classes(t, &self.namespace, self.class.as_deref()));
                    let name = if by_value {
                        Some(name)
                    } else {
                        named_of(name).into_iter().next()
                    };
                    if let Some(name) = name {
                        note_property_write(&mut writes, self.var_name(name), classes);
                    }
                }
            }
            let mut stack = vec![w.node];
            while let Some(n) = stack.pop() {
                let mut targets: Vec<(Node<'a>, Option<Node<'a>>)> = Vec::new();
                match n.kind() {
                    // Their methods are work items of their own.
                    k if is_type_declaration(k) => continue,
                    "assignment_expression" => {
                        if let Some(left) = n.child_by_field_name("left") {
                            targets.push((left, n.child_by_field_name("right")));
                        }
                    }
                    "augmented_assignment_expression" => {
                        let coalesce = n
                            .child_by_field_name("operator")
                            .is_some_and(|o| self.text(o) == "??=");
                        if let Some(left) = n.child_by_field_name("left") {
                            targets
                                .push((left, n.child_by_field_name("right").filter(|_| coalesce)));
                        }
                    }
                    "reference_assignment_expression" | "by_ref" | "update_expression" => {
                        targets.extend(named_of(n).into_iter().map(|c| (c, None)));
                    }
                    "list_literal" => {
                        targets.extend(member_accesses(n).into_iter().map(|c| (c, None)))
                    }
                    "foreach_statement" => {
                        let body = n.child_by_field_name("body");
                        for c in named_of(n).into_iter().skip(1) {
                            if Some(c) != body {
                                targets.extend(member_accesses(c).into_iter().map(|c| (c, None)));
                            }
                        }
                    }
                    _ => {}
                }
                let method = matches!(
                    n.kind(),
                    "member_call_expression"
                        | "nullsafe_member_call_expression"
                        | "scoped_call_expression"
                );
                if passes_a_property(n)
                    && (!method
                        || n.child_by_field_name("name")
                            .is_some_and(|m| by_ref_methods.contains(&self.text(m).to_lowercase())))
                    && let Some(sig) = self.callee_signature(n)
                {
                    targets.extend(
                        self.by_ref_arguments(n, &sig)
                            .into_iter()
                            .map(|a| (a, None)),
                    );
                }
                for (target, value) in targets {
                    self.property_written(
                        target,
                        value,
                        &w,
                        &mut locals_known,
                        &mut writes,
                        &mut computed,
                    );
                }
                stack.extend(named_of(n));
            }
        }
        for (name, set) in writes.iter_mut() {
            if computed
                .iter()
                .any(|p| name_matches(p, &name.to_lowercase()))
            {
                *set = None;
            }
        }
        self.property_writes = writes;
    }

    /// Records in `writes` (or `computed`) that `target`, in the body of `w`, is written `value`
    /// (`None`: some value [`Lowerer::infer_property_classes`] cannot tell), when `target` is a
    /// property. `locals_known` says whether [`Lowerer::known_locals`] already holds `w`'s.
    fn property_written(
        &mut self,
        target: Node<'a>,
        value: Option<Node<'a>>,
        w: &Work<'a>,
        locals_known: &mut bool,
        writes: &mut HashMap<String, Option<BTreeSet<KnownClass>>>,
        computed: &mut Vec<Vec<NamePart>>,
    ) {
        if target.kind() != "member_access_expression" {
            return;
        }
        let Some(name) = target.child_by_field_name("name") else {
            return;
        };
        if name.kind() != "name" {
            let patterns = self.name_patterns(name, 0);
            if patterns.iter().any(|p| matches_any_name(p)) {
                if !*locals_known {
                    self.known_locals = self.local_classes(w);
                    *locals_known = true;
                }
                if let Some(ks) = target
                    .child_by_field_name("object")
                    .and_then(|o| self.receiver_classes(o))
                {
                    self.dynamic_property_classes
                        .extend(ks.into_iter().map(|k| k.class));
                }
            } else {
                computed.extend(patterns);
            }
            return;
        }
        let classes = match value.map(|v| (v.kind(), v)) {
            Some(("null", _)) => Some(Vec::new()),
            Some(("object_creation_expression", v)) => self.created_classes(v),
            _ => None,
        };
        note_property_write(writes, self.text(name), classes);
    }

    /// Whether `n` names variables at run time: `$$x`, or a call of `extract()` or `parse_str()`.
    fn names_variables_at_run_time(&self, n: Node<'a>) -> bool {
        match n.kind() {
            "dynamic_variable_name" => true,
            "function_call_expression" => n.child_by_field_name("function").is_some_and(|f| {
                let f = self.text(f).trim_start_matches('\\');
                f.eq_ignore_ascii_case("extract") || f.eq_ignore_ascii_case("parse_str")
            }),
            _ => false,
        }
    }

    /// The signature the lowering passes `call`'s arguments by, when `call` is a kind of call
    /// that can pass them by reference.
    fn callee_signature(&self, call: Node<'a>) -> Option<Signature> {
        match call.kind() {
            "function_call_expression" => {
                let f = call.child_by_field_name("function")?;
                if !matches!(f.kind(), "name" | "qualified_name") {
                    return None;
                }
                self.signatures
                    .get(&self.resolve_function(self.text(f))?)
                    .cloned()
            }
            "member_call_expression"
            | "nullsafe_member_call_expression"
            | "scoped_call_expression" => {
                let name = call.child_by_field_name("name")?;
                self.method_signature(&self.text(name).to_lowercase())
            }
            "object_creation_expression" => {
                let mut sig: Option<Signature> = None;
                for ctor in self.constructors(&self.created_classes(call)?) {
                    if let Some(s) = self.signatures.get(&ctor) {
                        sig.get_or_insert_with(|| s.clone()).widen(s);
                    }
                }
                sig
            }
            _ => None,
        }
    }

    /// The arguments `call` passes to by-reference parameters of `sig`.
    fn by_ref_arguments(&self, call: Node<'a>, sig: &Signature) -> Vec<Node<'a>> {
        let Some(args) = call
            .child_by_field_name("arguments")
            .or_else(|| named_of(call).into_iter().find(|c| c.kind() == "arguments"))
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut pos = 0;
        for a in named_of(args)
            .into_iter()
            .filter(|a| a.kind() == "argument")
        {
            let i = match a.child_by_field_name("name") {
                Some(n) => sig.names.iter().position(|p| p == self.text(n)),
                None => {
                    pos += 1;
                    Some(pos - 1)
                }
            };
            if let Some(v) = named_of(a).last().copied()
                && i.is_some_and(|i| sig.by_ref.contains(&i))
            {
                out.push(v);
            }
        }
        out
    }

    /// The classes `new C(...)` (or `new self`, `new static`, `new parent`) creates, when the
    /// source names it, or `new $x(...)` creates, when [`Lowerer::name_classes`] knows them.
    fn created_classes(&self, node: Node<'a>) -> Option<Vec<KnownClass>> {
        let cls = named_of(node)
            .into_iter()
            .find(|c| c.kind() != "arguments")?;
        match cls.kind() {
            "name" | "qualified_name" | "relative_scope" => Some(vec![self.class_ref(cls)?]),
            "anonymous_class" => None,
            _ => self.name_classes(cls),
        }
    }

    /// The constructors, defined in this import, that creating one of `classes` runs.
    fn constructors(&self, classes: &[KnownClass]) -> Vec<FunctionIdx> {
        let ctors: BTreeSet<FunctionIdx> = classes
            .iter()
            .filter_map(|k| self.find_method(&k.class, "__construct"))
            .map(|m| m.fidx)
            .collect();
        ctors.into_iter().collect()
    }

    /// The class a class reference (`C`, `self`, `static`, `parent`) names.
    fn class_ref(&self, cls: Node<'a>) -> Option<KnownClass> {
        let text = self.text(cls).trim();
        let (class, or_subclass) = match text.to_lowercase().as_str() {
            "self" => (self.class.clone()?, false),
            "static" => (self.class.clone()?, true),
            "parent" => (
                self.classes.get(self.class.as_ref()?)?.extends.clone()?,
                false,
            ),
            _ => (
                self.qualify_class(&self.namespace, text).to_lowercase(),
                false,
            ),
        };
        Some(KnownClass { class, or_subclass })
    }

    /// The classes the class-name string `e` of a `new $x(...)` may denote, when the source
    /// spells out enough of it: the classes the import declares whose names match one of its
    /// [`Lowerer::name_patterns`], an exact name or one with computed parts (each match
    /// instantiable). `None` when some pattern is all computed parts or matches no class: the
    /// value may be of any class, or of one outside the import.
    fn name_classes(&self, e: Node<'a>) -> Option<Vec<KnownClass>> {
        let mut out = BTreeSet::new();
        for pattern in self.name_patterns(e, 0) {
            let class = match pattern.as_slice() {
                [NamePart::Lit(name)] => {
                    let name = name.trim_start_matches('\\');
                    self.classes.get(name)?;
                    vec![name.to_string()]
                }
                parts if parts.iter().any(|p| matches!(p, NamePart::Lit(_))) => {
                    let matched: Vec<String> = self
                        .classes
                        .iter()
                        .filter(|(key, info)| info.concrete && name_matches(parts, key))
                        .map(|(key, _)| key.clone())
                        .collect();
                    if matched.is_empty() {
                        return None;
                    }
                    matched
                }
                _ => return None,
            };
            out.extend(class.into_iter().map(|class| KnownClass {
                class,
                or_subclass: false,
            }));
        }
        (!out.is_empty()).then(|| out.into_iter().collect())
    }

    /// The strings expression `e` may evaluate to, as patterns of lowercased literal parts and
    /// computed parts ([`NamePart::Any`]): a string literal, `C::class`, a concatenation or
    /// interpolation, either side of `?:` or `??`, and the values of a local's
    /// [`Lowerer::last_assignment`], up to a few assignments back.
    fn name_patterns(&self, e: Node<'a>, depth: usize) -> Vec<Vec<NamePart>> {
        /// More patterns than this make the string any string.
        const MAX_PATTERNS: usize = 16;
        let any = || vec![vec![NamePart::Any]];
        let union = |sides: &[Option<Node<'a>>], depth: usize| {
            let mut out = Vec::new();
            for s in sides.iter().flatten() {
                out.extend(self.name_patterns(*s, depth));
            }
            if out.len() > MAX_PATTERNS { any() } else { out }
        };
        match e.kind() {
            "string" | "encapsed_string" => {
                let mut pattern = vec![NamePart::Lit(String::new())];
                for c in named_of(e) {
                    let part = match c.kind() {
                        "string_content" => NamePart::Lit(self.text(c).to_lowercase()),
                        "escape_sequence" => match self.text(c) {
                            "\\\\" => NamePart::Lit("\\".into()),
                            "\\'" | "\\\"" | "\\$" => NamePart::Lit(self.text(c)[1..].into()),
                            _ => NamePart::Any,
                        },
                        _ => NamePart::Any,
                    };
                    push_part(&mut pattern, part);
                }
                vec![pattern]
            }
            "class_constant_access_expression" => match named_of(e).as_slice() {
                [scope, name] if self.text(*name).eq_ignore_ascii_case("class") => {
                    match self.class_ref(*scope) {
                        Some(k) if !k.or_subclass => vec![vec![NamePart::Lit(k.class)]],
                        _ => any(),
                    }
                }
                _ => any(),
            },
            "binary_expression" => {
                let (left, right) = (
                    e.child_by_field_name("left"),
                    e.child_by_field_name("right"),
                );
                match e.child_by_field_name("operator").map(|o| self.text(o)) {
                    Some(".") => {
                        let (Some(left), Some(right)) = (left, right) else {
                            return any();
                        };
                        let (left, right) = (
                            self.name_patterns(left, depth),
                            self.name_patterns(right, depth),
                        );
                        if left.len() * right.len() > MAX_PATTERNS {
                            return any();
                        }
                        let mut out = Vec::new();
                        for l in &left {
                            for r in &right {
                                let mut p = l.clone();
                                r.iter().for_each(|part| push_part(&mut p, part.clone()));
                                out.push(p);
                            }
                        }
                        out
                    }
                    Some("??") => union(&[left, right], depth),
                    _ => any(),
                }
            }
            "conditional_expression" => {
                let body = e.child_by_field_name("body");
                let alt = e.child_by_field_name("alternative");
                match body {
                    Some(_) => union(&[body, alt], depth),
                    None => union(&[e.child_by_field_name("condition"), alt], depth),
                }
            }
            "parenthesized_expression" => match named_of(e).as_slice() {
                [inner] => self.name_patterns(*inner, depth),
                _ => any(),
            },
            "variable_name" if depth < 4 => match self.last_assignment(self.var_name(e), e) {
                Some(values) => union(&values.into_iter().map(Some).collect::<Vec<_>>(), depth + 1),
                None => any(),
            },
            _ => any(),
        }
    }

    /// The values the local `var` was last assigned before `at`, when the source says them for
    /// certain: the right side of a plain `$var = ...;` statement earlier in a statement list
    /// enclosing `at`, or the elements of the array literal a `foreach` around `at` binds `var`
    /// to ([`Lowerer::foreach_literal_elements`]), with nothing between them that may write `var`
    /// ([`Lowerer::may_write`]) and no other loop around `at` that writes it. `None` when
    /// something other than the body may change `var` between them: it is a by-reference
    /// parameter, a captured variable, a global or static, a reference, or a top-level variable
    /// some function reaches as a global.
    fn last_assignment(&self, var: &str, at: Node<'a>) -> Option<Vec<Node<'a>>> {
        if self.is_main && self.main_globals.iter().any(|g| g == var) {
            return None;
        }
        let mut function = at;
        while !matches!(
            function.kind(),
            "function_definition"
                | "method_declaration"
                | "anonymous_function"
                | "arrow_function"
                | "program"
        ) {
            function = function.parent()?;
        }
        let shared = self.param_nodes(function).into_iter().any(|p| {
            p.child_by_field_name("name")
                .is_some_and(|n| self.var_name(n) == var)
                && named_of(p).iter().any(|c| c.kind() == "reference_modifier")
        }) || self.shares_local(function, var);
        if shared {
            return None;
        }
        let mut cur = at;
        while cur != function {
            let parent = cur.parent()?;
            if parent.child_by_field_name("body") == Some(cur)
                && let Some(elements) = self.foreach_literal_elements(parent, var)
            {
                return Some(elements);
            }
            if matches!(
                parent.kind(),
                "while_statement" | "do_statement" | "for_statement" | "foreach_statement"
            ) && self.may_write(parent, var)
            {
                return None;
            }
            let sequence = matches!(
                parent.kind(),
                "compound_statement"
                    | "program"
                    | "colon_block"
                    | "case_statement"
                    | "default_statement"
            );
            let mut prev = cur.prev_named_sibling();
            while let Some(s) = prev {
                if sequence
                    && s.kind() == "expression_statement"
                    && let Some(a) = nth_named(s, 0)
                    && a.kind() == "assignment_expression"
                    && let (Some(left), Some(right)) = (
                        a.child_by_field_name("left"),
                        a.child_by_field_name("right"),
                    )
                    && left.kind() == "variable_name"
                    && self.var_name(left) == var
                {
                    return Some(vec![right]);
                }
                if self.may_write(s, var) {
                    return None;
                }
                prev = s.prev_named_sibling();
            }
            cur = parent;
        }
        None
    }

    /// The element values of the array literal `foreach (array(...) as $var)` (or `as $k =>
    /// $var`) loops over: the values `$var` holds at the start of each pass through the body.
    /// `None` for any other statement or collection, a spread or by-reference element, or a
    /// by-reference or destructured `$var`.
    fn foreach_literal_elements(&self, foreach: Node<'a>, var: &str) -> Option<Vec<Node<'a>>> {
        if foreach.kind() != "foreach_statement" {
            return None;
        }
        let body = foreach.child_by_field_name("body");
        let header: Vec<Node<'a>> = named_of(foreach)
            .into_iter()
            .filter(|c| Some(*c) != body && c.kind() != "comment")
            .collect();
        let [collection, target] = header.as_slice() else {
            return None;
        };
        let (key, value) = match named_of(*target).as_slice() {
            [key, value] if target.kind() == "pair" => (Some(*key), *value),
            _ => (None, *target),
        };
        if collection.kind() != "array_creation_expression"
            || value.kind() != "variable_name"
            || self.var_name(value) != var
            || key.is_some_and(|k| self.var_name(k) == var)
        {
            return None;
        }
        named_of(*collection)
            .into_iter()
            .filter(|el| el.kind() != "comment")
            .map(|el| {
                let value = named_of(el).last().copied()?;
                (el.kind() == "array_element_initializer"
                    && !matches!(value.kind(), "variadic_unpacking" | "by_ref"))
                .then_some(value)
            })
            .collect()
    }

    /// Whether the body of `function` lets code other than its own statements change its local
    /// `var`: it declares `var` `global` or `static`, binds it by reference (`&$var` in a closure's
    /// `use`, an array or `$a = &$var`), captures it in a closure's `use`, or names variables at
    /// run time.
    fn shares_local(&self, function: Node<'a>, var: &str) -> bool {
        let mut stack = vec![function];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "dynamic_variable_name" => return true,
                "global_declaration"
                | "function_static_declaration"
                | "by_ref"
                | "reference_assignment_expression"
                | "anonymous_function_use_clause" => {
                    let mut names = BTreeSet::new();
                    self.variable_names(n, &mut names);
                    if names.contains(var) {
                        return true;
                    }
                }
                _ => {}
            }
            stack.extend(named_of(n));
        }
        false
    }

    /// Whether running `node` may write the local `var`: an assignment to it or into it, `++`,
    /// `list()`, `foreach`, `catch`, `unset`, a by-reference argument to a callee the import
    /// declares (other than the constructor of a computed class), or naming variables at run time
    /// (`$$x`, `extract()`, `parse_str()`).
    fn may_write(&self, node: Node<'a>, var: &str) -> bool {
        let mentions = |n: Node<'a>| {
            let mut names = BTreeSet::new();
            self.variable_names(n, &mut names);
            names.contains(var)
        };
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "function_definition"
                | "method_declaration"
                | "arrow_function"
                | "anonymous_function"
                | "anonymous_class" => continue,
                k if is_type_declaration(k) => continue,
                _ if self.names_variables_at_run_time(n) => return true,
                "assignment_expression"
                | "augmented_assignment_expression"
                | "reference_assignment_expression"
                    if n.child_by_field_name("left").is_some_and(mentions) =>
                {
                    return true;
                }
                "update_expression" | "list_literal" | "unset_statement" if mentions(n) => {
                    return true;
                }
                "catch_clause"
                    if n.child_by_field_name("name")
                        .is_some_and(|v| self.var_name(v) == var) =>
                {
                    return true;
                }
                "foreach_statement" => {
                    let body = n.child_by_field_name("body");
                    if named_of(n)
                        .into_iter()
                        .skip(1)
                        .any(|c| Some(c) != body && mentions(c))
                    {
                        return true;
                    }
                }
                _ => {}
            }
            let computed_new = n.kind() == "object_creation_expression"
                && !named_of(n)
                    .iter()
                    .any(|c| matches!(c.kind(), "name" | "qualified_name" | "relative_scope"));
            if !computed_new
                && let Some(sig) = self.callee_signature(n)
                && self
                    .by_ref_arguments(n, &sig)
                    .into_iter()
                    .any(|v| v.kind() == "variable_name" && self.var_name(v) == var)
            {
                return true;
            }
            stack.extend(named_of(n));
        }
        false
    }

    /// The function a free-function call names: `N\f` in namespace `N` if defined, else `f`.
    /// A name a `use` imports (for `A\f`, whose `A` a `use` imports) names the imported function.
    fn resolve_function(&self, name: &str) -> Option<FunctionIdx> {
        let lc = name.to_lowercase();
        if let Some(abs) = lc.strip_prefix('\\') {
            return self.functions.get(abs).copied();
        }
        if let Some(imports) = self.imports_of(&self.namespace) {
            let imported = match lc.split_once('\\') {
                Some((first, rest)) => imports.classes.get(first).map(|fq| format!("{fq}\\{rest}")),
                None => imports.functions.get(&lc).cloned(),
            };
            if let Some(fq) = imported {
                return self.functions.get(&fq.to_lowercase()).copied();
            }
        }
        if !self.namespace.is_empty()
            && let Some(f) = self
                .functions
                .get(&format!("{}\\{lc}", self.namespace.to_lowercase()))
        {
            return Some(*f);
        }
        self.functions.get(&lc).copied()
    }

    /// The free functions the callable string `e` (of `$f(...)` or `call_user_func`) may name,
    /// when the source spells out enough of it ([`Lowerer::name_patterns`]): the ones this import
    /// defines, and the names of external ones. An exact name is the function of that name, from
    /// the global namespace, as PHP resolves a callable string; a name with computed parts is
    /// every function the import defines that matches it. `None` when some pattern is all
    /// computed parts, names a method (`C::m`) or matches no function.
    fn callable_functions(&self, e: Node<'a>) -> Option<(Vec<FunctionIdx>, Vec<String>)> {
        let mut defined = BTreeSet::new();
        let mut external = BTreeSet::new();
        for pattern in self.name_patterns(e, 0) {
            match pattern.as_slice() {
                [NamePart::Lit(name)] => {
                    let name = name.trim_start_matches('\\');
                    if name.is_empty() || name.contains("::") {
                        return None;
                    }
                    match self.functions.get(name) {
                        Some(f) => defined.insert(*f),
                        None => external.insert(name.to_string()),
                    };
                }
                parts if parts.iter().any(|p| matches!(p, NamePart::Lit(_))) => {
                    let before = defined.len();
                    defined.extend(
                        self.functions
                            .iter()
                            .filter(|(key, _)| name_matches(parts, key))
                            .map(|(_, f)| *f),
                    );
                    if defined.len() == before {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        (!defined.is_empty() || !external.is_empty()).then(|| {
            (
                defined.into_iter().collect(),
                external.into_iter().collect(),
            )
        })
    }

    /// Calls the functions a callable string names ([`Lowerer::callable_functions`]): those
    /// `defined` in this import and the `external` ones, with the arguments `arg_nodes`.
    fn call_functions(
        &mut self,
        defined: &[FunctionIdx],
        external: &[String],
        arg_nodes: &[Node<'a>],
        node: Node<'a>,
    ) -> Exp {
        let sig = self.targets_signature(defined);
        let (args, writeback) = self.eval_args_sig(arg_nodes, sig.as_ref());
        for name in external {
            let argc = self.externals.entry(name.clone()).or_default();
            *argc = (*argc).max(args.len());
        }
        let names: Vec<String> = defined
            .iter()
            .map(|f| self.program[*f].name.clone())
            .chain(external.iter().cloned())
            .collect();
        let style = CallStyle::DirectCall {
            call_edges: CallEdges::Explicit(ThinVec::from(names)),
        };
        let r = self.emit_call(style, args, node);
        self.write_back(writeback, node);
        r
    }

    /// The callable and the arguments of `call_user_func($f, ...)` or
    /// `call_user_func_array($f, $args)`, as argument nodes for the call they make, when the call
    /// is one of those and the source spells out its arguments: each one after the callable, or
    /// each element of the array literal `$args`.
    fn user_func_call(
        &self,
        name: &str,
        arg_nodes: &[Node<'a>],
    ) -> Option<(Node<'a>, Vec<Node<'a>>)> {
        let value = |a: &Node<'a>| {
            (a.kind() == "argument" && a.child_by_field_name("name").is_none())
                .then(|| nth_named(*a, 0))
                .flatten()
                .filter(|v| v.kind() != "variadic_unpacking")
        };
        let name = name.trim_start_matches('\\');
        let packed = name.eq_ignore_ascii_case("call_user_func_array");
        if !packed && !name.eq_ignore_ascii_case("call_user_func") {
            return None;
        }
        let (callable, rest) = arg_nodes.split_first()?;
        let callable = value(callable)?;
        if !packed {
            return Some((callable, rest.to_vec()));
        }
        let [array] = rest else { return None };
        let array = value(array)?;
        if array.kind() != "array_creation_expression" {
            return None;
        }
        let elements = named_of(array)
            .into_iter()
            .filter(|el| el.kind() == "array_element_initializer")
            .collect::<Vec<_>>();
        // A keyed element passes a named argument, and a spread one any number.
        if elements.iter().any(|el| {
            named_of(*el).len() != 1
                || nth_named(*el, 0).is_some_and(|v| v.kind() == "variadic_unpacking")
        }) {
            return None;
        }
        Some((callable, elements))
    }

    fn eval_call(&mut self, node: Node<'a>) -> Exp {
        let args_node = node
            .child_by_field_name("arguments")
            .or_else(|| named_of(node).into_iter().find(|c| c.kind() == "arguments"));
        let arg_nodes: Vec<Node<'a>> = args_node
            .map(named_of)
            .unwrap_or_default()
            .into_iter()
            .filter(|a| matches!(a.kind(), "argument" | "variadic_placeholder"))
            .collect();
        match node.kind() {
            "function_call_expression" => {
                let Some(f) = node.child_by_field_name("function") else {
                    return empty_exp();
                };
                if matches!(f.kind(), "name" | "qualified_name") {
                    let name = self.text(f).to_string();
                    if name.eq_ignore_ascii_case("func_get_args") {
                        return self.func_get_args(node);
                    }
                    let fidx = self.resolve_function(&name);
                    if fidx.is_none()
                        && let Some((callable, args)) = self.user_func_call(&name, &arg_nodes)
                        && let Some((defined, external)) = self.callable_functions(callable)
                    {
                        self.eval(callable);
                        return self.call_functions(&defined, &external, &args, node);
                    }
                    match fidx {
                        Some(fidx) => self.call_defined(fidx, None, &arg_nodes, node),
                        None => {
                            let args = self.eval_args(&arg_nodes, None);
                            let name = name.trim_start_matches('\\').to_string();
                            self.call_named(&name, args, node)
                        }
                    }
                } else if let Some(targets) = self
                    .receiver_classes(f)
                    .and_then(|k| self.dispatch_targets(&k, "__invoke"))
                {
                    let recv = self.eval(f);
                    self.call_targets(&targets, Some(recv), &arg_nodes, node)
                } else if let Some((defined, external)) = self.callable_functions(f) {
                    self.eval(f);
                    self.call_functions(&defined, &external, &arg_nodes, node)
                } else {
                    // A call through a value: a closure, or anything else holding a pointer.
                    let callee = self.place_or_temp(f);
                    let callee = match self.read(callee, f) {
                        Exp::Path(ap) => ap,
                        other => AccessPath::from(self.spill(other, f)),
                    };
                    let args = self.eval_args(&arg_nodes, None);
                    let style = CallStyle::FuncPtrCall {
                        callee,
                        signature: None,
                    };
                    self.emit_call(style, args, node)
                }
            }
            "object_creation_expression" => {
                let Some(classes) = self.created_classes(node) else {
                    // `new class { ... }`, or `new $c` of a class the source does not tell: an
                    // untagged value.
                    let args = self.eval_args(&arg_nodes, None);
                    let t = self.fresh_temp();
                    let mut sources = vec![Exp::new_str("object")];
                    sources.extend(args);
                    self.emit(StatementKind::assign(t.clone(), sources), node);
                    return Exp::variable(t.clone());
                };
                let named = named_of(node)
                    .into_iter()
                    .find(|c| matches!(c.kind(), "name" | "qualified_name" | "relative_scope"));
                let fqs: Vec<String> = classes
                    .iter()
                    .map(|k| match (self.classes.get(&k.class), named) {
                        (Some(c), _) => c.fq.clone(),
                        (None, Some(n)) => self.text(n).trim_start_matches('\\').to_string(),
                        (None, None) => k.class.clone(),
                    })
                    .collect();
                let obj = self.fresh_temp();
                let tags = fqs
                    .iter()
                    .map(|fq| Exp::ObjectRef(CallObject::LuaClass(fq.as_str().into())));
                self.emit(StatementKind::assign(obj.clone(), tags), node);
                let ctors = self.constructors(&classes);
                if !ctors.is_empty() {
                    self.call_targets(&ctors, Some(Exp::variable(obj.clone())), &arg_nodes, node);
                } else if !arg_nodes.is_empty() {
                    let mut args = vec![Exp::variable(obj.clone())];
                    args.extend(self.eval_args(&arg_nodes, None));
                    for fq in &fqs {
                        self.call_named(&format!("{fq}::__construct"), args.clone(), node);
                    }
                }
                Exp::variable(obj.clone())
            }
            "member_call_expression" | "nullsafe_member_call_expression" => {
                let object = node.child_by_field_name("object");
                let known = object.and_then(|o| self.receiver_classes(o));
                let recv = object.map(|o| self.eval(o)).unwrap_or_else(empty_exp);
                let recv = self.spill(recv, node);
                let name_node = node.child_by_field_name("name");
                let method = match name_node {
                    Some(n) if n.kind() == "name" => self.text(n).to_string(),
                    Some(n) => {
                        self.eval(n);
                        String::new()
                    }
                    None => String::new(),
                };
                let lc = method.to_lowercase();
                if let Some(targets) = known.and_then(|k| self.dispatch_targets(&k, &lc)) {
                    self.call_targets(&targets, Some(Exp::variable(recv)), &arg_nodes, node)
                } else if self.method_names.contains(&lc) {
                    let sig = self.method_signature(&lc);
                    let mut args = vec![Exp::variable(recv.clone())];
                    let (rest, writeback) = self.eval_args_sig(&arg_nodes, sig.as_ref());
                    args.extend(rest);
                    let style = CallStyle::LuaCall {
                        receiver: recv,
                        method: Symbol::from(lc.as_str()),
                    };
                    let r = self.emit_call(style, args, node);
                    self.write_back(writeback, node);
                    r
                } else {
                    let mut args = vec![Exp::variable(recv.clone())];
                    args.extend(self.eval_args(&arg_nodes, None));
                    let name = if method.is_empty() {
                        "%dynamic_method".to_string()
                    } else if self.functions.contains_key(&lc) {
                        format!("%method::{method}")
                    } else {
                        method.clone()
                    };
                    let r = self.call_named(&name, args.clone(), node);
                    if method.is_empty() || !self.method_names.contains("__call") {
                        return r;
                    }
                    // No class declares `m`, so a receiver of a class with `__call` runs that.
                    let rest = self.magic_args(&method, args.split_off(1), node);
                    args.extend(rest);
                    let style = CallStyle::LuaCall {
                        receiver: recv,
                        method: Symbol::from("__call"),
                    };
                    let magic = self.emit_call(style, args, node);
                    let t = self.fresh_temp();
                    self.emit(StatementKind::assign(t.clone(), [r, magic]), node);
                    Exp::variable(t)
                }
            }
            "scoped_call_expression" => {
                let scope = node.child_by_field_name("scope");
                let method = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                let key = scope.map(|s| self.resolve_class_key(s)).unwrap_or_default();
                // `static::m()` is late bound: it runs the `m` of the class the call was made
                // through, which may be a subclass.
                let late = scope.is_some_and(|s| self.text(s).eq_ignore_ascii_case("static"));
                let known = [KnownClass {
                    class: key.clone(),
                    or_subclass: true,
                }];
                let this = self
                    .this
                    .map(|t| Exp::variable(VariableRef::new_parameter(t)));
                if late && let Some(targets) = self.dispatch_targets(&known, &method.to_lowercase())
                {
                    return self.call_targets(
                        &targets,
                        this.or(Some(empty_exp())),
                        &arg_nodes,
                        node,
                    );
                }
                match self.find_method(&key, &method.to_lowercase()) {
                    Some(mi) => {
                        // `parent::m()` and `self::m()` on an instance method keep `$this`.
                        let recv = if !mi.is_static {
                            self.this
                                .map(|t| Exp::variable(VariableRef::new_parameter(t)))
                                .or(Some(empty_exp()))
                        } else {
                            None
                        };
                        self.call_defined(mi.fidx, recv, &arg_nodes, node)
                    }
                    None => {
                        if let Some(magic) = self.find_method(&key, "__callstatic") {
                            let args = self.eval_args(&arg_nodes, None);
                            let args = self.magic_args(&method, args, node);
                            let name = self.program[magic.fidx].name.clone();
                            let style = CallStyle::DirectCall {
                                call_edges: CallEdges::Explicit(ThinVec::from(vec![name])),
                            };
                            return self.emit_call(style, args.into(), node);
                        }
                        let fq =
                            self.classes
                                .get(&key)
                                .map(|c| c.fq.clone())
                                .unwrap_or_else(|| {
                                    scope
                                        .map(|s| self.text(s).trim_start_matches('\\').to_string())
                                        .unwrap_or_default()
                                });
                        let fq = if key.is_empty() || fq.is_empty() {
                            scope.map(|s| self.resolve_class(s)).unwrap_or_default()
                        } else {
                            fq
                        };
                        let mut args = Vec::new();
                        if let Some(t) = self.this
                            && scope.is_some_and(|s| {
                                matches!(
                                    self.text(s).to_lowercase().as_str(),
                                    "parent" | "self" | "static"
                                )
                            })
                        {
                            args.push(Exp::variable(VariableRef::new_parameter(t)));
                        }
                        args.extend(self.eval_args(&arg_nodes, None));
                        self.call_named(&format!("{fq}::{method}"), args, node)
                    }
                }
            }
            _ => empty_exp(),
        }
    }

    /// The by-reference positions shared by every method named `m`, as one signature.
    fn method_signature(&self, m: &str) -> Option<Signature> {
        let mut sig: Option<Signature> = None;
        for info in self.classes.values() {
            if let Some(mi) = info.methods.get(m)
                && let Some(s) = self.signatures.get(&mi.fidx)
            {
                sig.get_or_insert_with(|| Signature {
                    has_this: true,
                    ..Default::default()
                })
                .widen(s);
            }
        }
        sig
    }

    /// Calls the function `fidx`, defined in this import.
    fn call_defined(
        &mut self,
        fidx: FunctionIdx,
        recv: Option<Exp>,
        arg_nodes: &[Node<'a>],
        node: Node<'a>,
    ) -> Exp {
        self.call_targets(&[fidx], recv, arg_nodes, node)
    }

    /// One signature to pass arguments to every one of `targets` by: by reference where any
    /// takes them so, and with a variadic parameter only where all agree on it.
    fn targets_signature(&self, targets: &[FunctionIdx]) -> Option<Signature> {
        let mut sig: Option<Signature> = None;
        for s in targets.iter().filter_map(|f| self.signatures.get(f)) {
            match &mut sig {
                None => sig = Some(s.clone()),
                Some(merged) => {
                    if merged.variadic != s.variadic {
                        merged.variadic = None;
                    }
                    merged.widen(s);
                }
            }
        }
        sig
    }

    /// Calls whichever of `targets`, methods defined in this import, the receiver runs. Methods
    /// overriding one another are all static or all not, so they agree on taking `$this`;
    /// arguments are passed by reference where any target takes them so.
    fn call_targets(
        &mut self,
        targets: &[FunctionIdx],
        recv: Option<Exp>,
        arg_nodes: &[Node<'a>],
        node: Node<'a>,
    ) -> Exp {
        let sig = self.targets_signature(targets);
        let mut args = Vec::new();
        if sig.as_ref().is_some_and(|s| s.has_this) {
            args.push(recv.unwrap_or_else(empty_exp));
        }
        let (rest, writeback) = self.eval_args_sig(arg_nodes, sig.as_ref());
        args.extend(rest);
        let names: Vec<String> = targets
            .iter()
            .map(|f| self.program[*f].name.clone())
            .collect();
        let style = CallStyle::DirectCall {
            call_edges: CallEdges::Explicit(ThinVec::from(names)),
        };
        let r = self.emit_call(style, args, node);
        self.write_back(writeback, node);
        r
    }

    /// Calls the function named `name`, which the import does not define (an external).
    fn call_named(&mut self, name: &str, args: Vec<Exp>, node: Node<'a>) -> Exp {
        let argc = self.externals.entry(name.to_string()).or_default();
        *argc = (*argc).max(args.len());
        let style = CallStyle::DirectCall {
            call_edges: CallEdges::Explicit(ThinVec::from(vec![name.to_string()])),
        };
        self.emit_call(style, args, node)
    }

    fn emit_call(&mut self, style: CallStyle, args: Vec<Exp>, node: Node<'a>) -> Exp {
        let r = self.fresh_temp();
        self.emit(
            StatementKind::CallAssign {
                style,
                rets: ThinVec::from(vec![r.clone()]),
                args: ThinVec::from(args),
            },
            node,
        );
        self.reload_globals(node);
        Exp::variable(r.clone())
    }

    /// The arguments of a call whose callee is unknown, in order.
    fn eval_args(&mut self, arg_nodes: &[Node<'a>], _sig: Option<&Signature>) -> Vec<Exp> {
        arg_nodes
            .iter()
            .map(|a| match named_of(*a).last().copied() {
                Some(v) if v.kind() == "variadic_unpacking" => {
                    let inner = nth_named(v, 0).unwrap_or(v);
                    self.eval(inner)
                }
                Some(v) => self.eval(v),
                None => empty_exp(),
            })
            .collect()
    }

    /// The arguments of a call to a callee with signature `sig`: named arguments go to the
    /// parameter of their name, the arguments from a variadic parameter's position on are packed
    /// into one array, and a by-reference argument is passed in a cell. Returns the arguments and
    /// the `(cell, place)` pairs to copy back after the call.
    fn eval_args_sig(
        &mut self,
        arg_nodes: &[Node<'a>],
        sig: Option<&Signature>,
    ) -> (Vec<Exp>, Vec<(VariableRef, AccessPath)>) {
        let Some(sig) = sig else {
            return (self.eval_args(arg_nodes, None), Vec::new());
        };
        let mut slots: Vec<Option<Exp>> = vec![None; sig.names.len()];
        let mut packed: Vec<(Exp, bool)> = Vec::new();
        let mut extra: Vec<Exp> = Vec::new();
        let mut writeback = Vec::new();
        let mut pos = 0usize;
        for a in arg_nodes {
            let name = a
                .child_by_field_name("name")
                .map(|n| self.text(n).to_string());
            let Some(v) = named_of(*a).last().copied() else {
                continue;
            };
            let spread = v.kind() == "variadic_unpacking";
            let v = if spread {
                nth_named(v, 0).unwrap_or(v)
            } else {
                v
            };
            let i = match &name {
                Some(n) => sig.names.iter().position(|p| p == n),
                None => Some(pos),
            };
            if name.is_none() {
                pos += 1;
            }
            match i {
                Some(i) if sig.variadic.is_some_and(|k| i >= k) || spread => {
                    let e = self.eval(v);
                    packed.push((e, spread));
                }
                Some(i) if i < slots.len() => {
                    let e = if sig.by_ref.contains(&i) && is_place_kind(v.kind()) {
                        let (cell, place) = self.pass_by_ref(v);
                        writeback.push((cell.clone(), place));
                        Exp::variable(cell.clone())
                    } else {
                        self.eval(v)
                    };
                    slots[i] = Some(e);
                }
                _ => extra.push(self.eval(v)),
            }
        }
        if let Some(k) = sig.variadic
            && k < slots.len()
            && !packed.is_empty()
        {
            let node = arg_nodes[0];
            let arr = self.fresh_temp();
            self.emit(
                StatementKind::assign(arr.clone(), [Exp::new_str("array")]),
                node,
            );
            for (e, spread) in packed {
                let e = if spread {
                    let p = match e {
                        Exp::Path(mut ap) => {
                            ap.push(PathSegment::field(ELEMENT_FIELD));
                            ap
                        }
                        other => AccessPath::from(self.spill(other, node)),
                    };
                    self.read(p, node)
                } else {
                    e
                };
                self.store(
                    AccessPath::new(arr.clone(), [PathSegment::field(ELEMENT_FIELD)]),
                    e,
                    node,
                );
            }
            slots[k] = Some(Exp::variable(arr.clone()));
        } else {
            extra.extend(packed.into_iter().map(|(e, _)| e));
        }
        // Trailing parameters with no argument are left off, as PHP's defaults would fill them.
        while slots.last().is_some_and(|s| s.is_none()) {
            slots.pop();
        }
        let mut args: Vec<Exp> = slots
            .into_iter()
            .map(|s| s.unwrap_or_else(empty_exp))
            .collect();
        args.extend(extra);
        (args, writeback)
    }

    /// Passes the place `v` by reference: a fresh cell holding its value at `%ref`.
    fn pass_by_ref(&mut self, v: Node<'a>) -> (VariableRef, AccessPath) {
        let place = self.place(v);
        let val = self.read(place.clone(), v);
        let cell = self.fresh_temp();
        self.emit(
            StatementKind::assign(cell.clone(), [Exp::new_str("ref")]),
            v,
        );
        self.store(
            AccessPath::new(cell.clone(), [PathSegment::field(REF_FIELD)]),
            val,
            v,
        );
        (cell, place)
    }

    fn write_back(&mut self, writeback: Vec<(VariableRef, AccessPath)>, node: Node<'a>) {
        for (cell, place) in writeback {
            let v = self.read(
                AccessPath::new(cell.clone(), [PathSegment::field(REF_FIELD)]),
                node,
            );
            self.store(place, v, node);
        }
    }

    /// The arguments `__call` and `__callStatic` receive for a call of `method` with `args`: the
    /// method's name and an array of the arguments.
    fn magic_args(&mut self, method: &str, args: Vec<Exp>, node: Node<'a>) -> [Exp; 2] {
        let arr = self.fresh_temp();
        self.emit(
            StatementKind::assign(arr.clone(), [Exp::new_str("array")]),
            node,
        );
        for a in args {
            self.store(
                AccessPath::new(arr.clone(), [PathSegment::field(ELEMENT_FIELD)]),
                a,
                node,
            );
        }
        [Exp::new_str(method), Exp::variable(arr)]
    }

    /// `func_get_args()`: an array of the function's arguments.
    fn func_get_args(&mut self, node: Node<'a>) -> Exp {
        let arr = self.fresh_temp();
        self.emit(
            StatementKind::assign(arr.clone(), [Exp::new_str("array")]),
            node,
        );
        let n = self.program[self.fidx].params.parameters.len();
        let first = usize::from(self.this.is_some());
        let variadic = self
            .signatures
            .get(&self.fidx)
            .and_then(|s| s.variadic)
            .map(|k| k + first);
        for i in first..n {
            let mut p = AccessPath::from(VariableRef::new_parameter(ParameterIdx::new(i)));
            // The variadic parameter is already an array of the rest.
            if variadic == Some(i) {
                p.push(PathSegment::field(ELEMENT_FIELD));
            }
            let p = self.read(p, node);
            self.store(
                AccessPath::new(arr.clone(), [PathSegment::field(ELEMENT_FIELD)]),
                p,
                node,
            );
        }
        Exp::variable(arr.clone())
    }
}

fn empty_exp() -> Exp {
    Exp::new_bytes(Vec::new())
}

/// `value(e)` for an operand that supplies only its value (S19); a constant stays as it is.
fn value_of(e: Exp) -> Exp {
    match e {
        Exp::Path(ap) => Exp::Value(ap),
        other => other,
    }
}

/// A part of a string pattern ([`Lowerer::name_patterns`]).
#[derive(Clone)]
enum NamePart {
    /// Lowercased literal text.
    Lit(String),
    /// Any text, computed at run time.
    Any,
}

/// Appends `part` to `pattern`, merging it with a last part of the same kind.
fn push_part(pattern: &mut Vec<NamePart>, part: NamePart) {
    match (pattern.last_mut(), part) {
        (Some(NamePart::Lit(last)), NamePart::Lit(s)) => last.push_str(&s),
        (Some(NamePart::Any), NamePart::Any) => {}
        (_, part) => pattern.push(part),
    }
}

/// Whether the lowercased class name `name` matches `pattern` (a leading `\` is ignored).
fn name_matches(pattern: &[NamePart], name: &str) -> bool {
    let mut rest = name;
    let mut anchored = true;
    for (i, part) in pattern.iter().enumerate() {
        match part {
            NamePart::Any => anchored = false,
            NamePart::Lit(lit) => {
                let lit = if i == 0 {
                    lit.trim_start_matches('\\')
                } else {
                    lit
                };
                let last = i + 1 == pattern.len();
                if anchored {
                    let Some(r) = rest.strip_prefix(lit) else {
                        return false;
                    };
                    rest = r;
                } else if last {
                    return rest.ends_with(lit);
                } else {
                    let Some(at) = rest.find(lit) else {
                        return false;
                    };
                    rest = &rest[at + lit.len()..];
                }
                anchored = true;
            }
        }
    }
    !anchored || rest.is_empty()
}

/// Whether `pattern` matches every name: it spells out no literal text.
fn matches_any_name(pattern: &[NamePart]) -> bool {
    pattern
        .iter()
        .all(|p| matches!(p, NamePart::Lit(s) if s.is_empty()) || matches!(p, NamePart::Any))
}

/// Notes in `writes` a write to the property `name` of an object of one of `classes`, or, when
/// `None`, of a value that may be anything.
fn note_property_write(
    writes: &mut HashMap<String, Option<BTreeSet<KnownClass>>>,
    name: &str,
    classes: Option<Vec<KnownClass>>,
) {
    let entry = writes
        .entry(name.to_string())
        .or_insert_with(|| Some(BTreeSet::new()));
    match (entry.as_mut(), classes) {
        (Some(set), Some(ks)) => set.extend(ks),
        (_, None) => *entry = None,
        (None, Some(_)) => {}
    }
}

/// The property accesses `$o->p` an assignment target `n` may write: `n` itself, or else the
/// outermost ones among its descendants.
fn member_accesses(n: Node<'_>) -> Vec<Node<'_>> {
    if n.kind() == "member_access_expression" {
        return vec![n];
    }
    named_of(n).into_iter().flat_map(member_accesses).collect()
}

/// Whether the call `n` passes a property `$o->p` as an argument.
fn passes_a_property(n: Node<'_>) -> bool {
    if !matches!(
        n.kind(),
        "function_call_expression"
            | "member_call_expression"
            | "nullsafe_member_call_expression"
            | "scoped_call_expression"
            | "object_creation_expression"
    ) {
        return false;
    }
    let args = n
        .child_by_field_name("arguments")
        .or_else(|| named_of(n).into_iter().find(|c| c.kind() == "arguments"));
    args.is_some_and(|args| {
        named_of(args).into_iter().any(|a| {
            a.kind() == "argument"
                && named_of(a)
                    .last()
                    .is_some_and(|v| v.kind() == "member_access_expression")
        })
    })
}

/// Whether the constant expression `e` names a constant or creates an object.
fn names_a_constant(e: Node<'_>) -> bool {
    matches!(
        e.kind(),
        "name"
            | "qualified_name"
            | "class_constant_access_expression"
            | "object_creation_expression"
    ) || named_of(e).into_iter().any(names_a_constant)
}

/// `node`'s named children but its comments: a comment can sit between any two tokens, and is
/// never an operand.
fn named_of<'a>(node: Node<'a>) -> Vec<Node<'a>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|c| c.kind() != "comment")
        .collect()
}

/// `node`'s `i`th named child, not counting comments.
fn nth_named(node: Node<'_>, i: usize) -> Option<Node<'_>> {
    named_of(node).get(i).copied()
}

fn children_by_field<'a>(node: Node<'a>, field: &str) -> Vec<Node<'a>> {
    let mut cursor = node.walk();
    node.children_by_field_name(field, &mut cursor).collect()
}

/// The grammar's own `&'static str` for a node kind.
fn tree_sitter_kind(kind: &str) -> &'static str {
    let lang: tree_sitter::Language = tree_sitter_php::LANGUAGE_PHP.into();
    let id = lang.id_for_node_kind(kind, true);
    lang.node_kind_for_id(id).unwrap_or("?")
}

#[cfg(test)]
mod tests;
