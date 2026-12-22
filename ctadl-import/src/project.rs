/*! Access to imported artifacts and analysis projects

# CTADL store

CTADL state is stored into `XDG_STATE_HOME/ctadl`. This can be overridden by setting the `XDG_STATE_HOME` variable, or by calling [`init_store_path`] (which the `ctadl` CLI does for `--store` or the `CTADL_STORE` variable). We call this directory the store. There are two important store paths:

- `imports`: Where individual artifacts are stored. Each subdirectory corresponds to an artifact that was imported into CTADL. Each import is a directory and contains an `import_config.json` that stores, at least, the original path to the thing imported.

- `projects`: Where analysis projects are stored. When you decide to index some code, you have to supply a project name, which is created as a subdirectory. Each project has a `project_config.json` that records the artifacts that went into the project and any analysis parameters that were used for indexing.

On import, the artifact is parsed and translated into a `ctadl_ir::Program`, then encoded as a binary blob and put into the relevant `imports` subdirectory. Then we write the `import_config.json` to the same directory.

A project represents a set of programs that have been indexed together. It might be a single apk, or it might be a java jar and C code that implements JNI calls from java. Inside a project the layout is:

- `project_config.json`: Configuration file. Has the name and original artifacts of the project.
- `index`: Stores parquet files, the output of indexing.
- `query`: Stores parquet files, the output of a taint analysis query.

# Relocating a store

A store is movable: copy the directory somewhere else, point `--store` at the copy, and it
works. That holds because every path a config records *into* the store is relative to the store
root ([`ArtifactImport::import_dir`], [`AnalysisProject::project_dir`]), resolved against
whatever root the current process is using. Only paths that point *out* of the store stay
absolute -- [`ArtifactImport::artifact_path`] names the artifact that was imported, and that
identity does not move when the store does.

*/

use std::collections::BTreeMap;
use std::env;
use std::fs::{File, canonicalize};
use std::sync::OnceLock;
use std::{
    path,
    path::{Component, Path, PathBuf},
};

use hashbrown::hash_set::HashSet;
use serde::{Deserialize, Serialize};

use crate::error::{Error, ErrorContext};

/// Store path. Defaults to `XDG_STATE_HOME`.
///
/// This can be customized through `init_store_path`, but it can only be initialized once.
static STORE_PATH: OnceLock<PathBuf> = OnceLock::new();

#[inline]
fn default_store_path() -> PathBuf {
    absolutize(&get_xdg_state_home().join("ctadl"))
}

/// The store root used when nothing overrides it: the `ctadl` directory in `XDG_STATE_HOME`.
/// Unlike [`StorePaths::root`], this does not fix the process's store path.
pub fn default_store_root() -> PathBuf {
    default_store_path()
}

/// Initializes the store path for this process. If you don't call this function, CTADL uses
/// default store paths (see [`StorePaths`]). If you need to override CTADL's store path from a
/// library, you should call this function before doing anything else with the library. If called
/// again with a different value, returns Err.
pub fn init_store_path<P: AsRef<Path>>(override_path: Option<P>) -> Result<(), &'static str> {
    let value = override_path
        .map(|p| absolutize(p.as_ref()))
        .unwrap_or_else(default_store_path);

    STORE_PATH
        .set(value)
        .map_err(|_| "STORE_PATH already initialized")
}

