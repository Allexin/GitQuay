//! Bundled `GitQuayEditorPlugin` UE C++ template files and transactional one-click installer/updater.
//!
//! Features:
//! - Classifies `<ProjectRoot>/Plugins/GitQuayEditorPlugin/` as `NotInstalled`, `Outdated`,
//!   `UpToDate`, `Newer`, or `LocallyModified`.
//! - Detects BOTH edits to tracked template files AND unmanaged user-added files (e.g. custom
//!   source or config files inside the plugin folder) so updates never silently delete user files.
//! - Detects enabled legacy `DGSPlugin` installations (`// TODO(remove-2027-12)`) and enforces
//!   the single-plugin requirement via explicit migration (`DisableInUproject` or
//!   `RemoveLegacyDirectory`).
//! - Stages all template files into a sibling temporary directory and swaps atomically with
//!   backup restoration (including `.uproject` and legacy backup rollback) if any write or swap fails.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use specta::Type;

use crate::adapter::unreal::UProjectDescriptor;
use crate::config::atomic::{write_atomic_bytes, write_json_atomic};
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::tx::journal::sha256_hex;
use crate::ue_plugin::protocol::UE_PLUGIN_PROTOCOL_VERSION;

/// Unreal Engine plugin folder name inside `<ProjectRoot>/Plugins/`.
pub const UE_PLUGIN_NAME: &str = "GitQuayEditorPlugin";

// TODO(remove-2027-12): Remove legacy DGSPlugin name constant.
/// Legacy DGS Unreal Editor plugin name replaced by `GitQuayEditorPlugin`.
pub const LEGACY_DGS_PLUGIN_NAME: &str = "DGSPlugin";

/// Monotonic integer version matching `"Version"` in `GitQuayEditorPlugin.uplugin`.
pub const BUNDLED_PLUGIN_VERSION: u32 = 1;

/// Semantic version string matching `"VersionName"` in `GitQuayEditorPlugin.uplugin`.
pub const BUNDLED_PLUGIN_VERSION_NAME: &str = "1.0.0";

/// Installer metadata file recording exact installed template hashes for local-edit detection.
pub const PLUGIN_MANIFEST_FILENAME: &str = ".gitquay-plugin.json";

/// Top-level UE-generated build artifact directories inside a plugin folder ignored when
/// scanning for unmanaged user source/config files.
const IGNORED_UE_BUILD_DIRS: &[&str] = &["Binaries", "Intermediate", "Saved", "DerivedDataCache"];

static NEXT_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Single embedded template file belonging to `GitQuayEditorPlugin`.
#[derive(Debug, Clone, Copy)]
pub struct BundledTemplateFile {
    /// Forward-slash relative path inside `<ProjectRoot>/Plugins/GitQuayEditorPlugin/`.
    pub relative_path: &'static str,
    /// UTF-8 template contents bundled into the GitQuay binary.
    pub contents: &'static str,
}

/// All UE C++ plugin template files bundled with GitQuay.
pub const BUNDLED_PLUGIN_TEMPLATES: &[BundledTemplateFile] = &[
    BundledTemplateFile {
        relative_path: "GitQuayEditorPlugin.uplugin",
        contents: include_str!("../../templates/GitQuayEditorPlugin/GitQuayEditorPlugin.uplugin"),
    },
    BundledTemplateFile {
        relative_path: "Source/GitQuayEditorPlugin/GitQuayEditorPlugin.Build.cs",
        contents: include_str!(
            "../../templates/GitQuayEditorPlugin/Source/GitQuayEditorPlugin/GitQuayEditorPlugin.Build.cs"
        ),
    },
    BundledTemplateFile {
        relative_path: "Source/GitQuayEditorPlugin/Public/GitQuayEditorPluginModule.h",
        contents: include_str!(
            "../../templates/GitQuayEditorPlugin/Source/GitQuayEditorPlugin/Public/GitQuayEditorPluginModule.h"
        ),
    },
    BundledTemplateFile {
        relative_path: "Source/GitQuayEditorPlugin/Private/GitQuayEditorPluginModule.cpp",
        contents: include_str!(
            "../../templates/GitQuayEditorPlugin/Source/GitQuayEditorPlugin/Private/GitQuayEditorPluginModule.cpp"
        ),
    },
];

