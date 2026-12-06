/*! Picks a front end for an artifact and turns it into CTADL IR.

The language front ends sit below this crate, one crate per language. None of them knows about
the others. The engine, `ctadl-ascent`, sits above. This crate holds the part in between: the
`match import.language` that picks a front end, plus the two container formats, which are ways
of packaging other artifacts rather than languages of their own:

* an APK. Its Java half is Dex. Its native half is a set of `.so` files, each imported through
  the pcode front end ([`apk_native`]).
* an app bundle (`.xapk`), which is a ZIP file of split APKs. Each one is imported recursively
  ([`xapk`]).

Neither one can live in `ctadl-dex`, because that would pull Ghidra into a crate that exists in
order to avoid it. A directory holding sources in several languages is a container too: each
language is imported on its own ([`mixed`]).

# Features

A program that uses this crate says which languages it reads. The default set is `dex`, `jvm`
and `apk`. `pcode`, `lua`, `php`, `python`, `c`, `xapk`, `flowy` and `cil` are off unless asked for.
Each one adds a single front-end crate and the matching `ctadl-import` error variants.

[`ArtifactLanguage`] always lists every language, whatever is enabled. It is an enum, so the
unused names cost nothing, and `--help` should keep naming every language the tool knows about.
The features control the match arms instead. Ask for a language that was left out and the import
fails with [`Error::NothingToImport`], which names the feature that would turn it on. The
command-line flag itself still parses.

Turning on `apk` turns on `dex`, but not `pcode`. An APK imported without `pcode` still gets its
Java half, and the import reports that this build has no native front end. That is the same
outcome as importing an APK on a machine that has no Ghidra, which is common and supported.
*/

#[cfg(feature = "apk")]
pub mod apk_native;
#[cfg(feature = "apk")]
pub mod budget;
#[cfg(feature = "flowy")]
pub mod flowy;
pub mod mixed;
#[cfg(feature = "xapk")]
pub mod xapk;

use ctadl_import::error::{Error, ErrorContext};
use ctadl_import::notifications::{NOTIFICATIONS_FILE, Notifications};
use ctadl_import::project::{ArtifactImport, ArtifactLanguage};
use ctadl_ir::{ProgramInfo, ssa};

/// Settings for one import, beyond the artifact itself and its language.
///
/// The first three fields matter only for an APK, the one artifact that imports other
/// artifacts out of itself: its native libraries. See [`apk_native`]. Then come the CIL front
/// end's assembly selection and Ghidra's thread count. [`Default`] gives the simple behavior,
/// which is to import everything an APK holds, reuse nothing, leave the .NET framework out,
/// and let Ghidra use every core.
#[derive(Debug, Clone, Copy)]
pub struct ImportOptions<'a> {
    /// Reuse a sub-import that was already done, when the artifact hash stored with it still
    /// matches, instead of importing it again. [`Default`] leaves it off. Skipping saves much
    /// time, because each sub-import is a full disassembly run.
    pub skip_existing: bool,
    /// Import the native libraries packaged inside an APK. On by default.
    pub native_libs: bool,
    /// Import the libraries for this ABI instead of the preferred one. See
    /// `dex_reader::apk::ABI_PREFERENCE`.
    pub native_abi: Option<&'a str>,
    /// Import a .NET directory's framework assemblies too, rather than only reading their
    /// metadata. Off by default.
    pub cil_include_framework: bool,
    /// How many cores an import may use. For a single native artifact, this is how many
    /// threads Ghidra may use. For an APK's native libraries or a bundle's splits, which are
    /// imported several at once, it is the core budget they share (see [`budget`]). `0`, the
    /// default, leaves a single Ghidra run every core the OS reports, and sets the shared
    /// budget to [`budget::DEFAULT_MAX_CORES`] or the cores the OS reports, whichever is fewer.
    pub jobs: usize,
}

impl Default for ImportOptions<'_> {
    fn default() -> Self {
        Self {
            skip_existing: false,
            native_libs: true,
            native_abi: None,
            cil_include_framework: false,
            jobs: 0,
        }
    }
}

/// Builds the error a match arm returns when its language was left out of the build.
///
/// This reuses [`Error::NothingToImport`] on purpose instead of adding a new variant. From the
/// caller's point of view, this build really does have nothing it can import out of that
/// artifact. The message names the feature that would change that.
// This function is unused when every language is enabled, which is how `ctadl-ascent` builds
// it, and used in every smaller build. Both are fine, and listing the whole feature set in a
// `cfg_attr` to say so is not worth it.
#[allow(dead_code)]
fn unsupported(language: ArtifactLanguage, feature: &str) -> Error {
    Error::NothingToImport {
        message: format!(
            "this build cannot import {language} artifacts: it was compiled without \
             ctadl-frontends' `{feature}` feature"
        ),
    }
}