/// Makes `path` absolute, resolving symlinks when it already exists. Falls back to
/// [`path::absolute`] (which is purely lexical) for a path that has not been created yet.
fn absolutize(path: &Path) -> PathBuf {
    canonicalize(path)
        .or_else(|_| path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Version of the on-disk import format: the serialized IR program, VMT, and the rest of an
/// import directory's contents.
///
/// Bump this whenever the serialized shape changes, so a stale import fails with a clear
/// "re-import" message instead of an opaque deserialization error (or, worse, silently decoding
/// into something wrong). History:
///
/// - `1`: original format.
/// - `2`: CIR locals moved into a per-function `Locals` table and `Variable::Local` became a
///   `LocalIdx` instead of a name, changing the `bitcode` wire format of `ir-program.bitcode`.
/// - `3`: the native VMT gained a fully-qualified-name column (`NativeQualifiedName`, backing
///   the `qualified-id` model constraint), changing the `bitcode` wire format of
///   `ir-vmt.bitcode`.
/// - `4`: the lua VMT gained a `functions` column carrying every function's frontend-parsed
///   simple name alongside its qualified name, so model matching reads the simple name instead
///   of re-deriving it. Again a `bitcode` wire-format change to `ir-vmt.bitcode`.
/// - `5`: the java VMT gained a `natives` column listing methods declared `native`, which are
///   bodyless and so were invisible to the dex frontend's `methods` column. It is what the JNI
///   bridge (`languages::jni`) joins against. Again a `bitcode` wire-format change to
///   `ir-vmt.bitcode`.
/// - `6`: `Exp` gained an `Int` variant, so an integer constant now stores its value instead of
///   a byte encoding that depended on the opcode. `bitcode` writes an enum's tag in
///   `ceil(log2(variants))` bits, so adding a sixth variant changes the format of every
///   `ir-program.bitcode` file, not only of programs that contain a constant.
/// - `7`: `CallStyle::JavaCall` gained a `dispatch` field recording which of `invoke-virtual`,
///   `invoke-interface` and `invoke-super` a call came from, and the java VMT gained an
///   `interfaces` column (which types are interfaces) and an `abstract_methods` column (the
///   body-less declarations, which are what an interface's own methods are). Both files change:
///   the call style is in every `ir-program.bitcode` and the two columns are in
///   `ir-vmt.bitcode`. Nothing resolves differently -- the three dispatch kinds are still
///   resolved alike -- so this is what a *measurement* of the difference needs.
/// - `8`: `CallStyle::JavaCall` gained `super_start`, the class the runtime begins lookup at for
///   a `Super` dispatch, so an `invoke-super` resolves to its single real target instead of every
///   implementation below the named class. A `bitcode` wire-format change to every
///   `ir-program.bitcode`.
/// - `9`: APK imports gained persisted Android manifest triple tables.
/// - `10`: The dex frontend splits a class-merged class (R8's merged lambdas) into one class per
///   class id, with clones of its switching methods and retagged construction sites. The file
///   format is unchanged, but an older import of such an app has the merged methods only.
/// - `11`: `VirtualMethodTable` became a struct of the per-function name table every frontend
///   fills and the per-language `Dispatch`, and the CIL frontend writes override bridges where
///   it wrote alias rows. A `bitcode` wire-format change to every `ir-vmt.bitcode`.
/// - `12`: `PathSegment` has four variants, `Field`, `Offset`, `Deref` and `Value`; `deref` and
///   `#value` are no longer field names (`docs/ir.md`). A `bitcode` wire-format change to every
///   `ir-program.bitcode`.
/// - `13`: assignments take full access paths as destination and sources, and the `Load`,
///   `Store`, `Address` and `FieldRef` forms are gone (`docs/ir.md`); an indirect call's callee
///   is an access path. A `bitcode` wire-format change to every `ir-program.bitcode`.
/// - `14`: a program declares its globals (`Program::globals`), and `Variable::Global` names one
///   in place of the one global heap `$globals`. A `bitcode` wire-format change to every
///   `ir-program.bitcode`, and every front end's global lowering changed.
/// - `15`: `ir-program.bitcode` is a sequence of frames, the globals and then the functions a
///   few thousand at a time, each its own bitcode value (`ctadl_ir::encode::encode_program`).
/// - `16`: [`crate::save_program_info`] verifies every program before writing it. The file format
///   is unchanged, but the C and Lua front ends did not verify their output, so an older import
///   of theirs may hold IR that fails verification.
/// - `17`: the dex front end specializes lookups by constant key (`ctadl_dex`'s `keyed`), and a
///   `goto`, `return` or `throw` before switch-payload padding ends its block.
/// - `18`: `TerminatorKind::Unreachable` ends a block whose last call never returns. The PHP front
///   end ends `exit` and `die` with it and evaluates a short-circuit operand that holds a call on
///   a branch of its own, the Python front end ends `sys.exit` and `os._exit` with it, and the C
///   front end a call of a function declared `_Noreturn`. A `bitcode` wire-format change to
///   every `ir-program.bitcode`.
/// - `19`: the java VMT gained an `instance_fields` column, the instance fields each class
///   declares, so `ctadl check --against` knows a field only native code uses. A `bitcode`
///   wire-format change to `ir-vmt.bitcode`.
pub const IMPORT_FORMAT_VERSION: &str = "19";

/// Filename of the serialized IR program inside an import directory.
pub const PROGRAM_BITCODE_FILE: &str = "ir-program.bitcode";

/// Filename of the serialized virtual method table inside an import directory.
/// See [`PROGRAM_BITCODE_FILE`].
pub const VMT_BITCODE_FILE: &str = "ir-vmt.bitcode";

/// Filename of the `RegisterNatives` tables recovered from an ELF import, beside the artifacts
/// above. See `ctadl_pcode::jni_registry`. An import without the file simply contributes no
/// registered natives.
pub const JNI_REGISTRY_FILE: &str = "jni-registry.json";

/// Filename of an import's config, which records its [`IMPORT_FORMAT_VERSION`].
pub const IMPORT_CONFIG_FILE: &str = "import_config.json";

/// Filename of a project's config, which records the imports it was created from.
pub const PROJECT_CONFIG_FILE: &str = "project_config.json";

/// Version of the on-disk index format: the parquet fact and result tables written by `ctadl
/// index` into a project's `index/` directory.
///
/// Separate from [`IMPORT_FORMAT_VERSION`] because the two artifacts change independently -- an
/// import holds structural `bitcode`, an index holds parquet columns whose *textual* encodings
/// can shift without the schema moving. Bump this whenever a column's encoding or the table
/// schema changes, so `ctadl query` fails with "re-run `ctadl index`" instead of decoding stale
/// bytes into something wrong. History:
///
/// - `1`: original format. Every `Path` column was written by `Path::to_dot_string`, which
///   escaped `.` but not `[`, and read back by a parser that treated a leading `[` as an offset.
///   The frontends' bracketed symbol names round-tripped wrong: `Symbol("[]")` and
///   `Symbol("[_elem_]")` were *deleted* (read back as the empty path) and `Symbol("[3]")` flipped
///   to `Offset(3)`.
/// - `2`: `Path` columns use the canonical path grammar (`ctadl_ir::cir::path_syntax`),
///   which escapes a leading `[` on print, so those segments survive as the symbols the frontend
///   emitted.
/// - `3`: `index_source_map` gained an `import_id` column, and `import_id.parquet` names what
///   each id stands for. Source span ids are per-import indices, and an index without the
///   column cannot say which import's source-info database to read one in -- which is exactly
///   how a multi-import project used to render every result once per import, each copy
///   carrying an unrelated line from another artifact.
/// - `4`: the index gained `intent_pair.parquet`, the Android ICC pairings the fixpoint derived,
///   which loading an index result now requires. The pairings' call edges are persisted in
///   `resolved_call.parquet`. `call.parquet` holds the pre-fixpoint relation, and a consumer that
///   wants the final call graph must union the two, as query does.
/// - `5`: the CIL front end's call-resolution key space: `CallTargetObject::CilClass` and
///   `CallDispatchKey::Cil`, each a new parquet tag (3) that an older reader rejects.
/// - `6`: the index gained `update_sans_path.parquet`, the copies functional updates make,
///   which loading an index result now requires.
/// - `7`: `update_sans_path.parquet` is gone with the IR's functional update; a frame slot write
///   is a store (`docs/ir.md`). Paths are in the normal form of `ctadl_ir::cir::path`, with
///   `deref` and `#value` segments distinct from fields.
/// - `8`: globals are variables (`docs/ir.md`, G1). `summary.parquet`'s roots are two columns each,
///   `<root>_index` and `<root>_global`; a flow variable may be a global (tag 4); the index
///   gained `globals.parquet`, the project's globals by declaring import, and
///   `global_flow.parquet`, the program-level flows between globals.
/// - `9`: the index engine is the simple Hybrid Inlining design. A
///   saved path may hold an index segment, `.[c]` or `.[π]`, which an older reader rejects;
///   `index_config.json`'s engine record no longer has `alias_rule` or `hybrid_context`, which
///   an older reader requires.
/// - `10`: the index gained the conditional tables, which loading an index result now requires:
///   `cond_edge.parquet` and `cond_call.parquet`, the flows and call decisions that hold only
///   under a condition; `cond_guard.parquet`, each condition's guards; and `settle.parquet`, how
///   each call meets its callee's guards.
pub const INDEX_FORMAT_VERSION: &str = "10";

/// The front-end convention options set in the environment to something other than their
/// default, for [`ArtifactImport::conventions`]. pcode's `CTADL_EXP_INT_ARITH` (`value` by
/// default, `merge` as a comparison knob) is the one there is.
fn non_default_conventions(language: ArtifactLanguage) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if language == ArtifactLanguage::Pcode
        && let Ok(v) = std::env::var("CTADL_EXP_INT_ARITH")
        && v != "value"
    {
        out.insert("CTADL_EXP_INT_ARITH".to_string(), v);
    }
    out
}

/// What [`ArtifactImport::status`] holds once an import has finished.
pub const IMPORT_STATUS_DONE: &str = "done";

/// Filename of an index's config, which records its [`INDEX_FORMAT_VERSION`], inside a project's
/// `index/` directory.
pub const INDEX_CONFIG_FILE: &str = "index_config.json";

/// The contents of `index/index_config.json`: what build wrote this index, and under what
/// call-resolution policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexConfig {
    pub version: String,
    /// `None` for an index written before this field existed. Reported, not enforced: see
    /// [`CallPolicyRecord`].
    #[serde(default)]
    pub call_policy: Option<CallPolicyRecord>,
    /// Import name -> the [`ArtifactImport::hash`] it had when this index was written, for each
    /// of the project's imports that recorded one.
    ///
    /// Empty for an index written before this field existed. The field is additive, so
    /// [`INDEX_FORMAT_VERSION`] did not change for it.
    #[serde(default)]
    pub import_hashes: BTreeMap<String, String>,
    /// The engine options that change results, which the approximations register of
    /// `docs/limitations.md` names: `None` for an index written before this field existed.
    #[serde(default)]
    pub engine: Option<EngineRecord>,
}