/// Installation state of `GitQuayEditorPlugin` inside an Unreal project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PluginInstallStatus {
    /// `<ProjectRoot>/Plugins/GitQuayEditorPlugin` is absent or empty.
    NotInstalled,
    /// Installed plugin is an older unmodified version or missing required bundled files.
    Outdated,
    /// Installed plugin version and all template files match the bundled version with no unmanaged user files.
    UpToDate,
    /// Installed plugin has a higher version than the version bundled with GitQuay.
    Newer,
    /// Installed plugin contains local edits to managed files or unmanaged user-added files.
    LocallyModified,
}

// TODO(remove-2027-12): Remove legacy DGSPlugin migration mode enum.
/// Policy for handling an enabled legacy `DGSPlugin` during `GitQuayEditorPlugin` installation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LegacyPluginMigrationMode {
    /// Refuse to install `GitQuayEditorPlugin` alongside an enabled `DGSPlugin` (default).
    #[default]
    BlockIfEnabled,
    /// Disable `DGSPlugin` in `<Project>.uproject` (`"Enabled": false`) so Unreal Editor loads
    /// only `GitQuayEditorPlugin`.
    DisableInUproject,
    /// Remove `<ProjectRoot>/Plugins/DGSPlugin` (and disable any `.uproject` entry) atomically
    /// with rollback on failure so only `GitQuayEditorPlugin` remains.
    RemoveLegacyDirectory,
}

/// Options controlling safety guards and legacy migration when installing/updating `GitQuayEditorPlugin`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginInstallOptions {
    /// Allow overwriting locally modified managed files and unmanaged user-added files.
    #[serde(default)]
    pub overwrite_local_modifications: bool,
    /// Allow downgrading a newer installed plugin version to the bundled version.
    #[serde(default)]
    pub allow_downgrade: bool,
    // TODO(remove-2027-12): Remove legacy DGSPlugin migration option.
    /// How to handle an enabled legacy `DGSPlugin` installation.
    #[serde(default)]
    pub legacy_migration: LegacyPluginMigrationMode,
}

/// Detailed plugin installation inspection result for an Unreal project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginInstallInfo {
    pub status: PluginInstallStatus,
    pub plugin_dir: String,
    pub bundled_version: String,
    pub bundled_version_number: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version_number: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outdated_reasons: Vec<String>,
    /// Managed template files detected as locally modified on disk.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modified_files: Vec<String>,
    /// Extra unmanaged user files inside `Plugins/GitQuayEditorPlugin/` (e.g. added source/config files).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmanaged_files: Vec<String>,
    /// `true` if `<Project>.uproject` explicitly lists `GitQuayEditorPlugin` with `"Enabled": false`.
    pub disabled_in_uproject: bool,
    // TODO(remove-2027-12): Remove legacy DGSPlugin conflict detection fields.
    /// Directory of an existing legacy `DGSPlugin` under `<ProjectRoot>/Plugins/`, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_dgs_plugin_dir: Option<String>,
    /// `true` when legacy `DGSPlugin` is present and enabled (would run a duplicate bridge if loaded
    /// alongside `GitQuayEditorPlugin`).
    #[serde(default)]
    pub legacy_dgs_plugin_enabled: bool,
}

/// Outcome returned after installing or updating `GitQuayEditorPlugin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginInstallResult {
    pub previous_status: PluginInstallStatus,
    pub new_status: PluginInstallStatus,
    pub plugin_dir: String,
    pub installed_version: String,
    pub files_written: Vec<String>,
    // TODO(remove-2027-12): Remove legacy DGSPlugin migration outcome flag.
    /// `true` if an enabled legacy `DGSPlugin` was disabled or removed during this install.
    #[serde(default)]
    pub migrated_legacy_dgs_plugin: bool,
}

/// Minimal `.uplugin` subset needed for version inspection.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct UPluginVersionHeader {
    #[serde(default)]
    version: Option<u32>,
    #[serde(default)]
    version_name: Option<String>,
}

/// Metadata written to `.gitquay-plugin.json` during install/update.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstalledPluginManifest {
    pub schema_version: u32,
    pub plugin_name: String,
    pub plugin_version: u32,
    pub plugin_version_name: String,
    pub protocol_version: u32,
    pub file_hashes: BTreeMap<String, String>,
}

/// Returns `<project_root>/Plugins/GitQuayEditorPlugin`.
pub fn plugin_install_dir(project_root: &Path) -> PathBuf {
    project_root.join("Plugins").join(UE_PLUGIN_NAME)
}