/// What a front end built out of one artifact.
#[derive(Debug, Default)]
pub struct Imported {
    pub program_info: ProgramInfo,
    /// What the import has to say about the program; see [`ctadl_import::notifications`].
    pub notifications: Notifications,
}

/// Imports one artifact into a [`ProgramInfo`] and its notifications, picking the front end from
/// its language.
///
/// This writes to the store only when an artifact produces other imports, such as an APK's
/// native libraries or a bundle's split APKs. Those have to be finished before this function
/// returns. Saving the result is up to the caller. See [`import_and_save`], or
/// [`open_or_import`] for the whole round trip.
pub fn import_artifact(
    import: &ArtifactImport,
    opts: ImportOptions<'_>,
) -> Result<Imported, Error> {
    import_artifact_in(import, opts, None)
}

/// The budget a container's sub-imports run under when the container is itself one of several
/// imports sharing one; `None` gives the container a budget of its own. See [`budget`].
#[cfg(feature = "apk")]
type BudgetRef<'a> = Option<&'a budget::Budget>;
/// Without the `apk` feature no container is compiled in, and there is nothing to share.
#[cfg(not(feature = "apk"))]
type BudgetRef<'a> = Option<&'a std::convert::Infallible>;

/// [`import_artifact`], with the budget a container's sub-imports run under.
// Only the container-format arms read `budget`, and the APK and bundle arms are compiled only
// with the `apk` feature.
#[cfg_attr(not(feature = "apk"), allow(unused_variables))]
fn import_artifact_in(
    import: &ArtifactImport,
    opts: ImportOptions<'_>,
    budget: BudgetRef<'_>,
) -> Result<Imported, Error> {
    use ArtifactLanguage::*;
    log::info!(
        "importing {} artifact '{}' from {}",
        import.language,
        import.name,
        import.artifact_path.display()
    );
    #[cfg_attr(
        not(any(feature = "dex", feature = "jvm", feature = "php", feature = "python")),
        allow(unused_mut)
    )]
    let mut notifications = Notifications::new();
    let program_info = match &import.language {
        #[cfg(feature = "dex")]
        Dex => {
            let dex = ctadl_dex::import_dex(&import.artifact_path)?;
            notifications.extend(dex.notifications, None);
            dex.program_info
        }
        #[cfg(not(feature = "dex"))]
        Dex => return Err(unsupported(Dex, "dex")),

        #[cfg(feature = "apk")]
        Apk => {
            let apk = import_apk(import, opts, budget)?;
            notifications.extend(apk.notifications, None);
            apk.program_info
        }
        #[cfg(not(feature = "apk"))]
        Apk => return Err(unsupported(Apk, "apk")),

        #[cfg(feature = "xapk")]
        Xapk => {
            let sub_imports = xapk::import_bundle_in(import, opts, budget)?;
            record_sub_imports(import, sub_imports)?;
            ProgramInfo::default()
        }
        #[cfg(not(feature = "xapk"))]
        Xapk => return Err(unsupported(Xapk, "xapk")),

        Mixed => {
            record_sub_imports(import, mixed::import_languages(import, opts)?)?;
            ProgramInfo::default()
        }

        #[cfg(feature = "jvm")]
        Jar => {
            let jar = ctadl_jvm::import_jar(&import.artifact_path)?;
            notifications.extend(jar.notifications, None);
            jar.program_info
        }
        #[cfg(feature = "jvm")]
        Jvm => {
            let class = ctadl_jvm::import_class(&import.artifact_path)?;
            notifications.extend(class.notifications, None);
            class.program_info
        }
        #[cfg(not(feature = "jvm"))]
        Jar => return Err(unsupported(Jar, "jvm")),
        #[cfg(not(feature = "jvm"))]
        Jvm => return Err(unsupported(Jvm, "jvm")),

        #[cfg(feature = "pcode")]
        Pcode => ctadl_pcode::import_pcode(import, opts.jobs)?,
        #[cfg(not(feature = "pcode"))]
        Pcode => return Err(unsupported(Pcode, "pcode")),

        #[cfg(feature = "lua")]
        Lua => ctadl_lua::import_lua(&import.artifact_path)?,
        #[cfg(not(feature = "lua"))]
        Lua => return Err(unsupported(Lua, "lua")),

        #[cfg(feature = "php")]
        Php => {
            let php = ctadl_php::import_php(&import.artifact_path)?;
            notifications.extend(php.notifications, None);
            php.program_info
        }
        #[cfg(not(feature = "php"))]
        Php => return Err(unsupported(Php, "php")),

        #[cfg(feature = "python")]
        Python => {
            let python = ctadl_python::import_python(&import.artifact_path)?;
            notifications.extend(python.notifications, None);
            python.program_info
        }
        #[cfg(not(feature = "python"))]
        Python => return Err(unsupported(Python, "python")),

        #[cfg(feature = "flowy")]
        Flowy => flowy::import(import)?,
        #[cfg(not(feature = "flowy"))]
        Flowy => return Err(unsupported(Flowy, "flowy")),

        #[cfg(feature = "c")]
        C => ctadl_c::import_c(&import.artifact_path)?,
        #[cfg(not(feature = "c"))]
        C => return Err(unsupported(C, "c")),

        #[cfg(feature = "cil")]
        Cil => ctadl_cil::import_path_with(
            &import.artifact_path,
            &ctadl_cil::ImportOptions {
                include_framework: opts.cil_include_framework,
                ..Default::default()
            },
        )?,
        #[cfg(not(feature = "cil"))]
        Cil => return Err(unsupported(Cil, "cil")),
    };
    log::info!(
        "'{}': imported {} function(s)",
        import.name,
        program_info.program.functions.len()
    );
    Ok(Imported {
        program_info,
        notifications,
    })
}