/// The index options that change its results, recorded with the index so a result can be traced
/// to the approximations it was computed under.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EngineRecord {
    /// Whether every program path gained its `.deref` extension.
    pub deref_paths: bool,
    /// The `--mem2reg` policy the IR passes ran with, `off` for none.
    pub mem2reg: String,
    /// The fixpoint's wall-clock limit in seconds (`--index-timeout` or
    /// `CTADL_INDEX_TIMEOUT_SECS`), `None` for none.
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    /// The fixpoint's limit on the process's memory footprint in bytes
    /// (`--index-memory-limit`), `None` for none.
    #[serde(default)]
    pub memory_limit_bytes: Option<u64>,
    /// False when a limit stopped the fixpoint first, so the index holds only what was derived
    /// by then. True for a record written before this field existed.
    #[serde(default = "reached_fixpoint_default")]
    pub reached_fixpoint: bool,
    /// Which limit stopped the fixpoint, `timeout` or `memory-limit`; `None` when it reached its
    /// fixpoint.
    #[serde(default)]
    pub stop_reason: Option<String>,
    /// The engine that ran the fixpoint, always `simple`.
    pub engine: String,
    /// How the fixpoint represented a fact's conditions (`--conds`), `dnf` or `cartesian`.
    pub conds: String,
}

fn reached_fixpoint_default() -> bool {
    true
}

/// How the index resolved calls, so a query can say what it is reading.
///
/// Recorded and reported rather than checked. Only [`Self::endpoint_model_digest`] leads to a
/// warning, because a dispatch model is refused against the endpoints `ctadl index` was given
/// and a query run with different sources and sinks is asking a question the index did not
/// answer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallPolicyRecord {
    /// `"mixed"`, `"cha"`, `"hi"` or `"legacy-mixed"`.
    pub strategy: String,
    pub cha_threshold: usize,
    pub cha_threshold_interface: usize,
    pub dispatch_models: bool,
    pub dispatch_models_interface: bool,
    /// `"model-first"` or `"threshold-first"`.
    pub order: String,
    /// SHA-256 over the endpoint-declaring model files given to `ctadl index`, sorted. Empty
    /// when none were given.
    pub endpoint_model_digest: String,
}

impl std::fmt::Display for CallPolicyRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "strategy {}, cha threshold {} ({} for interfaces), dispatch models {} ({} for \
             interfaces), {}",
            self.strategy,
            self.cha_threshold,
            self.cha_threshold_interface,
            if self.dispatch_models { "on" } else { "off" },
            if self.dispatch_models_interface {
                "on"
            } else {
                "off"
            },
            self.order
        )
    }
}

/// Reads just the format version out of the `import_config.json` beside `path`, skipping the
/// compatibility check [`ArtifactImport::load`] applies.
///
/// `load` refuses a stale import outright, which is right for anything that goes on to *use*
/// it and wrong for diagnosing one: the version worth reporting is precisely the one that
/// makes `load` fail. Returns `None` when there is no readable config beside `path`.
pub fn import_format_version_beside<P: AsRef<Path>>(path: P) -> Option<String> {
    let config = path.as_ref().parent()?.join(IMPORT_CONFIG_FILE);
    let text = std::fs::read_to_string(config).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(value.get("version")?.as_str()?.to_string())
}

/// Represents our local import of an artifact
#[derive(Clone, serde::Serialize, serde::Deserialize, Debug)]
pub struct ArtifactImport {
    /// Name of the import for 'index' to reference
    pub name: String,
    pub language: ArtifactLanguage,
    /// Path to the original artifact. Absolute: it names something outside the store, which
    /// stays where it is when the store moves.
    pub artifact_path: PathBuf,
    /// The import directory for the artifact, *relative to the store root* (`imports/<name>`).
    /// Read it through [`Self::import_path`], which resolves it against the current root; that
    /// indirection is what lets a store be copied elsewhere and used from there.
    ///
    /// Deserializes from the older `import_path` key too, and [`Self::load`] rewrites an
    /// absolute value (which is what builds before this field went relative wrote) back to a
    /// store-relative one, so an old store relocates just as well as a new one.
    #[serde(alias = "import_path")]
    pub import_dir: PathBuf,
    /// The [`IMPORT_FORMAT_VERSION`] this import was written with. [`Self::load`] rejects
    /// anything else.
    pub version: String,
    /// Base address the disassembler (Ghidra) loaded the artifact at. Used to
    /// recover section-relative offsets from absolute instruction addresses
    /// (e.g. for `addr2line`). `None` for non-binary imports or older imports
    /// created before this field existed.
    #[serde(default)]
    pub image_base: Option<i64>,
    /// Hex-encoded SHA-256 content hash of the artifact, recorded once the import
    /// has successfully completed. Together with [`Self::artifact_path`] this lets
    /// `ctadl import` decide whether a re-import is necessary. `None` for
    /// older imports created before this field existed, or for an import that has
    /// not yet completed.
    #[serde(default)]
    pub hash: Option<String>,
    /// Names of imports derived from this one: the native libraries extracted out of
    /// an APK and lowered through the pcode frontend (see
    /// `ctadl_frontends::apk_native`), or an XAPK's split APKs and their libraries (see
    /// `ctadl_frontends::xapk`), or a mixed directory's one import per language (see
    /// `ctadl_frontends::mixed`). A project naming this import co-indexes
    /// these too, which is what lets the JNI bridge see both halves of the boundary
    /// from a single `ctadl import app.apk`. Empty for every other language.
    #[serde(default)]
    pub sub_imports: Vec<String>,
    /// [`IMPORT_STATUS_DONE`] once the import has finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// The front end's convention options this import was lowered under, when they are not the
    /// default: option name to value. Empty for the defaults.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub conventions: BTreeMap<String, String>,
}

impl ArtifactImport {
    /// Creates a new import in store. The config is created and saved at this point.
    ///
    /// An import is a place to store an IR program, plus whatever metadata, about artifacts.
    ///
    /// # Errors
    ///
    /// Returns an error if the path cannot be canonicalized or if there is an error creating
    /// config file.
    pub fn try_create(
        name: &str,
        language: ArtifactLanguage,
        artifact_path: &Path,
    ) -> Result<Self, Error> {
        // A `ghidra://…` server URL is not a filesystem path, so it can't (and
        // shouldn't) be canonicalized; keep it verbatim. Everything else is a real
        // path we canonicalize so stored paths are absolute and comparable.
        let artifact_path = if is_ghidra_server_url(artifact_path) {
            artifact_path.to_path_buf()
        } else {
            canonicalize(artifact_path)
                .err_context(|| format!("resolving artifact: '{}'", artifact_path.display()))?
        };
        let import_dir = StorePaths::relative_import_dir(name);
        let resolved_import_dir = StorePaths::resolve(&import_dir);
        std::fs::create_dir_all(&resolved_import_dir)
            .err_context(|| format!("creating import dir: '{}'", resolved_import_dir.display()))?;
        let result = Self {
            name: name.to_owned(),
            language,
            artifact_path,
            import_dir,
            version: IMPORT_FORMAT_VERSION.to_string(),
            image_base: None,
            hash: None,
            sub_imports: Vec::new(),
            status: None,
            conventions: BTreeMap::new(),
        };
        result.save()?;
        Ok(result)
    }