// TODO(remove-2027-12): Remove legacy DGSPlugin directory detection helper.
/// Locates an installed legacy `DGSPlugin` directory under `<project_root>/Plugins/`, if present.
pub fn find_legacy_dgs_plugin_dir(project_root: &Path) -> Option<PathBuf> {
    let plugins_dir = project_root.join("Plugins");
    let entries = fs::read_dir(&plugins_dir).ok()?;
    let mut matches: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(LEGACY_DGS_PLUGIN_NAME))
                && !is_dir_empty(path)
        })
        .collect();
    matches.sort();
    matches.into_iter().next()
}

// TODO(remove-2027-12): Remove legacy DGSPlugin enabled-state helper.
fn detect_legacy_dgs_state(
    project_root: &Path,
    uproject_descriptor: Option<&UProjectDescriptor>,
) -> (Option<PathBuf>, bool) {
    let legacy_dir = find_legacy_dgs_plugin_dir(project_root);
    let uproject_entry = uproject_descriptor.and_then(|desc| {
        desc.plugins
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(LEGACY_DGS_PLUGIN_NAME))
    });

    let enabled = match (&legacy_dir, uproject_entry) {
        // In Unreal Engine, any plugin inside <ProjectRoot>/Plugins/ is loaded automatically
        // unless explicitly disabled in .uproject (`"Enabled": false`).
        (Some(_), Some(entry)) => entry.enabled,
        (Some(_), None) => true,
        // Engine-level DGSPlugin explicitly enabled in .uproject.
        (None, Some(entry)) => entry.enabled,
        (None, None) => false,
    };

    (legacy_dir, enabled)
}

