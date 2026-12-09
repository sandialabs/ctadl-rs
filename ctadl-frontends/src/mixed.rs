/*! A directory holding sources in more than one language.

One import is one IR program in one language, but a project indexes any set of imports together.
So a directory with, say, `.c` and `.lua` files is imported as a container, of language
[`ArtifactLanguage::Mixed`], that holds no code itself and records one sub-import per language
present, `<parent>__<language>` (`src__c`, `src__lua`). Each sub-import points at the whole
directory; its front end reads only its own files. Naming the container in a project indexes
every language in it. Nothing connects calls between the languages.
*/

use std::path::Path;

use crate::ImportOptions;
use ctadl_import::error::Error;
use ctadl_import::project::{ArtifactImport, ArtifactLanguage};

/// The source languages a directory is searched for by file extension, anywhere in its tree.
const SOURCE_EXTENSIONS: &[(&str, ArtifactLanguage)] = &[
    ("c", ArtifactLanguage::C),
    ("h", ArtifactLanguage::C),
    ("lua", ArtifactLanguage::Lua),
    ("php", ArtifactLanguage::Php),
    ("py", ArtifactLanguage::Python),
    ("pyc", ArtifactLanguage::Python),
];

/// The languages `dir` holds code in, each once, in [`SOURCE_EXTENSIONS`] order followed by
/// .NET: a source language when the tree holds a file of its extension (not following symbolic
/// links, as the front ends do not), .NET when `dir` itself holds an assembly with CLI metadata.
/// Empty when it holds none of them, or cannot be read.
pub fn languages_in(dir: &Path) -> Vec<ArtifactLanguage> {
    let mut found = Vec::new();
    find_sources(dir, &mut found);
    let mut languages: Vec<ArtifactLanguage> = SOURCE_EXTENSIONS
        .iter()
        .map(|(_, language)| *language)
        .filter(|language| found.contains(language))
        .collect();
    languages.dedup();
    #[cfg(feature = "cil")]
    if ctadl_cil::dir_has_cli_image(dir) {
        languages.push(ArtifactLanguage::Cil);
    }
    languages
}

/// Adds to `found` the language of each file under `dir` with an extension in
/// [`SOURCE_EXTENSIONS`].
fn find_sources(dir: &Path, found: &mut Vec<ArtifactLanguage>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            find_sources(&path, found);
        } else if file_type.is_file()
            && let Some(ext) = path.extension().and_then(|e| e.to_str())
            && let Some((_, language)) = SOURCE_EXTENSIONS.iter().find(|(e, _)| *e == ext)
            && !found.contains(language)
        {
            found.push(*language);
        }
    }
}

/// Imports each language in the container's directory as its own sub-import, returning their
/// names for the caller to record on the container.
///
/// # Errors
///
/// If the directory holds fewer than two languages (a directory of one is imported as that
/// language), or if importing any language fails.
pub(crate) fn import_languages(
    parent: &ArtifactImport,
    opts: ImportOptions<'_>,
) -> Result<Vec<String>, Error> {
    let dir = &parent.artifact_path;
    let languages = languages_in(dir);
    if languages.len() < 2 {
        return Err(Error::NothingToImport {
            message: format!(
                "'{}' does not hold sources in more than one language",
                dir.display()
            ),
        });
    }
    languages
        .into_iter()
        .map(|language| {
            let name = sub_import_name(&parent.name, language);
            import_language(&name, language, dir, opts)?;
            Ok(name)
        })
        .collect()
}

/// Imports `dir` as the `language` sub-import `name`, unless an up-to-date one exists.
fn import_language(
    name: &str,
    language: ArtifactLanguage,
    dir: &Path,
    opts: ImportOptions<'_>,
) -> Result<(), Error> {
    if opts.skip_existing && ArtifactImport::is_up_to_date(name, dir)? {
        log::info!("skipping import '{name}': destination exists and artifact hash matches");
        return Ok(());
    }
    let child = ArtifactImport::try_create(name, language, dir)?;
    crate::import_and_save(&child, opts)?;
    ArtifactImport::load_by_name(name)?.record_artifact_hash()
}

/// `<parent>__<language>`, following the `__` the APK and bundle sub-imports use.
fn sub_import_name(parent: &str, language: ArtifactLanguage) -> String {
    format!("{parent}__{language}")
}