    /// Writes config to the config path
    ///
    /// # Errors
    ///
    /// If there are i/o or deserialization errors
    pub fn save(&self) -> Result<(), Error> {
        let path = self.config_path();
        let file = File::create(&path)
            .err_context(|| format!("creating import config: '{}'", path.display()))?;
        serde_json::to_writer(file, &self)
            .err_context(|| format!("writing import config: '{}'", path.display()))?;
        log::debug!(
            "wrote import configuration to '{}'",
            path::absolute(&path)?.display()
        );
        Ok(())
    }

    /// Loads config from path
    ///
    /// # Errors
    ///
    /// If there are i/o or deserialization errors, or if the import was written by an
    /// incompatible version of ctadl (see [`IMPORT_FORMAT_VERSION`]).
    #[inline]
    pub fn load<P: AsRef<Path>>(path: P) -> Result<Self, Error> {
        let path = path.as_ref();
        let file = File::open(path)
            .err_context(|| format!("opening import config: '{}'", path.display()))?;
        let mut result: Self = serde_json::from_reader(file)
            .err_context(|| format!("deserializing import config: '{}'", path.display()))?;
        // An absolute directory here was written by a build that recorded where the store
        // happened to live, so it would send a copied store back to the original. The layout is
        // fixed, so the name says what the directory is.
        if result.import_dir.is_absolute() {
            result.import_dir = StorePaths::relative_import_dir(&result.name);
        }
        // Refuse a stale import here rather than letting the caller hit an opaque `bitcode` error
        // (or a successful-but-wrong decode) when it reads the IR out of the import directory.
        if result.version != IMPORT_FORMAT_VERSION {
            return Err(Error::IncompatibleImport {
                name: result.name,
                found: result.version,
                expected: IMPORT_FORMAT_VERSION.to_string(),
                artifact_path: result.artifact_path,
            });
        }
        Ok(result)
    }

    /// Loads config using the store
    ///
    /// # Errors
    ///
    /// If there are i/o or deserialization errors
    pub fn load_by_name(name: &str) -> Result<Self, Error> {
        Self::load(Self::config_path_by_name(name))
            .err_context(|| format!("reading import '{name}'"))
    }

    /// Whether the store holds an import under `name` at all, without reading it.
    ///
    /// This tells "there is no such import" apart from "there is one and it cannot be read":
    /// a stale import still exists.
    pub fn exists_by_name(name: &str) -> bool {
        Self::config_path_by_name(name).is_file()
    }

    fn config_path_by_name(name: &str) -> PathBuf {
        StorePaths::import_path()
            .join(name)
            .join(IMPORT_CONFIG_FILE)
    }

    /// Usable path to this import's directory: [`Self::import_dir`] resolved against the store
    /// root this process is using. Every other path below hangs off it, so all of them follow
    /// the store wherever it is mounted.
    #[inline]
    pub fn import_path(&self) -> PathBuf {
        StorePaths::resolve(&self.import_dir)
    }

    /// Path to the serialized IR program for this artifact
    #[inline]
    pub fn program_path(&self) -> PathBuf {
        self.import_path().join(PROGRAM_BITCODE_FILE)
    }

    /// Path to the serialized virtual method table
    pub fn vmt_path(&self) -> PathBuf {
        self.import_path().join(VMT_BITCODE_FILE)
    }

    /// Path to the `RegisterNatives` tables recovered from this import, if it has any.
    ///
    /// Written at *import* time, so `ctadl import` -- which reuses an unchanged library's import
    /// directory -- will not create one for a library imported before this existed. Re-import
    /// with `--force` to gain it.
    pub fn jni_registry_path(&self) -> PathBuf {
        self.import_path().join(JNI_REGISTRY_FILE)
    }

    /// Path to the serialized flowy requirements
    pub fn requirements_path(&self) -> PathBuf {
        self.import_path().join("tnt-requirements.bitcode")
    }

    pub fn source_info_dir(&self) -> PathBuf {
        self.import_path().join("source-info")
    }

    /// Path to this import's config file
    #[inline]
    pub fn config_path(&self) -> PathBuf {
        self.import_path().join(IMPORT_CONFIG_FILE)
    }

    /// True if the import destination (the serialized IR program) is already present
    /// in the store. Used together with [`Self::hash`] to decide whether an import can
    /// be skipped.
    #[inline]
    pub fn destination_exists(&self) -> bool {
        self.program_path().exists()
    }

    /// Whether this import ran to completion.
    #[inline]
    pub fn is_complete(&self) -> bool {
        match self.status.as_deref() {
            Some(status) => status == IMPORT_STATUS_DONE,
            None => false,
        }
    }

    /// Marks the import named `name` finished.
    ///
    /// # Errors
    ///
    /// If the config cannot be read or written.
    pub fn mark_complete(name: &str) -> Result<(), Error> {
        let mut import = Self::load_by_name(name)?;
        import.status = Some(IMPORT_STATUS_DONE.to_string());
        import.conventions = non_default_conventions(import.language);
        import.save()
    }

    /// Records the artifact's content hash in the config and persists it. Call this
    /// once an import has completed successfully so that a later import can detect that
    /// the stored artifact is up to date.
    ///
    /// # Errors
    ///
    /// If the artifact cannot be read or the config cannot be written.
    pub fn record_artifact_hash(&mut self) -> Result<(), Error> {
        self.hash = Some(hash_artifact(&self.artifact_path)?);
        self.save()
    }

    /// Returns true if an import named `name` already exists in the store, ran to
    /// completion, its destination is present, and both the stored artifact path and
    /// content hash match `artifact_path` and its current contents. When this holds, a
    /// re-import would reproduce the same result and can be skipped.
    ///
    /// Always false for a Ghidra Server repository (`ghidra://…`), which cannot be
    /// hashed, and for an import with no recorded hash (one created before hashes were
    /// recorded), since nothing proves either is unchanged.
    ///
    /// Returns `false` (rather than erroring) when no matching import config can be
    /// loaded, so the caller falls back to performing the import.
    ///
    /// # Errors
    ///
    /// If the artifact path cannot be canonicalized or its contents cannot be hashed.
    pub fn is_up_to_date(name: &str, artifact_path: &Path) -> Result<bool, Error> {
        if is_ghidra_server_url(artifact_path) {
            return Ok(false);
        }
        let config = match Self::load_by_name(name) {
            Ok(config) => config,
            // No (readable) prior import: not up to date, so the caller imports.
            Err(_) => return Ok(false),
        };
        // The hash is recorded only after a successful import, so it already implies
        // completion; checking the mark as well costs nothing and does not lean on that.
        if !config.is_complete() || !config.destination_exists() {
            return Ok(false);
        }
        let stored_hash = match &config.hash {
            Some(hash) => hash,
            None => return Ok(false),
        };
        // Compare canonicalized paths so the stored path (always canonical) lines up.
        let artifact_path = canonicalize(artifact_path)
            .err_context(|| format!("resolving artifact: '{}'", artifact_path.display()))?;
        if config.artifact_path != artifact_path {
            return Ok(false);
        }
        Ok(*stored_hash == hash_artifact(&artifact_path)?)
    }
}