/// Inspects `<project_root>/Plugins/GitQuayEditorPlugin` (and any legacy `DGSPlugin`) to classify
/// installation state as [`PluginInstallStatus::NotInstalled`], [`PluginInstallStatus::Outdated`],
/// [`PluginInstallStatus::UpToDate`], [`PluginInstallStatus::Newer`], or
/// [`PluginInstallStatus::LocallyModified`].
pub fn detect_plugin_status(
    project_root: &Path,
    uproject_descriptor: Option<&UProjectDescriptor>,
) -> PluginInstallInfo {
    let plugin_dir = plugin_install_dir(project_root);
    let disabled_in_uproject = uproject_descriptor.is_some_and(|desc| {
        desc.plugins
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(UE_PLUGIN_NAME) && !p.enabled)
    });
    let (legacy_dir, legacy_dgs_plugin_enabled) =
        detect_legacy_dgs_state(project_root, uproject_descriptor);
    let legacy_dgs_plugin_dir = legacy_dir.map(|p| p.display().to_string());

    if !plugin_dir.exists() || is_dir_empty(&plugin_dir) {
        return PluginInstallInfo {
            status: PluginInstallStatus::NotInstalled,
            plugin_dir: plugin_dir.display().to_string(),
            bundled_version: BUNDLED_PLUGIN_VERSION_NAME.to_string(),
            bundled_version_number: BUNDLED_PLUGIN_VERSION,
            installed_version: None,
            installed_version_number: None,
            outdated_reasons: Vec::new(),
            modified_files: Vec::new(),
            unmanaged_files: Vec::new(),
            disabled_in_uproject,
            legacy_dgs_plugin_dir,
            legacy_dgs_plugin_enabled,
        };
    }

    let mut outdated_reasons = Vec::new();
    let mut modified_files = Vec::new();
    let uplugin_path = plugin_dir.join("GitQuayEditorPlugin.uplugin");
    let mut installed_version = None;
    let mut installed_version_number = None;
    let mut uplugin_valid = false;

    match fs::read_to_string(&uplugin_path) {
        Ok(raw) => {
            let cleaned = raw.trim_start_matches('\u{feff}');
            match serde_json::from_str::<UPluginVersionHeader>(cleaned) {
                Ok(header) => {
                    uplugin_valid = true;
                    installed_version = header.version_name.clone();
                    installed_version_number = header.version;
                }
                Err(err) => {
                    outdated_reasons.push(format!(
                        "Failed to parse GitQuayEditorPlugin.uplugin JSON: {err}"
                    ));
                }
            }
        }
        Err(_) => {
            outdated_reasons.push("Missing GitQuayEditorPlugin.uplugin descriptor.".to_string());
        }
    }

    let version_cmp = if uplugin_valid {
        compare_plugin_versions(
            installed_version_number,
            installed_version.as_deref(),
            BUNDLED_PLUGIN_VERSION,
            BUNDLED_PLUGIN_VERSION_NAME,
        )
    } else {
        None
    };

    if version_cmp == Some(Ordering::Greater) {
        return PluginInstallInfo {
            status: PluginInstallStatus::Newer,
            plugin_dir: plugin_dir.display().to_string(),
            bundled_version: BUNDLED_PLUGIN_VERSION_NAME.to_string(),
            bundled_version_number: BUNDLED_PLUGIN_VERSION,
            installed_version,
            installed_version_number,
            outdated_reasons: Vec::new(),
            modified_files: Vec::new(),
            unmanaged_files: Vec::new(),
            disabled_in_uproject,
            legacy_dgs_plugin_dir,
            legacy_dgs_plugin_enabled,
        };
    }

    let manifest = read_installed_manifest(&plugin_dir);
    let unmanaged_files = collect_unmanaged_user_files(&plugin_dir, manifest.as_ref());

    if let Some(ref mf) = manifest {
        for (rel_path, recorded_hash) in &mf.file_hashes {
            let target_path = join_relative_template_path(&plugin_dir, rel_path);
            if let Ok(existing) = fs::read_to_string(&target_path) {
                if normalized_text_sha256(&existing) != *recorded_hash
                    && !(rel_path == "GitQuayEditorPlugin.uplugin"
                        && version_cmp == Some(Ordering::Less))
                {
                    modified_files.push(rel_path.clone());
                }
            }
        }
    } else if version_cmp == Some(Ordering::Equal) {
        for template in BUNDLED_PLUGIN_TEMPLATES {
            let target_path = join_relative_template_path(&plugin_dir, template.relative_path);
            if let Ok(existing) = fs::read_to_string(&target_path) {
                if normalized_text_sha256(&existing) != normalized_text_sha256(template.contents) {
                    modified_files.push(template.relative_path.to_string());
                }
            }
        }
    }

    if version_cmp == Some(Ordering::Less) {
        outdated_reasons.push(format!(
            "Installed plugin version ({:?} / {:?}) is older than bundled version ({BUNDLED_PLUGIN_VERSION_NAME} / {BUNDLED_PLUGIN_VERSION}).",
            installed_version, installed_version_number
        ));
    } else if uplugin_valid && version_cmp.is_none() {
        outdated_reasons.push(
            "Installed GitQuayEditorPlugin.uplugin is missing Version / VersionName metadata."
                .to_string(),
        );
    }

    for template in BUNDLED_PLUGIN_TEMPLATES {
        let target_path = join_relative_template_path(&plugin_dir, template.relative_path);
        match fs::read_to_string(&target_path) {
            Ok(existing) => {
                let expected_hash = normalized_text_sha256(template.contents);
                let actual_hash = normalized_text_sha256(&existing);
                if actual_hash != expected_hash
                    && !modified_files.iter().any(|m| m == template.relative_path)
                {
                    outdated_reasons.push(format!(
                        "Template file '{}' differs from bundled version.",
                        template.relative_path
                    ));
                }
            }
            Err(_) => {
                outdated_reasons.push(format!(
                    "Missing bundled plugin file '{}'.",
                    template.relative_path
                ));
            }
        }
    }

    let status = if !modified_files.is_empty() || !unmanaged_files.is_empty() {
        PluginInstallStatus::LocallyModified
    } else if !outdated_reasons.is_empty() {
        PluginInstallStatus::Outdated
    } else {
        PluginInstallStatus::UpToDate
    };

    PluginInstallInfo {
        status,
        plugin_dir: plugin_dir.display().to_string(),
        bundled_version: BUNDLED_PLUGIN_VERSION_NAME.to_string(),
        bundled_version_number: BUNDLED_PLUGIN_VERSION,
        installed_version,
        installed_version_number,
        outdated_reasons,
        modified_files,
        unmanaged_files,
        disabled_in_uproject,
        legacy_dgs_plugin_dir,
        legacy_dgs_plugin_enabled,
    }
}

/// Safely installs or updates `GitQuayEditorPlugin` into `<project_root>/Plugins/GitQuayEditorPlugin/`
/// using default safety options.
pub fn install_or_update_plugin_in_dir(
    project_root: &Path,
    uproject_descriptor: Option<&UProjectDescriptor>,
) -> Result<PluginInstallResult, AppError> {
    install_or_update_plugin_in_dir_with_options(
        project_root,
        None,
        uproject_descriptor,
        PluginInstallOptions::default(),
    )
}

/// Safely installs or updates `GitQuayEditorPlugin` into `<project_root>/Plugins/GitQuayEditorPlugin/`
/// with explicit [`PluginInstallOptions`] and optional `.uproject` path for legacy `DGSPlugin` migration.
pub fn install_or_update_plugin_in_dir_with_options(
    project_root: &Path,
    uproject_path: Option<&Path>,
    uproject_descriptor: Option<&UProjectDescriptor>,
    options: PluginInstallOptions,
) -> Result<PluginInstallResult, AppError> {
    install_or_update_plugin_internal(
        project_root,
        uproject_path,
        uproject_descriptor,
        options,
        &default_write_file,
        &default_rename_dir,
    )
}