/// Imports an APK: the Java half from `classes*.dex` and the native half from `lib/<abi>/`.
///
/// The two halves are independent, and the native half is mostly time spent waiting on Ghidra,
/// so when the APK has Dex they run at the same time, under one [`budget::Budget`] (the caller's,
/// or one built from `opts.jobs`). Otherwise -- no Dex, or a file whose ZIP directory cannot even
/// be listed -- the Dex half runs first, which is cheap then, and is what fails quickly on a file
/// that is not really an APK, before any native library is extracted or handed to Ghidra.
#[cfg(feature = "apk")]
fn import_apk(
    import: &ArtifactImport,
    opts: ImportOptions<'_>,
    budget: BudgetRef<'_>,
) -> Result<Imported, Error> {
    let own_budget;
    let budget = match budget {
        Some(budget) => budget,
        None => {
            own_budget = budget::Budget::from_jobs(opts.jobs);
            &own_budget
        }
    };
    let path = &import.artifact_path;
    let dex_size = dex_reader::apk::dex_size_of_file(path).unwrap_or(0);
    if dex_size > 0 {
        // Asked for before the native half starts asking, so the Dex starts first.
        let turn = budget.dex_turn();
        let grant = budget.acquire(budget::Request {
            cores: 1,
            mib: dex_lowering_mib(dex_size),
        });
        // A Dex half that fails fails the import, so the native half starts no further library
        // once it has.
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let (java, native) = std::thread::scope(|scope| {
            let native = budget::spawn_scoped(scope, || {
                apk_native::import_native_libs_in(import, opts, Some(budget), Some(&cancel))
            });
            let java = budget.install(|| ctadl_dex::import_apk(path));
            if java.is_err() {
                cancel.store(true, std::sync::atomic::Ordering::Release);
            }
            drop(grant);
            drop(turn);
            (java, native.join())
        });
        let ctadl_dex::ApkImport {
            program_info,
            notifications,
            dex_count,
        } = java?;
        log::info!(
            "{}: {} classes*.dex entr{}",
            path.display(),
            dex_count,
            if dex_count == 1 { "y" } else { "ies" },
        );
        let native = native.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        record_sub_imports(import, native?)?;
        return Ok(Imported {
            program_info,
            notifications,
        });
    }

    let ctadl_dex::ApkImport {
        program_info,
        notifications,
        dex_count,
    } = budget.install(|| ctadl_dex::import_apk(path))?;
    if dex_count > 0 {
        log::info!(
            "{}: {} classes*.dex entr{}",
            import.artifact_path.display(),
            dex_count,
            if dex_count == 1 { "y" } else { "ies" },
        );
    }
    // A split APK from an app bundle has no Dex of its own, so its libraries are the whole
    // import. Check this before extracting anything, for two reasons. An APK with neither half
    // then fails right away. And the reported reason describes what is in the APK, rather than
    // how far `import_native_libs` got with it, since that function also returns no
    // sub-imports when Ghidra is missing.
    if dex_count == 0 {
        apk_native::require_native_libs(&import.artifact_path)?;
        if opts.native_libs {
            log::info!(
                "{}: no classes*.dex entries; importing as a native-only split APK",
                import.artifact_path.display(),
            );
        } else {
            // This is not an error, because the user asked for it. But the import will be
            // empty, and that is worth saying out loud.
            log::warn!(
                "{}: no classes*.dex entries and --no-native-libs was passed, so this \
                 import will be empty",
                import.artifact_path.display(),
            );
        }
    }
    record_sub_imports(
        import,
        apk_native::import_native_libs_in(import, opts, Some(budget), None)?,
    )?;
    Ok(Imported {
        program_info,
        notifications,
    })
}