/// True if `path` is a Ghidra Server repository URL (`ghidra://…`) rather than a
/// local filesystem path. Such artifacts are addressed remotely: they are neither
/// canonicalized nor content-hashed.
pub fn is_ghidra_server_url(path: &Path) -> bool {
    path.to_string_lossy().starts_with("ghidra://")
}

/// SHA-256 over the *contents* of a set of files, independent of the order they are given in
/// and of where they live: the contents are sorted and length-prefixed, so two different sets
/// cannot collide by concatenation and the same file named two ways hashes alike.
///
/// The empty string for no files at all, which is how "none were given" is spelled in
/// [`CallPolicyRecord::endpoint_model_digest`].
pub fn hash_file_contents(paths: &[PathBuf]) -> Result<String, Error> {
    use source_info::ContentHasher;

    if paths.is_empty() {
        return Ok(String::new());
    }
    let mut contents = Vec::with_capacity(paths.len());
    for path in paths {
        contents.push(
            std::fs::read(path)
                .map_err(Error::Io)
                .err_context(|| format!("hashing model file: {}", path.display()))?,
        );
    }
    contents.sort();
    let mut hasher = ContentHasher::new();
    for data in &contents {
        hasher.update(&(data.len() as u64).to_le_bytes());
        hasher.update(data);
    }
    Ok(to_hex(&hasher.finalize()))
}

/// Computes a stable, hex-encoded SHA-256 content hash of an artifact, which may be a
/// single file or a directory (e.g. a directory of C sources or Ghidra pcode facts).
///
/// For a directory the hash covers every regular file underneath it, incorporating
/// each file's path relative to the directory and its contents, in a deterministic
/// (sorted) order so the result is independent of filesystem iteration order.
///
/// # Errors
///
/// If the artifact (or any file within it) cannot be read.
pub fn hash_artifact(path: &Path) -> Result<String, Error> {
    use source_info::ContentHasher;

    let mut hasher = ContentHasher::new();
    let mut buf = vec![0u8; HASH_BUF_LEN];
    let metadata = std::fs::symlink_metadata(path)
        .err_context(|| format!("reading artifact metadata: {}", path.display()))?;
    if metadata.is_dir() {
        let mut files = Vec::new();
        collect_files(path, &mut files)?;
        files.sort();
        for file in &files {
            let rel = file.strip_prefix(path).unwrap_or(file);
            let rel_bytes = rel.to_string_lossy();
            // Length-prefix path and contents so distinct trees can't collide by
            // concatenation.
            hasher.update(&(rel_bytes.len() as u64).to_le_bytes());
            hasher.update(rel_bytes.as_bytes());
            hash_file(&mut hasher, file, true, &mut buf)?;
        }
    } else {
        hash_file(&mut hasher, path, false, &mut buf)?;
    }
    Ok(to_hex(&hasher.finalize()))
}

/// Size of the buffer [`hash_artifact`] reads files through.
const HASH_BUF_LEN: usize = 64 * 1024;

/// Feeds the file at `path` to `hasher` as [`hash_reader`] does, with the length taken from the
/// open file's metadata. Errors name `path`.
fn hash_file(
    hasher: &mut source_info::ContentHasher,
    path: &Path,
    framed: bool,
    buf: &mut [u8],
) -> Result<(), Error> {
    File::open(path)
        .and_then(|file| {
            let len = file.metadata()?.len();
            hash_reader(hasher, file, len, framed, buf)
        })
        .err_context(|| format!("hashing artifact file: {}", path.display()))
}

/// Feeds `reader` to `hasher` through `buf`, preceded by `len` as a little-endian `u64` when
/// `framed`. Fails if `reader` does not yield exactly `len` bytes.
fn hash_reader(
    hasher: &mut source_info::ContentHasher,
    mut reader: impl std::io::Read,
    len: u64,
    framed: bool,
    buf: &mut [u8],
) -> std::io::Result<()> {
    if framed {
        hasher.update(&len.to_le_bytes());
    }
    let mut total: u64 = 0;
    loop {
        let n = match reader.read(buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    if total != len {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("file changed while hashing: expected {len} bytes, read {total}"),
        ));
    }
    Ok(())
}

/// Recursively collects regular files under `dir` into `out`.
fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), Error> {
    let entries =
        std::fs::read_dir(dir).err_context(|| format!("listing directory: {}", dir.display()))?;
    for entry in entries {
        let entry = entry.err_context(|| format!("listing directory: {}", dir.display()))?;
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path)
            .err_context(|| format!("reading file metadata: {}", path.display()))?;
        if metadata.is_dir() {
            collect_files(&path, out)?;
        } else if metadata.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// Hex-encodes a byte slice using lowercase digits.
fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{:02x}", b);
    }
    s
}

/// Which of a named import's [`ArtifactImport::sub_imports`] an [`AnalysisProject`] expands to.
///
/// Only *expanded* sub-imports are filtered. An import named explicitly is always kept, even
/// when it is also some other named import's sub-import.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SubImports {
    /// Every sub-import: an APK's native libraries, an XAPK's split APKs and their libraries.
    #[default]
    All,
    /// Every sub-import except the native libraries, i.e. those whose language is
    /// [`ArtifactLanguage::Pcode`]. An XAPK's split APKs are kept.
    NoNativeLibs,
}

impl SubImports {
    /// Whether the expanded sub-import `name` stays in the project. A sub-import whose config
    /// cannot be loaded is kept.
    fn keeps(self, name: &str) -> bool {
        match self {
            SubImports::All => true,
            SubImports::NoNativeLibs => ArtifactImport::load_by_name(name)
                .map_or(true, |import| import.language != ArtifactLanguage::Pcode),
        }
    }
}

/// An analysis project allows you to index single or multiple artifacts together.
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct AnalysisProject {
    pub name: String,
    /// Project directory, *relative to the store root* (`projects/<name>`). Read it through
    /// [`Self::dir`], which resolves it against the current root. See
    /// [`ArtifactImport::import_dir`] for why, and for how an older absolute value is handled.
    #[serde(alias = "dir")]
    pub project_dir: PathBuf,
    /// Names of the imports referred to by this project
    pub imports: Vec<String>,
}

impl AnalysisProject {
    /// Creates analysis project in the store under `name`. The `import_names` must refer to
    /// previously imported artifacts. See `ctadl_frontends::import_artifact`.
    ///
    /// # Errors
    ///
    /// If the project directory cannot be created, or there is an error creating the config
    pub fn try_create<S: AsRef<str>>(
        name: &str,
        import_names: &[S],
        sub_imports: SubImports,
    ) -> Result<AnalysisProject, Error> {
        let result = Self::ephemeral(name, import_names, sub_imports);
        let path = result.dir();
        std::fs::create_dir_all(&path)
            .map_err(Error::Io)
            .err_context(|| format!("in create project dir: {}", path.display()))?;
        result.save()?;
        Ok(result)
    }