type WriteFileFn<'a> = &'a dyn Fn(&Path, &[u8], &str) -> Result<PathBuf, AppError>;
type RenameDirFn<'a> = &'a dyn Fn(&Path, &Path) -> std::io::Result<()>;

fn default_write_file(target: &Path, bytes: &[u8], stage: &str) -> Result<PathBuf, AppError> {
    write_atomic_bytes(target, bytes, stage)
}

fn default_rename_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
}

pub(crate) fn install_or_update_plugin_internal(
    project_root: &Path,
    uproject_path: Option<&Path>,
    uproject_descriptor: Option<&UProjectDescriptor>,
    options: PluginInstallOptions,
    write_file: WriteFileFn<'_>,
    rename_dir: RenameDirFn<'_>,
) -> Result<PluginInstallResult, AppError> {
    let before = detect_plugin_status(project_root, uproject_descriptor);

    // TODO(remove-2027-12): Remove legacy DGSPlugin conflict guard.
    if before.legacy_dgs_plugin_enabled
        && options.legacy_migration == LegacyPluginMigrationMode::BlockIfEnabled
    {
        return Err(AppError::new(
            ErrorCategory::InvalidInput,
            "ue_plugin.installer.legacy_conflict",
            "Legacy DGSPlugin Is Enabled",
            "Legacy DGSPlugin is currently enabled in this project. Loading both DGSPlugin and GitQuayEditorPlugin would advertise duplicate legacy endpoints. Migrate from DGSPlugin (DisableInUproject or RemoveLegacyDirectory) so only one editor bridge is enabled.",
            TechnicalDetails::new().with_file_path(
                before
                    .legacy_dgs_plugin_dir
                    .clone()
                    .unwrap_or_else(|| project_root.display().to_string()),
            ),
            Vec::new(),
            true,
        ));
    }

    match before.status {
        PluginInstallStatus::Newer if !options.allow_downgrade => {
            return Err(AppError::new(
                ErrorCategory::InvalidInput,
                "ue_plugin.installer.version_guard",
                "Newer Plugin Version Already Installed",
                format!(
                    "Installed GitQuayEditorPlugin ({:?}) is newer than GitQuay's bundled version ({BUNDLED_PLUGIN_VERSION_NAME}). Enable allowDowngrade to replace it.",
                    before.installed_version
                ),
                TechnicalDetails::new().with_file_path(before.plugin_dir),
                Vec::new(),
                true,
            ));
        }
        PluginInstallStatus::LocallyModified if !options.overwrite_local_modifications => {
            let mut affected = before.modified_files.clone();
            affected.extend(before.unmanaged_files.iter().cloned());
            return Err(AppError::new(
                ErrorCategory::InvalidInput,
                "ue_plugin.installer.local_modifications",
                "Local Plugin Modifications or Unmanaged Files Detected",
                format!(
                    "GitQuayEditorPlugin contains local modifications or unmanaged user files [{}]. Enable overwriteLocalModifications to replace them.",
                    affected.join(", ")
                ),
                TechnicalDetails::new().with_file_path(before.plugin_dir),
                Vec::new(),
                true,
            ));
        }
        _ => {}
    }

    // Validate `.uproject` availability before doing any work when DisableInUproject is needed.
    let needs_uproject_disable = before.legacy_dgs_plugin_enabled
        && options.legacy_migration == LegacyPluginMigrationMode::DisableInUproject;
    if needs_uproject_disable && uproject_path.is_none() {
        return Err(AppError::invalid_input(
            "ue_plugin.installer.legacy_migration",
            "Cannot disable legacy DGSPlugin in .uproject because no .uproject file path was provided.",
        ));
    }

    let plugins_root = project_root.join("Plugins");
    fs::create_dir_all(&plugins_root).map_err(|err| {
        AppError::io(
            "ue_plugin.installer.prepare",
            format!(
                "Failed to create Plugins directory '{}': {err}",
                plugins_root.display()
            ),
            Some(plugins_root.display().to_string()),
        )
    })?;

    let plugin_dir = plugin_install_dir(project_root);
    let seq = NEXT_STAGE_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let pid = std::process::id();
    let staging_dir = plugins_root.join(format!(".{UE_PLUGIN_NAME}.staging.{pid}.{seq}"));
    let backup_dir = plugins_root.join(format!(".{UE_PLUGIN_NAME}.backup.{pid}.{seq}"));
    let legacy_backup_dir =
        plugins_root.join(format!(".{LEGACY_DGS_PLUGIN_NAME}.backup.{pid}.{seq}"));

    if staging_dir.exists() {
        let _ = fs::remove_dir_all(&staging_dir);
    }

    let mut files_written = Vec::with_capacity(BUNDLED_PLUGIN_TEMPLATES.len() + 1);
    let mut file_hashes = BTreeMap::new();

    // Step 1: Write all files into the isolated staging directory first so any write failure
    // leaves the existing plugin installation (and legacy DGSPlugin / .uproject) untouched.
    let stage_result: Result<(), AppError> = (|| {
        for template in BUNDLED_PLUGIN_TEMPLATES {
            let target_path = join_relative_template_path(&staging_dir, template.relative_path);
            let normalized_contents = normalize_line_endings(template.contents);
            write_file(
                &target_path,
                normalized_contents.as_bytes(),
                "ue_plugin.installer.write",
            )?;
            files_written.push(template.relative_path.to_string());
            file_hashes.insert(
                template.relative_path.to_string(),
                normalized_text_sha256(&normalized_contents),
            );
        }

        let manifest = InstalledPluginManifest {
            schema_version: 1,
            plugin_name: UE_PLUGIN_NAME.to_string(),
            plugin_version: BUNDLED_PLUGIN_VERSION,
            plugin_version_name: BUNDLED_PLUGIN_VERSION_NAME.to_string(),
            protocol_version: UE_PLUGIN_PROTOCOL_VERSION,
            file_hashes,
        };
        let manifest_path = staging_dir.join(PLUGIN_MANIFEST_FILENAME);
        write_json_atomic(&manifest_path, &manifest, "ue_plugin.installer.manifest")?;
        files_written.push(PLUGIN_MANIFEST_FILENAME.to_string());
        Ok(())
    })();

    if let Err(err) = stage_result {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    // Step 2: Atomically swap staging -> live plugin directory with automatic rollback on failure.
    let had_existing = plugin_dir.exists();
    if had_existing {
        if let Err(err) = rename_dir(&plugin_dir, &backup_dir) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(AppError::new(
                ErrorCategory::Io,
                "ue_plugin.installer.backup",
                "Failed to Back Up Existing Plugin",
                format!(
                    "Could not move existing GitQuayEditorPlugin '{}' aside for atomic update: {err}",
                    plugin_dir.display()
                ),
                TechnicalDetails::new().with_file_path(plugin_dir.display().to_string()),
                vec![RecoveryAction::Retry],
                true,
            ));
        }
    }

    if let Err(swap_err) = rename_dir(&staging_dir, &plugin_dir) {
        let mut restore_note = String::new();
        if had_existing {
            if let Err(restore_err) = fs::rename(&backup_dir, &plugin_dir) {
                restore_note = format!(
                    " Warning: automatic backup restore from '{}' failed: {restore_err}",
                    backup_dir.display()
                );
            }
        }
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(AppError::new(
            ErrorCategory::Io,
            "ue_plugin.installer.swap",
            "Failed to Finalize Plugin Installation",
            format!(
                "Failed to move staged GitQuayEditorPlugin into '{}': {swap_err}. Previous installation was restored.{restore_note}",
                plugin_dir.display()
            ),
            TechnicalDetails::new().with_file_path(plugin_dir.display().to_string()),
            vec![RecoveryAction::Retry],
            true,
        ));
    }

    // Step 3 (TODO(remove-2027-12)): Migrate legacy DGSPlugin ONLY after GitQuayEditorPlugin
    // is safely installed in place. All migration errors flow through the closure into
    // `migration_res` so any failure triggers full rollback of GitQuayEditorPlugin + backup!
    let mut migrated_legacy_dgs_plugin = false;
    if before.legacy_dgs_plugin_enabled {
        let migration_res: Result<(), AppError> = (|| match options.legacy_migration {
            LegacyPluginMigrationMode::BlockIfEnabled => Ok(()),
            LegacyPluginMigrationMode::DisableInUproject => {
                let uproj = uproject_path.expect("validated above");
                update_uproject_for_legacy_migration(uproj, true)
            }
            LegacyPluginMigrationMode::RemoveLegacyDirectory => {
                let legacy_path = find_legacy_dgs_plugin_dir(project_root);
                let mut moved_legacy = false;
                if let Some(ref old_legacy) = legacy_path {
                    rename_dir(old_legacy, &legacy_backup_dir).map_err(|err| {
                        AppError::io(
                            "ue_plugin.installer.legacy_migration",
                            format!(
                                "Failed to remove legacy DGSPlugin directory '{}': {err}",
                                old_legacy.display()
                            ),
                            Some(old_legacy.display().to_string()),
                        )
                    })?;
                    moved_legacy = true;
                }
                if let Some(uproj) = uproject_path {
                    if let Err(err) = update_uproject_for_legacy_migration(uproj, false) {
                        if moved_legacy {
                            if let Some(ref old_legacy) = legacy_path {
                                let _ = fs::rename(&legacy_backup_dir, old_legacy);
                            }
                        }
                        return Err(err);
                    }
                }
                if moved_legacy {
                    let _ = fs::remove_dir_all(&legacy_backup_dir);
                }
                Ok(())
            }
        })();

        if let Err(mig_err) = migration_res {
            // Roll back GitQuayEditorPlugin so we never leave a broken half-migrated or dual-plugin state.
            let _ = fs::remove_dir_all(&plugin_dir);
            if had_existing {
                let _ = fs::rename(&backup_dir, &plugin_dir);
            }
            return Err(mig_err);
        }
        migrated_legacy_dgs_plugin = true;
    }

    if had_existing {
        let _ = fs::remove_dir_all(&backup_dir);
    }

    let refreshed_descriptor = uproject_path.and_then(|p| {
        fs::read_to_string(p)
            .ok()
            .and_then(|raw| crate::adapter::unreal::parse_uproject_str(&raw, Some(p)).ok())
    });
    let after = detect_plugin_status(
        project_root,
        refreshed_descriptor.as_ref().or(uproject_descriptor),
    );
    Ok(PluginInstallResult {
        previous_status: before.status,
        new_status: after.status,
        plugin_dir: plugin_dir.display().to_string(),
        installed_version: BUNDLED_PLUGIN_VERSION_NAME.to_string(),
        files_written,
        migrated_legacy_dgs_plugin,
    })
}

