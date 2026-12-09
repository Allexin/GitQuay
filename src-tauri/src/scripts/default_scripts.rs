//! Embedded default DGS-compatible Custom Scripts and non-destructive first-launch seeder.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::Path;

use crate::error::{AppError, TechnicalDetails};
use crate::scripts::manifest::{
    normalize_script_relative_path, parse_scripts_manifest, ScriptManifest,
    SCRIPTS_MANIFEST_FILENAME,
};
use crate::scripts::{ScriptDescriptor, ScriptScope, GLOBAL_SCRIPTS_SUBDIR};

/// Single embedded default script or manifest file bundled in the GitQuay binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmbeddedScriptFile {
    /// Relative path inside `<AppDir>/scripts/` using `/` separators.
    pub relative_path: &'static str,
    /// UTF-8 file contents.
    pub contents: &'static str,
    /// Whether to mark executable (`0o755`) on Unix when newly created.
    pub unix_executable: bool,
}

/// Complete list of embedded default scripts and root `scripts.json` manifest seeded into
/// `<AppDir>/scripts/` on first launch (non-destructively).
pub const DEFAULT_SCRIPT_FILES: &[EmbeddedScriptFile] = &[
    EmbeddedScriptFile {
        relative_path: "scripts.json",
        contents: include_str!("defaults/scripts.json"),
        unix_executable: false,
    },
    EmbeddedScriptFile {
        relative_path: "OpenTerminal.bat",
        contents: include_str!("defaults/OpenTerminal.bat"),
        unix_executable: false,
    },
    EmbeddedScriptFile {
        relative_path: "OpenTerminal.sh",
        contents: include_str!("defaults/OpenTerminal.sh"),
        unix_executable: true,
    },
    EmbeddedScriptFile {
        relative_path: "CompileProjectSource/BuildSolution_Win64Debug.bat",
        contents: include_str!("defaults/CompileProjectSource/BuildSolution_Win64Debug.bat"),
        unix_executable: false,
    },
    EmbeddedScriptFile {
        relative_path: "CompileProjectSource/BuildSolution_Win64Development.bat",
        contents: include_str!("defaults/CompileProjectSource/BuildSolution_Win64Development.bat"),
        unix_executable: false,
    },
    EmbeddedScriptFile {
        relative_path: "CompileProjectSource/BuildSolution_Win64Shipping.bat",
        contents: include_str!("defaults/CompileProjectSource/BuildSolution_Win64Shipping.bat"),
        unix_executable: false,
    },
    EmbeddedScriptFile {
        relative_path: "Misc/GenerateProjectFiles.bat",
        contents: include_str!("defaults/Misc/GenerateProjectFiles.bat"),
        unix_executable: false,
    },
    EmbeddedScriptFile {
        relative_path: "Misc/CleanIntermediateFiles.bat",
        contents: include_str!("defaults/Misc/CleanIntermediateFiles.bat"),
        unix_executable: false,
    },
    EmbeddedScriptFile {
        relative_path: "Package/Shipping/Win64/PackageClient.bat",
        contents: include_str!("defaults/Package/Shipping/Win64/PackageClient.bat"),
        unix_executable: false,
    },
    EmbeddedScriptFile {
        relative_path: "Package/Shipping/Win64/PackageClientWithServer.bat",
        contents: include_str!("defaults/Package/Shipping/Win64/PackageClientWithServer.bat"),
        unix_executable: false,
    },
    EmbeddedScriptFile {
        relative_path: "Package/Shipping/Win64/PackageGame.bat",
        contents: include_str!("defaults/Package/Shipping/Win64/PackageGame.bat"),
        unix_executable: false,
    },
    EmbeddedScriptFile {
        relative_path: "Package/Shipping/Win64/PackageServer.bat",
        contents: include_str!("defaults/Package/Shipping/Win64/PackageServer.bat"),
        unix_executable: false,
    },
];