    /// The same project value [`Self::try_create`] would build, without writing anything.
    ///
    /// Nothing that reads or writes the project's directory may be called on the result --
    /// notably [`Self::index_path`], which creates it.
    ///
    /// `sub_imports` says which expanded sub-imports to keep; see [`SubImports`].
    pub fn ephemeral<S: AsRef<str>>(
        name: &str,
        import_names: &[S],
        sub_imports: SubImports,
    ) -> AnalysisProject {
        // Expand each name to itself followed by its sub-imports, then dedup
        // (order-preserving): `index` co-indexes every argument, so a repeated program name
        // (e.g. `index p prog prog`) would codegen its facts twice and inflate every
        // relation. Indexing the same import twice is never meaningful.
        //
        // The expansion is what makes `ctadl import app.apk && ctadl index p app` pull in the
        // APK's native libraries: naming the APK names everything imported out of it. Parent
        // first, so `cli::index`'s per-import source-span scoping stays in import order.
        //
        // A name with no loadable config passes through unchanged rather than erroring --
        // a project may legitimately be created before (or without) its imports, and
        // `cli::index` has its own preflight gates that report that properly.
        let named: std::collections::HashSet<&str> =
            import_names.iter().map(|s| s.as_ref()).collect();
        let mut seen = std::collections::HashSet::new();
        let imports: Vec<String> = import_names
            .iter()
            .flat_map(|s| {
                let name = s.as_ref().to_owned();
                let subs = ArtifactImport::load_by_name(&name)
                    .map(|import| import.sub_imports)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|sub| named.contains(sub.as_str()) || sub_imports.keeps(sub));
                std::iter::once(name).chain(subs)
            })
            .filter(|n| seen.insert(n.clone()))
            .collect();
        Self {
            name: name.to_owned(),
            project_dir: StorePaths::relative_project_dir(name),
            imports,
        }
    }

    /// Load the analysis project from a path
    ///
    /// # Errors
    ///
    /// If there is an error reading or deserializing the configuration
    #[inline]
    pub fn try_load_path<P: AsRef<Path>>(path: P) -> Result<Self, Error> {
        let path = path.as_ref();
        let file =
            File::open(path).err_context(|| format!("opening config: '{}'", path.display()))?;
        let mut result: Self = serde_json::from_reader(file)
            .err_context(|| format!("deserializing config: '{}'", path.display()))?;
        // See [`ArtifactImport::load`]: an absolute directory came from a build that wrote down
        // where the store was, and would pin a copied store to the original location.
        if result.project_dir.is_absolute() {
            result.project_dir = StorePaths::relative_project_dir(&result.name);
        }
        Ok(result)
    }

    /// Load the analysis project by name from the store
    ///
    /// # Errors
    ///
    /// If there is an error reading or deserializing the configuration
    #[inline]
    pub fn try_load_name(name: &str) -> Result<Self, Error> {
        let path = StorePaths::projects_path()
            .join(name)
            .join(PROJECT_CONFIG_FILE);
        // No context of its own: `try_load_path` already names this path in every error it
        // returns, and repeating it here just doubles the line in the chain.
        Self::try_load_path(&path)
    }

    /// Loads artifact imports. Each item in the iterator may throw an error; see
    /// [`ArtifactImport::load`] for what those errors are.
    #[inline]
    pub fn iter_imports(&self) -> impl Iterator<Item = Result<ArtifactImport, Error>> {
        self.imports
            .iter()
            .map(|name| ArtifactImport::load_by_name(name.as_ref()))
    }

    /// Usable path to this project's directory: [`Self::project_dir`] resolved against the store
    /// root this process is using.
    #[inline]
    pub fn dir(&self) -> PathBuf {
        StorePaths::resolve(&self.project_dir)
    }

    pub fn config_path(&self) -> PathBuf {
        self.dir().join(PROJECT_CONFIG_FILE)
    }

    /// The path to the folder where the result of 'index' should be stored. Ensures the path is
    /// created.
    ///
    /// # Errors
    ///
    /// If there is an error creating the path
    #[inline]
    pub fn index_path(&self) -> Result<PathBuf, Error> {
        let path = self.dir().join("index");
        std::fs::create_dir_all(&path)
            .map_err(Error::Io)
            .err_context(|| format!("in create index dir: '{}'", path.display()))?;
        Ok(path)
    }

    /// Drops the index stamp, so the index reads as unfinished.
    ///
    /// # Errors
    ///
    /// If the index directory cannot be created, or the stamp is there and cannot be removed.
    #[inline]
    pub fn clear_index_config(&self) -> Result<(), Error> {
        let path = self.index_path()?.join(INDEX_CONFIG_FILE);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            // Nothing to drop.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).err_context(|| format!("removing index config: '{}'", path.display())),
        }
    }

    /// Stamps the index directory with [`INDEX_FORMAT_VERSION`].
    ///
    /// Call this *last* in `index`, after every table is on disk, so a run that dies partway
    /// through leaves no stamp claiming the index is readable.
    ///
    /// # Errors
    ///
    /// If there is an error creating the index dir, or serializing or writing the config
    #[inline]
    pub fn write_index_config(
        &self,
        call_policy: Option<CallPolicyRecord>,
        engine: Option<EngineRecord>,
    ) -> Result<(), Error> {
        // An import that cannot be loaded, or never recorded a hash, is left out: there is
        // nothing to compare it against later.
        let import_hashes: BTreeMap<String, String> = self
            .iter_imports()
            .filter_map(Result::ok)
            .filter_map(|import| Some((import.name, import.hash?)))
            .collect();
        let path = self.index_path()?.join(INDEX_CONFIG_FILE);
        let file = File::create(&path)
            .err_context(|| format!("creating index config: '{}'", path.display()))?;
        serde_json::to_writer(
            file,
            &IndexConfig {
                version: INDEX_FORMAT_VERSION.to_string(),
                call_policy,
                import_hashes,
                engine,
            },
        )
        .err_context(|| format!("writing index config: '{}'", path.display()))?;
        Ok(())
    }

    /// The call policy this project's index was built under, or `None` for an index written
    /// before the stamp existed or with no readable config.
    pub fn index_call_policy(&self) -> Option<CallPolicyRecord> {
        self.index_config()?.call_policy
    }

    /// This project's index config, or `None` when there is no readable one.
    pub fn index_config(&self) -> Option<IndexConfig> {
        let path = self.dir().join("index").join(INDEX_CONFIG_FILE);
        let file = File::open(path).ok()?;
        serde_json::from_reader(file).ok()
    }

    /// Whether `ctadl index` ever finished for this project.
    #[inline]
    pub fn has_index(&self) -> bool {
        self.dir().join("index").join(INDEX_CONFIG_FILE).is_file()
    }

    /// Refuses an index written by an incompatible build.
    ///
    /// Every reader of a project's `index/` calls this before touching a table. The decoders
    /// below it are infallible-by-construction for anything this build wrote, so they panic
    /// rather than silently substitute a default -- this check is what turns that panic into an
    /// actionable "re-run `ctadl index`".
    ///
    /// # Errors
    ///
    /// [`Error::IncompatibleIndex`] if the version is missing or does not match
    /// [`INDEX_FORMAT_VERSION`]; [`Error::Io`] / [`Error::Json`] on a malformed config file.
    #[inline]
    pub fn check_index_config(&self) -> Result<(), Error> {
        let path = self.dir().join("index").join(INDEX_CONFIG_FILE);
        // A missing config file is an index from before the version gate existed, which is
        // exactly the stale-encoding case this is here to catch.
        let found = match File::open(&path) {
            Ok(file) => {
                let config: IndexConfig = serde_json::from_reader(file)
                    .err_context(|| format!("deserializing index config: '{}'", path.display()))?;
                config.version
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => "1 (or older)".to_string(),
            Err(e) => {
                return Err(e)
                    .err_context(|| format!("opening index config: '{}'", path.display()));
            }
        };
        if found != INDEX_FORMAT_VERSION {
            return Err(Error::IncompatibleIndex {
                project: self.name.clone(),
                found,
                expected: INDEX_FORMAT_VERSION.to_string(),
            });
        }
        Ok(())
    }

    /// Save the analysis project configuration
    ///
    /// # Errors
    ///
    /// If there is an error serializing or writing the configuration
    #[inline]
    pub fn save(&self) -> Result<(), Error> {
        let path = self.config_path();
        let file = File::create(&path)
            .err_context(|| format!("creating project config: '{}'", path.display()))?;
        serde_json::to_writer(file, &self)
            .err_context(|| format!("writing project config: '{}'", path.display()))?;
        log::debug!(
            "wrote project configuration to '{}'",
            path::absolute(&path)?.display()
        );
        Ok(())
    }
}