// TODO(remove-2027-12): Remove legacy DGSPlugin `.uproject` migration helper.
/// Atomically updates `<Project>.uproject` preserving all existing fields so `DGSPlugin` is
/// disabled (`"Enabled": false` when `keep_disabled_entry == true`, or removed when the legacy
/// directory was deleted) and `GitQuayEditorPlugin` is not left disabled.
fn update_uproject_for_legacy_migration(
    uproject_path: &Path,
    keep_disabled_entry: bool,
) -> Result<(), AppError> {
    let raw = fs::read_to_string(uproject_path).map_err(|err| {
        AppError::io(
            "ue_plugin.installer.legacy_migration",
            format!(
                "Failed to read .uproject '{}' for legacy plugin migration: {err}",
                uproject_path.display()
            ),
            Some(uproject_path.display().to_string()),
        )
    })?;
    let cleaned = raw.trim_start_matches('\u{feff}');
    let mut root: Value = serde_json::from_str(cleaned).map_err(|err| {
        AppError::invalid_input(
            "ue_plugin.installer.legacy_migration",
            format!(
                "Failed to parse .uproject '{}' during legacy plugin migration: {err}",
                uproject_path.display()
            ),
        )
    })?;
    let Some(obj) = root.as_object_mut() else {
        return Err(AppError::invalid_input(
            "ue_plugin.installer.legacy_migration",
            "Unreal .uproject must contain a JSON object.",
        ));
    };

    let plugins_val = obj
        .entry("Plugins".to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    let Some(plugins) = plugins_val.as_array_mut() else {
        return Err(AppError::invalid_input(
            "ue_plugin.installer.legacy_migration",
            "Unreal .uproject 'Plugins' field must be an array.",
        ));
    };

    let mut found_dgs = false;
    let mut remove_indices = Vec::new();
    for (idx, item) in plugins.iter_mut().enumerate() {
        let Some(pobj) = item.as_object_mut() else {
            continue;
        };
        let name = pobj
            .get("Name")
            .and_then(Value::as_str)
            .unwrap_or("");
        if name.eq_ignore_ascii_case(LEGACY_DGS_PLUGIN_NAME) {
            found_dgs = true;
            if keep_disabled_entry {
                pobj.insert("Enabled".to_string(), Value::Bool(false));
            } else {
                remove_indices.push(idx);
            }
        } else if name.eq_ignore_ascii_case(UE_PLUGIN_NAME) {
            pobj.insert("Enabled".to_string(), Value::Bool(true));
        }
    }

    for idx in remove_indices.into_iter().rev() {
        plugins.remove(idx);
    }

    if keep_disabled_entry && !found_dgs {
        plugins.push(json!({
            "Name": LEGACY_DGS_PLUGIN_NAME,
            "Enabled": false
        }));
    }

    write_json_atomic(uproject_path, &root, "ue_plugin.installer.legacy_migration")?;
    Ok(())
}

/// Scans `plugin_dir` recursively for any files not managed by GitQuay's bundled templates or
/// manifest, ignoring UE-generated build output directories (`Binaries`, `Intermediate`, `Saved`,
/// `DerivedDataCache`).
fn collect_unmanaged_user_files(
    plugin_dir: &Path,
    manifest: Option<&InstalledPluginManifest>,
) -> Vec<String> {
    let mut managed_lower: HashSet<String> = BUNDLED_PLUGIN_TEMPLATES
        .iter()
        .map(|t| t.relative_path.to_ascii_lowercase())
        .collect();
    managed_lower.insert(PLUGIN_MANIFEST_FILENAME.to_ascii_lowercase());
    if let Some(mf) = manifest {
        for key in mf.file_hashes.keys() {
            managed_lower.insert(key.replace('\\', "/").to_ascii_lowercase());
        }
    }

    let mut unmanaged = Vec::new();
    collect_unmanaged_recursive(plugin_dir, plugin_dir, &managed_lower, &mut unmanaged);
    unmanaged.sort();
    unmanaged
}

fn collect_unmanaged_recursive(
    root: &Path,
    current: &Path,
    managed_lower: &HashSet<String>,
    out: &mut Vec<String>,
) {
    let Ok(entries) = fs::read_dir(current) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel_str = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");

        if path.is_dir() {
            // Skip top-level UE build artifact folders inside the plugin directory.
            if current == root
                && IGNORED_UE_BUILD_DIRS
                    .iter()
                    .any(|skip| skip.eq_ignore_ascii_case(&rel_str))
            {
                continue;
            }
            collect_unmanaged_recursive(root, &path, managed_lower, out);
        } else if path.is_file() && !managed_lower.contains(&rel_str.to_ascii_lowercase()) {
            out.push(rel_str);
        }
    }
}