/// Returns the parsed bundled default `scripts.json` manifest embedded in the binary.
///
/// Used as a safe baseline for bundled default scripts inside `<AppDir>/scripts/` when a user
/// already had a pre-existing custom `scripts.json` that does not cover newly seeded defaults.
pub fn bundled_default_manifest() -> ScriptManifest {
    parse_scripts_manifest(include_str!("defaults/scripts.json"), None)
        .expect("embedded defaults/scripts.json must be valid JSON")
}

/// Returns `true` if `relative_path` matches one of the embedded default script files (excluding
/// `scripts.json` itself), using normalized forward-slash paths.
pub fn is_bundled_default_script(relative_path: &str, case_insensitive: bool) -> bool {
    let norm = normalize_script_relative_path(relative_path);
    DEFAULT_SCRIPT_FILES
        .iter()
        .filter(|entry| entry.relative_path != SCRIPTS_MANIFEST_FILENAME)
        .any(|entry| {
            if case_insensitive {
                entry.relative_path.eq_ignore_ascii_case(&norm)
            } else {
                entry.relative_path == norm
            }
        })
}

/// Returns `true` strictly when `script` is one of the two bundled global terminal launcher
/// scripts (`OpenTerminal.bat` or `OpenTerminal.sh`) AND its on-disk file contents still match
/// the exact embedded launcher implementation (ignoring CRLF vs LF line-ending differences).
///
/// User-customized replacements at those paths do NOT match and therefore keep full process-tree
/// cancellation (Windows Job Object / Unix PGID) so Stop always terminates spawned children.
pub(crate) fn is_bundled_terminal_launcher(script: &ScriptDescriptor) -> bool {
    if script.scope != ScriptScope::Global {
        return false;
    }
    let norm = normalize_script_relative_path(&script.relative_path);
    let expected_entry = DEFAULT_SCRIPT_FILES.iter().find(|entry| {
        let is_terminal =
            entry.relative_path == "OpenTerminal.bat" || entry.relative_path == "OpenTerminal.sh";
        if !is_terminal {
            return false;
        }
        #[cfg(windows)]
        {
            entry.relative_path.eq_ignore_ascii_case(&norm)
        }
        #[cfg(not(windows))]
        {
            entry.relative_path == norm
        }
    });
    let Some(entry) = expected_entry else {
        return false;
    };

    let Ok(on_disk_bytes) = fs::read(&script.path) else {
        return false;
    };
    let Ok(on_disk_text) = std::str::from_utf8(&on_disk_bytes) else {
        return false;
    };

    normalize_line_endings(on_disk_text) == normalize_line_endings(entry.contents)
}

fn normalize_line_endings(s: &str) -> String {
    s.replace("\r\n", "\n")
}

/// Summary returned by [`seed_default_scripts`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeedDefaultScriptsReport {
    /// Relative paths newly created on disk.
    pub created: Vec<String>,
    /// Relative paths skipped because they already existed on disk.
    pub skipped: Vec<String>,
}