/// Encodes the store paths we use for things
pub struct StorePaths {}

impl StorePaths {
    /// Subdirectory of the root holding imported artifacts.
    pub const IMPORTS: &'static str = "imports";

    /// Subdirectory of the root holding analysis projects.
    pub const PROJECTS: &'static str = "projects";

    /// Root of the store. By default, this is the "ctadl" directory in `XDG_STATE_HOME`. That
    /// behavior can be customized by calling [`init_store_path`] BEFORE any store interaction.
    /// Always absolute, so a store-relative path resolves the same no matter what the current
    /// directory is.
    #[inline]
    pub fn root() -> &'static Path {
        STORE_PATH.get_or_init(default_store_path).as_path()
    }

    /// Resolves a store-relative path (such as [`ArtifactImport::import_dir`]) against the root.
    #[inline]
    pub fn resolve<P: AsRef<Path>>(relative: P) -> PathBuf {
        Self::root().join(relative)
    }

    /// Artifacts are imported to the "imports" subdirectory of the root
    #[inline]
    pub fn import_path() -> PathBuf {
        Self::resolve(Self::IMPORTS)
    }

    /// Analysis projects are stored in the "projects" subdirectory of the root
    #[inline]
    pub fn projects_path() -> PathBuf {
        Self::resolve(Self::PROJECTS)
    }

    /// Where the import named `name` lives, relative to the root. This is the form that goes
    /// into a config file; [`Self::resolve`] turns it back into a usable path.
    #[inline]
    pub fn relative_import_dir(name: &str) -> PathBuf {
        Path::new(Self::IMPORTS).join(name)
    }

    /// Where the project named `name` lives, relative to the root. See
    /// [`Self::relative_import_dir`].
    #[inline]
    pub fn relative_project_dir(name: &str) -> PathBuf {
        Path::new(Self::PROJECTS).join(name)
    }
}

/// Returns the last path component, the artifact name, of a path. If there is no such component,
/// errors.
pub fn artifact_name<'a>(artifact: &'a Path) -> Result<Component<'a>, Error> {
    artifact.components().next_back().ok_or(Error::Path {
        message: "no last path component".to_string(),
    })
}

#[allow(dead_code)]
pub(crate) fn get_xdg_config_home() -> PathBuf {
    env::var("XDG_CONFIG_HOME")
        .ok()
        .map(PathBuf::from)
        .or_else(|| {
            let home = std::env::home_dir()?;
            Some(home.join(".config"))
        })
        .unwrap()
}

#[allow(dead_code)]
pub(crate) fn get_xdg_data_home() -> PathBuf {
    env::var("XDG_DATA_HOME")
        .ok()
        .map(PathBuf::from)
        .or_else(|| {
            let home = std::env::home_dir()?;
            Some(home.join(".local").join("share"))
        })
        .unwrap()
}

pub(crate) fn get_xdg_state_home() -> PathBuf {
    env::var("XDG_STATE_HOME")
        .ok()
        .map(PathBuf::from)
        .or_else(|| {
            let home = std::env::home_dir()?;
            Some(home.join(".local").join("state"))
        })
        .unwrap()
}

#[allow(dead_code)]
pub(crate) fn get_xdg_cache_home() -> PathBuf {
    env::var("XDG_CACHE_HOME")
        .ok()
        .map(PathBuf::from)
        .or_else(|| {
            let home = std::env::home_dir()?;
            Some(home.join(".cache"))
        })
        .unwrap()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ArtifactLanguage {
    /// Treat as JVM bytecode inputs (e.g., .class)
    Jvm,
    /// Treat as JVM bytecode JAR inputs
    Jar,
    /// Treat as Android DEX inputs (e.g., .dex)
    Dex,
    /// Treat as Android APK inputs
    Apk,
    /// Treat as an Android app bundle (`.xapk`): a ZIP of split APKs, imported one split each.
    Xapk,
    /// Treat as C files
    C,
    /// Treat as Lua source files
    Lua,
    /// Export pcode via Ghidra, from a binary, an existing Ghidra project, or a
    /// Ghidra Server repository URL (`ghidra://…`).
    Pcode,
    /// Treat as Flowy file
    Flowy,
    /// Treat as a .NET assembly (`.dll`/`.exe` with CLI metadata), or a directory of them
    Cil,
    /// A directory holding sources in more than one language: no code of its own, and one
    /// sub-import per language.
    Mixed,
    /// Treat as PHP source files
    Php,
    /// Python source or compiled bytecode.
    Python,
}

impl ArtifactLanguage {
    /// Every language, in the order [`Self::name`] documents them. Exists so error messages can
    /// enumerate the accepted spellings without a second list to keep in sync.
    pub const ALL: &'static [ArtifactLanguage] = &[
        ArtifactLanguage::Jvm,
        ArtifactLanguage::Jar,
        ArtifactLanguage::Dex,
        ArtifactLanguage::Apk,
        ArtifactLanguage::Xapk,
        ArtifactLanguage::C,
        ArtifactLanguage::Lua,
        ArtifactLanguage::Python,
        ArtifactLanguage::Pcode,
        ArtifactLanguage::Flowy,
        ArtifactLanguage::Cil,
        ArtifactLanguage::Mixed,
        ArtifactLanguage::Php,
    ];

    /// The lowercase spelling a model generator's `in` block uses. Distinct from the
    /// [`ctadl_ir::cir::call::VirtualMethodTable`] variant on purpose: the VMT cannot tell `dex`
    /// from `apk` from `jar`, and `in` must.
    pub fn name(self) -> &'static str {
        match self {
            ArtifactLanguage::Jvm => "jvm",
            ArtifactLanguage::Jar => "jar",
            ArtifactLanguage::Dex => "dex",
            ArtifactLanguage::Apk => "apk",
            ArtifactLanguage::Xapk => "xapk",
            ArtifactLanguage::C => "c",
            ArtifactLanguage::Lua => "lua",
            ArtifactLanguage::Php => "php",
            ArtifactLanguage::Python => "python",
            ArtifactLanguage::Pcode => "pcode",
            ArtifactLanguage::Flowy => "flowy",
            ArtifactLanguage::Cil => "cil",
            ArtifactLanguage::Mixed => "mixed",
        }
    }

    /// Inverse of [`Self::name`]. `None` for anything else, which callers report as an error
    /// rather than silently dropping -- a scope naming a language that does not exist would
    /// otherwise admit nothing and look like an app with no cross-language flow.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|l| l.name() == name)
    }
}