fn read_installed_manifest(plugin_dir: &Path) -> Option<InstalledPluginManifest> {
    let raw = fs::read_to_string(plugin_dir.join(PLUGIN_MANIFEST_FILENAME)).ok()?;
    serde_json::from_str::<InstalledPluginManifest>(&raw).ok()
}

fn compare_plugin_versions(
    installed_num: Option<u32>,
    installed_name: Option<&str>,
    bundled_num: u32,
    bundled_name: &str,
) -> Option<Ordering> {
    if let Some(num) = installed_num {
        let ord = num.cmp(&bundled_num);
        if ord != Ordering::Equal {
            return Some(ord);
        }
    }

    if let (Some(inst), Some(bund)) = (
        installed_name.and_then(parse_semver_tuple),
        parse_semver_tuple(bundled_name),
    ) {
        return Some(inst.cmp(&bund));
    }

    if installed_num.is_some() {
        return Some(Ordering::Equal);
    }
    None
}

fn parse_semver_tuple(raw: &str) -> Option<(u64, u64, u64)> {
    let core = raw
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts
        .next()
        .map(|p| p.parse::<u64>().ok())
        .unwrap_or(Some(0))?;
    let patch = parts
        .next()
        .map(|p| p.parse::<u64>().ok())
        .unwrap_or(Some(0))?;
    Some((major, minor, patch))
}

fn join_relative_template_path(plugin_dir: &Path, relative_path: &str) -> PathBuf {
    let mut path = plugin_dir.to_path_buf();
    for segment in relative_path.split('/') {
        path.push(segment);
    }
    path
}

fn is_dir_empty(dir: &Path) -> bool {
    match fs::read_dir(dir) {
        Ok(mut iter) => iter.next().is_none(),
        Err(_) => false,
    }
}

/// Normalizes CRLF line endings to LF so bundled templates written to disk and checksum
/// comparisons stay identical regardless of Windows Git `core.autocrlf=true` checkouts.
pub(crate) fn normalize_line_endings(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Normalizes CRLF line endings to LF before hashing so Windows Git `core.autocrlf=true`
/// checkouts do not trigger false "Outdated" or "LocallyModified" reports.
pub(crate) fn normalized_text_sha256(text: &str) -> String {
    let normalized = normalize_line_endings(text);
    sha256_hex(normalized.as_bytes())
}