/// Ensures every directory component from `app_dir` down to `relative_segments` is a real,
/// non-symlink directory contained strictly inside `canonical_app_dir`, creating missing
/// components one step at a time so seeding can never write through a linked directory/junction.
fn ensure_contained_seed_dir(
    app_dir: &Path,
    canonical_app_dir: &Path,
    relative_segments: &[&str],
) -> Result<std::path::PathBuf, AppError> {
    let mut current = app_dir.to_path_buf();
    for segment in relative_segments {
        current.push(segment);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return Err(AppError::invalid_input(
                        "scripts.seed.path_escape",
                        format!(
                            "Refusing to seed default scripts through linked or non-directory path '{}'.",
                            current.display()
                        ),
                    )
                    .with_technical(
                        TechnicalDetails::new().with_file_path(current.display().to_string()),
                    ));
                }
                let canon = fs::canonicalize(&current).map_err(|err| {
                    AppError::io(
                        "scripts.seed",
                        format!(
                            "Failed to canonicalize script directory '{}': {err}",
                            current.display()
                        ),
                        Some(current.display().to_string()),
                    )
                })?;
                if !canon.starts_with(canonical_app_dir) {
                    return Err(AppError::invalid_input(
                        "scripts.seed.path_escape",
                        format!(
                            "Script directory '{}' resolves outside the application directory.",
                            current.display()
                        ),
                    )
                    .with_technical(
                        TechnicalDetails::new().with_file_path(current.display().to_string()),
                    ));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|create_err| {
                    AppError::io(
                        "scripts.seed",
                        format!(
                            "Failed to create script subdirectory '{}': {create_err}",
                            current.display()
                        ),
                        Some(current.display().to_string()),
                    )
                })?;
                let canon = fs::canonicalize(&current).map_err(|canon_err| {
                    AppError::io(
                        "scripts.seed",
                        format!(
                            "Failed to verify script directory '{}': {canon_err}",
                            current.display()
                        ),
                        Some(current.display().to_string()),
                    )
                })?;
                if !canon.starts_with(canonical_app_dir) {
                    return Err(AppError::invalid_input(
                        "scripts.seed.path_escape",
                        format!(
                            "Script directory '{}' resolved outside the application directory.",
                            current.display()
                        ),
                    )
                    .with_technical(
                        TechnicalDetails::new().with_file_path(current.display().to_string()),
                    ));
                }
            }
            Err(err) => {
                return Err(AppError::io(
                    "scripts.seed",
                    format!(
                        "Failed to inspect script directory '{}': {err}",
                        current.display()
                    ),
                    Some(current.display().to_string()),
                ));
            }
        }
    }
    Ok(current)
}

/// Non-destructively seeds the embedded default scripts and `scripts.json` manifest into
/// `<app_dir>/scripts/`.
///
/// Missing files and parent subdirectories are created automatically using atomic create-only
/// semantics (`create_new(true)`), validating every directory segment against `app_dir` so
/// seeding can never write through linked directories or junctions. Existing files (including
/// user-modified scripts or `scripts.json`) are never overwritten.
pub fn seed_default_scripts(app_dir: &Path) -> Result<SeedDefaultScriptsReport, AppError> {
    fs::create_dir_all(app_dir).map_err(|err| {
        AppError::io(
            "scripts.seed",
            format!(
                "Failed to create application directory '{}': {err}",
                app_dir.display()
            ),
            Some(app_dir.display().to_string()),
        )
    })?;
    let canonical_app_dir = fs::canonicalize(app_dir).map_err(|err| {
        AppError::io(
            "scripts.seed",
            format!(
                "Failed to canonicalize application directory '{}': {err}",
                app_dir.display()
            ),
            Some(app_dir.display().to_string()),
        )
    })?;

    let _scripts_root =
        ensure_contained_seed_dir(app_dir, &canonical_app_dir, &[GLOBAL_SCRIPTS_SUBDIR])?;

    let mut report = SeedDefaultScriptsReport::default();

    for entry in DEFAULT_SCRIPT_FILES {
        let parts: Vec<&str> = entry.relative_path.split('/').collect();
        let (&file_name, parent_parts) = parts
            .split_last()
            .expect("embedded script relative_path must have a filename");

        let mut dir_chain = Vec::with_capacity(1 + parent_parts.len());
        dir_chain.push(GLOBAL_SCRIPTS_SUBDIR);
        dir_chain.extend_from_slice(parent_parts);

        let parent_dir = ensure_contained_seed_dir(app_dir, &canonical_app_dir, &dir_chain)?;
        let target = parent_dir.join(file_name);

        match OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut file) => {
                file.write_all(entry.contents.as_bytes()).map_err(|err| {
                    AppError::io(
                        "scripts.seed",
                        format!(
                            "Failed to write default script '{}': {err}",
                            target.display()
                        ),
                        Some(target.display().to_string()),
                    )
                })?;

                #[cfg(unix)]
                if entry.unix_executable {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&target, fs::Permissions::from_mode(0o755));
                }

                report.created.push(entry.relative_path.to_string());
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                report.skipped.push(entry.relative_path.to_string());
            }
            Err(err) => {
                return Err(AppError::io(
                    "scripts.seed",
                    format!(
                        "Failed to seed default script '{}': {err}",
                        target.display()
                    ),
                    Some(target.display().to_string()),
                ));
            }
        }
    }

    Ok(report)
}