impl std::fmt::Display for ArtifactLanguage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

// XDG_RUNTIME_DIR, if it doesn't exist, requires creating something temporary, and I'd like that
// to be dropped on program exit, so I just didn't implement it yet.

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum DetectLanguage {
    Jadx,
}

#[derive(Debug, Default)]
pub struct LanguageSet {
    mems: HashSet<DetectLanguage>,
}

impl LanguageSet {
    pub fn insert(&mut self, lang: DetectLanguage) {
        self.mems.insert(lang);
    }

    pub fn contains(&self, lang: DetectLanguage) -> bool {
        self.mems.contains(&lang)
    }
}

impl std::iter::FromIterator<DetectLanguage> for LanguageSet {
    fn from_iter<T>(iter: T) -> Self
    where
        T: IntoIterator<Item = DetectLanguage>,
    {
        Self {
            mems: iter.into_iter().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A store written under an older import format is refused with the message that says to
    /// re-import, rather than reaching the positional `bitcode` decoder that would fail
    /// opaquely on it.
    #[test]
    fn stale_import_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join(IMPORT_CONFIG_FILE);
        std::fs::write(
            &path,
            serde_json::json!({
                "name": "app",
                "language": "Dex",
                "artifact_path": "/nonexistent/app.apk",
                "import_dir": "imports/app",
                "version": "7",
            })
            .to_string(),
        )
        .expect("write config");
        let err = ArtifactImport::load(&path).expect_err("stale import accepted");
        let message = err.to_string();
        assert!(message.contains("import format 7"), "{message}");
        assert!(message.contains("re-import it"), "{message}");
    }

    /// An index written before `import_hashes` existed still loads, with no hashes.
    #[test]
    fn an_index_config_without_import_hashes_loads() {
        let config: IndexConfig = serde_json::from_value(serde_json::json!({
            "version": INDEX_FORMAT_VERSION,
            "call_policy": null,
        }))
        .expect("old index config");
        assert_eq!(config.version, INDEX_FORMAT_VERSION);
        assert!(config.import_hashes.is_empty());

        let config: IndexConfig = serde_json::from_value(serde_json::json!({
            "version": INDEX_FORMAT_VERSION,
            "engine": {
                "alias_rule": true,
                "deref_paths": false,
                "mem2reg": "off",
                "engine": "simple",
                "conds": "dnf",
            },
        }))
        .expect("old engine record");
        let engine = config.engine.expect("engine record");
        assert_eq!(engine.timeout_secs, None);
        assert!(engine.reached_fixpoint);
        assert_eq!(engine.memory_limit_bytes, None);
        assert_eq!(engine.stop_reason, None);
        assert_eq!(engine.engine, "simple");
    }

    /// Hashes an artifact as `hash_artifact` does, but reads each file whole: the reference
    /// digest the streaming hash must match.
    fn whole_file_hash_artifact(path: &Path) -> String {
        let mut hasher = source_info::ContentHasher::new();
        if path.is_dir() {
            let mut files = Vec::new();
            collect_files(path, &mut files).expect("collect files");
            files.sort();
            for file in &files {
                let rel = file.strip_prefix(path).unwrap_or(file);
                let rel_bytes = rel.to_string_lossy();
                hasher.update(&(rel_bytes.len() as u64).to_le_bytes());
                hasher.update(rel_bytes.as_bytes());
                let data = std::fs::read(file).expect("read file");
                hasher.update(&(data.len() as u64).to_le_bytes());
                hasher.update(&data);
            }
        } else {
            hasher.update(&std::fs::read(path).expect("read file"));
        }
        to_hex(&hasher.finalize())
    }

    /// `len` bytes that do not repeat with the buffer's period.
    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn hash_artifact_digest_unchanged() {
        let dir = tempfile::tempdir().expect("temp dir");
        for len in [0, 1, 65_535, 65_536, 65_537, 200_000] {
            let path = dir.path().join(format!("file-{len}"));
            std::fs::write(&path, pattern(len)).expect("write file");
            assert_eq!(
                hash_artifact(&path).expect("hash"),
                whole_file_hash_artifact(&path),
                "single file of {len} bytes"
            );
        }

        let tree = dir.path().join("tree");
        std::fs::create_dir_all(tree.join("a/b/c")).expect("mkdir");
        std::fs::create_dir_all(tree.join("d")).expect("mkdir");
        std::fs::write(tree.join("top.txt"), b"top").expect("write");
        std::fs::write(tree.join("a/empty"), b"").expect("write");
        std::fs::write(tree.join("a/b/exact"), pattern(HASH_BUF_LEN)).expect("write");
        std::fs::write(tree.join("a/b/c/big"), pattern(3 * HASH_BUF_LEN + 7)).expect("write");
        std::fs::write(tree.join("d/small"), b"small").expect("write");
        assert_eq!(
            hash_artifact(&tree).expect("hash"),
            whole_file_hash_artifact(&tree),
            "directory tree"
        );

        let empty = dir.path().join("empty-dir");
        std::fs::create_dir(&empty).expect("mkdir");
        assert_eq!(
            hash_artifact(&empty).expect("hash"),
            whole_file_hash_artifact(&empty),
            "empty directory"
        );
    }

    #[test]
    fn hash_artifact_known_digests() {
        let dir = tempfile::tempdir().expect("temp dir");
        let hello = dir.path().join("hello");
        std::fs::write(&hello, b"hello").expect("write");
        assert_eq!(
            hash_artifact(&hello).expect("hash"),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        let empty = dir.path().join("empty");
        std::fs::write(&empty, b"").expect("write");
        assert_eq!(
            hash_artifact(&empty).expect("hash"),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    /// Returns `Interrupted` on its first read, then reads from `inner`.
    struct InterruptOnce<R> {
        interrupted: bool,
        inner: R,
    }

    impl<R: std::io::Read> std::io::Read for InterruptOnce<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.interrupted {
                self.interrupted = true;
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            self.inner.read(buf)
        }
    }

    #[test]
    fn hash_reader_rejects_length_mismatch() {
        use std::io::Cursor;
        let bytes = pattern(10);
        let mut buf = vec![0u8; 4];
        for len in [9, 11] {
            let mut hasher = source_info::ContentHasher::new();
            let err = hash_reader(&mut hasher, Cursor::new(&bytes), len, true, &mut buf)
                .expect_err("length mismatch accepted");
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "len {len}");
        }

        let mut plain = source_info::ContentHasher::new();
        hash_reader(&mut plain, Cursor::new(&bytes), 10, false, &mut buf).expect("hash");
        let mut interrupted = source_info::ContentHasher::new();
        let reader = InterruptOnce {
            interrupted: false,
            inner: Cursor::new(&bytes),
        };
        hash_reader(&mut interrupted, reader, 10, false, &mut buf).expect("hash");
        assert_eq!(interrupted.finalize(), plain.finalize());
    }

    #[test]
    fn hash_artifact_missing_file_errors() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("no-such-artifact");
        let err = hash_artifact(&missing).expect_err("missing file hashed");
        let message = err.to_string();
        assert!(
            message.contains(&missing.display().to_string()),
            "{message}"
        );
    }
}