/// The memory, in MiB, lowering `dex_size` bytes of Dex takes in this process, for
/// [`budget::Budget`]: about 56 bytes per byte of Dex, which is what large apps measure, plus a
/// fixed part.
#[cfg(feature = "apk")]
fn dex_lowering_mib(dex_size: u64) -> u64 {
    512 + dex_size.saturating_mul(56) / (1 << 20)
}

/// Runs [`import_artifact`] and then writes the result to the store. This is what `ctadl
/// import` does for one artifact, and what a container format does for each artifact it
/// unpacks. The notifications go to the import's `notifications.sarif`; with none, the file is
/// removed, so an earlier import's do not outlive it.
pub fn import_and_save(import: &ArtifactImport, opts: ImportOptions<'_>) -> Result<(), Error> {
    import_and_save_in(import, opts, None)
}

/// [`import_and_save`] under a budget shared with other imports; see [`import_artifact_in`].
fn import_and_save_in(
    import: &ArtifactImport,
    opts: ImportOptions<'_>,
    budget: BudgetRef<'_>,
) -> Result<(), Error> {
    let Imported {
        program_info,
        notifications,
    } = import_artifact_in(import, opts, budget)?;
    let dir = import.import_path();
    if notifications.is_empty() {
        let path = dir.join(NOTIFICATIONS_FILE);
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e).err_context(|| format!("removing {}", path.display()));
            }
            _ => {}
        }
    } else {
        notifications
            .save(&dir)
            .err_context(|| format!("writing notifications to {}", dir.display()))?;
    }
    log::debug!("encoding");
    ctadl_import::save_program_info(program_info, import)
}

/// Records, in an artifact's own config, the imports it produced out of itself.
///
/// This reloads the config instead of saving the caller's copy back, because a sub-import may
/// have changed the parent's config in the meantime. The caller reloads after this call to see
/// the names written here.
fn record_sub_imports(import: &ArtifactImport, sub_imports: Vec<String>) -> Result<(), Error> {
    if sub_imports.is_empty() {
        return Ok(());
    }
    log::info!(
        "'{}': {} sub-import(s) indexed alongside it: {}",
        import.name,
        sub_imports.len(),
        sub_imports.join(", ")
    );
    let mut updated = ArtifactImport::load_by_name(&import.name)?;
    updated.sub_imports = sub_imports;
    updated.save()
}

/// Imports the artifact if it is missing or out of date, then opens it. This is what another
/// tool wants when it has an artifact in hand and does not care whether the store already holds
/// an import of it.
///
/// `artifact` is the file on disk. `name` is what the import is called in the store. The import
/// is redone when the store holds nothing under that name, or when the content hash recorded
/// for it no longer matches `artifact`. The IR then comes back through
/// [`ctadl_import::open_import`], so it gets the same version check as `ctadl index`, and the
/// passes `pipeline` names.
pub fn open_or_import(
    name: &str,
    artifact: &std::path::Path,
    language: ArtifactLanguage,
    opts: ImportOptions<'_>,
    pipeline: ssa::Pipeline,
) -> Result<ProgramInfo, Error> {
    if !ArtifactImport::is_up_to_date(name, artifact)? {
        let import = ArtifactImport::try_create(name, language, artifact)?;
        import_and_save(&import, opts)?;
        // `import_artifact` may have rewritten the config, adding sub-imports or a Ghidra
        // image base. So record the hash on a freshly loaded copy, not on the one created
        // above.
        let mut import = ArtifactImport::load_by_name(name)?;
        import
            .record_artifact_hash()
            .err_context(|| format!("recording the artifact hash of import '{name}'"))?;
    }
    ctadl_import::open_import(name, pipeline)
}
