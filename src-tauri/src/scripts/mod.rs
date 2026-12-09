//! Custom Script discovery and execution runner (`docs/SPECIFICATION.md` §2.3).
//!
//! Features:
//! - Discovers global scripts in `<AppDir>/scripts/` and project scripts in
//!   `<ProjectDir>/.gitquay/scripts/` (`.bat`, `.cmd`, `.ps1` on Windows; `.sh` on macOS/Linux).
//! - Injects standardized `GITQUAY_*` environment variables (`GITQUAY_REPO_PATH`,
//!   `GITQUAY_PROJECT_PATH`, `GITQUAY_PROJECT_FILE`, `GITQUAY_PROJECT_NAME`, `GITQUAY_GIT_EXE`)
//!   alongside all adapter-provided variables (e.g. `GITQUAY_ENGINE_PATH`, `GITQUAY_EDITOR_EXE`,
//!   `GITQUAY_UBT_EXE`, and `GITQUAY_UBT_ASSEMBLY` for managed `.NET`/`Mono` UBT fallbacks).
//! - Streams `stdout` and `stderr` lines live via [`ScriptOutputCallback`] with strictly
//!   monotonic sequence numbers.
//! - Terminates the **entire** child process tree on Stop/cancellation or future drop via
//!   [`ProcessTreeGuard`] (Windows Job Objects `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` /
//!   `TerminateJobObject`; Unix process groups `setpgid` + `SIGTERM`/`SIGKILL`).
//! - Integrates cleanly with [`ProjectHandle`] on the Exclusive Mutation Lane
//!   ([`MutationOperation::Script`]).

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use specta::Type;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

use crate::adapter::{EngineAdapter, ProjectContext};
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::{CancellationToken, TargetPlatform};
use crate::platform::process_tree::{configure_command, ProcessTreeGuard};
use crate::project::{MutationContentionPolicy, MutationOperation, ProjectHandle};

pub mod default_scripts;
pub mod manifest;

#[cfg(test)]
mod tests;

pub use default_scripts::{
    bundled_default_manifest, is_bundled_default_script, seed_default_scripts, EmbeddedScriptFile,
    SeedDefaultScriptsReport, DEFAULT_SCRIPT_FILES,
};
use default_scripts::is_bundled_terminal_launcher;
pub use manifest::{
    glob_match_path, load_manifest_in_dir, load_sidecar_for_script, normalize_script_relative_path,
    parse_script_sidecar, parse_scripts_manifest, resolve_script_meta,
    resolve_script_meta_with_baseline, sidecar_path_for_script, ResolvedScriptMeta, ScriptManifest,
    ScriptManifestRule, ScriptSidecarMeta, SCRIPTS_MANIFEST_FILENAME, SCRIPTS_MANIFEST_VERSION,
};

/// Subdirectory under `<AppDir>` containing global custom scripts.
pub const GLOBAL_SCRIPTS_SUBDIR: &str = "scripts";

/// Relative directory under `<ProjectDir>` containing project-scoped custom scripts.
pub const PROJECT_SCRIPTS_RELATIVE_DIR: &str = ".gitquay/scripts";

/// Maximum directory recursion depth when scanning custom script folders.
const MAX_SCRIPT_SCAN_DEPTH: usize = 16;

/// Maximum bytes read into a single emitted line before splitting to avoid unbounded memory growth.
const MAX_STREAM_LINE_BYTES: usize = 64 * 1024;

/// Maximum bytes retained in [`ScriptRunResult::stdout`] / [`ScriptRunResult::stderr`].
const MAX_CAPTURED_OUTPUT_BYTES: usize = 512 * 1024;

/// Monotonic generator for script execution run IDs.
static NEXT_SCRIPT_RUN_ID: AtomicU64 = AtomicU64::new(1);

/// Scope where a custom script was discovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ScriptScope {
    /// Discovered in `<ProjectDir>/.gitquay/scripts/`.
    Project,
    /// Discovered in `<AppDir>/scripts/`.
    Global,
}

impl ScriptScope {
    fn id_prefix(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Global => "global",
        }
    }
}

/// Script runtime kind determined from the script's file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ScriptKind {
    /// Windows batch script (`.bat`, `.cmd`).
    Batch,
    /// Windows PowerShell script (`.ps1`).
    PowerShell,
    /// POSIX / Unix shell script (`.sh`).
    Shell,
}

impl ScriptKind {
    /// Classifies a file path into a supported [`ScriptKind`] for `platform`.
    pub fn from_path_for_platform(path: &Path, platform: TargetPlatform) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        match platform {
            TargetPlatform::Windows => {
                if ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd") {
                    Some(Self::Batch)
                } else if ext.eq_ignore_ascii_case("ps1") {
                    Some(Self::PowerShell)
                } else {
                    None
                }
            }
            TargetPlatform::MacOs | TargetPlatform::Linux => {
                if ext.eq_ignore_ascii_case("sh") {
                    Some(Self::Shell)
                } else {
                    None
                }
            }
        }
    }

    /// Classifies a file path into a supported [`ScriptKind`] for the current host OS.
    pub fn from_path(path: &Path) -> Option<Self> {
        Self::from_path_for_platform(path, TargetPlatform::current())
    }
}

/// Metadata describing a discovered custom script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ScriptDescriptor {
    /// Stable unique identifier within the discovered list (e.g. `"project:build.ps1"` or
    /// `"global:CompileProjectSource/BuildSolution_Win64Development.bat"`).
    pub id: String,
    /// Human-readable script display name (manifest/sidecar `label` override, or filename stem).
    pub name: String,
    /// Script filename including extension (e.g. `"build.ps1"`).
    pub file_name: String,
    /// Relative path inside the scripts directory normalized with `/`
    /// (e.g. `"CompileProjectSource/BuildSolution_Win64Development.bat"`).
    pub relative_path: String,
    /// Subfolder hierarchy group normalized with `/` (e.g. `"CompileProjectSource"` or
    /// `"Package/Shipping/Win64"`), or `None` for scripts at the root of the scripts directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Optional human-readable description from `scripts.json` or per-script `<script>.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Allowed engine adapters (e.g. `["*"]`, `["unreal"]`, `["generic"]`).
    pub adapters: Vec<String>,
    /// Allowed OS platforms (e.g. `["*"]`, `["windows"]`, `["linux", "macos"]`).
    pub platforms: Vec<String>,
    /// Whether the UI should prompt for explicit confirmation before executing this script.
    pub confirm: bool,
    /// Whether execution requires the engine editor to be closed (`EngineAdapter::is_editor_running`).
    pub requires_editor_closed: bool,
    /// SHA-256 hex digest binding this script's identity, exact file contents, and resolved
    /// safeguards/metadata so confirmation dialogs can only authorize the version shown to the user.
    #[serde(default)]
    pub fingerprint: String,
    /// Full filesystem path to the script.
    pub path: String,
    /// Whether the script is project-scoped or global.
    pub scope: ScriptScope,
    /// Interpreter kind for this script.
    pub kind: ScriptKind,
}

/// Output stream origin for a streamed script line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum ScriptOutputStream {
    Stdout,
    Stderr,
}

/// Single live output line streamed from a running custom script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ScriptOutputLine {
    pub run_id: String,
    pub script_id: String,
    pub stream: ScriptOutputStream,
    pub line: String,
    /// Monotonically increasing sequence number across both `stdout` and `stderr` for this run.
    pub sequence: u64,
}

/// Callback invoked live whenever a script writes a line to `stdout` or `stderr`.
pub type ScriptOutputCallback = Arc<dyn Fn(ScriptOutputLine) + Send + Sync>;

/// Parameters for executing a single custom script via [`ScriptRunner`].
#[derive(Clone)]
pub struct ScriptRunRequest {
    pub script: ScriptDescriptor,
    pub args: Vec<String>,
    /// Optional working directory override (defaults to `project.project_path`, falling back to `project.repo_path`).
    pub working_dir: Option<PathBuf>,
    /// Optional additional environment variables (never override standardized `GITQUAY_*` variables).
    pub extra_env: HashMap<String, String>,
    /// Optional cancellation token; cancelling terminates the entire child process tree.
    pub cancel_token: Option<CancellationToken>,
    /// Optional live output callback invoked per `stdout`/`stderr` line as it arrives.
    pub on_output: Option<ScriptOutputCallback>,
}

impl ScriptRunRequest {
    /// Creates a new [`ScriptRunRequest`] for `script` with default options.
    pub fn new(script: ScriptDescriptor) -> Self {
        Self {
            script,
            args: Vec::new(),
            working_dir: None,
            extra_env: HashMap::new(),
            cancel_token: None,
            on_output: None,
        }
    }

    pub fn with_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_working_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.working_dir = Some(dir.into());
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_env.insert(key.into(), value.into());
        self
    }

    pub fn with_cancel_token(mut self, token: CancellationToken) -> Self {
        self.cancel_token = Some(token);
        self
    }

    pub fn with_on_output(mut self, callback: ScriptOutputCallback) -> Self {
        self.on_output = Some(callback);
        self
    }
}

/// Completed execution result returned by [`ScriptRunner::run`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ScriptRunResult {
    pub run_id: String,
    pub script_id: String,
    pub exit_code: i32,
    pub succeeded: bool,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
}

impl ScriptRunResult {
    /// Converts a non-zero exit result into a structured [`AppError`] (returns `None` if `succeeded`).
    pub fn to_error(&self, script: &ScriptDescriptor) -> Option<AppError> {
        if self.succeeded {
            return None;
        }
        let mut details = TechnicalDetails::new()
            .with_command(&script.path)
            .with_exit_code(self.exit_code)
            .with_file_path(&script.path);
        if !self.stdout.trim().is_empty() {
            details = details.with_stdout(&self.stdout);
        }
        if !self.stderr.trim().is_empty() {
            details = details.with_stderr(&self.stderr);
        }
        Some(AppError::new(
            ErrorCategory::Platform,
            "scripts.run",
            "Custom Script Failed",
            format!(
                "Custom script '{}' exited with code {}.",
                script.name, self.exit_code
            ),
            details,
            vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
            true,
        ))
    }
}

/// Discovers global scripts in `<app_dir>/scripts/` and project scripts in
/// `<project_dir>/.gitquay/scripts/` for the current host OS (without adapter filtering).
pub fn discover_scripts(
    app_dir: Option<&Path>,
    project_dir: Option<&Path>,
) -> Vec<ScriptDescriptor> {
    discover_scripts_filtered(app_dir, project_dir, None, None, TargetPlatform::current())
}

/// Discovers global and project scripts for a [`ProjectContext`] on the current host OS,
/// filtered by `project.adapter_id` and the current host platform via `scripts.json` manifests
/// and optional per-script `<script>.json` sidecars.
///
/// Fails closed if any manifest or sidecar cannot be read or parsed (prefer
/// [`try_discover_scripts_for_context`] when surfacing metadata errors to the user).
pub fn discover_scripts_for_context(
    app_dir: Option<&Path>,
    project: &ProjectContext,
) -> Vec<ScriptDescriptor> {
    discover_scripts_filtered(
        app_dir,
        Some(&project.project_path),
        Some(&project.repo_path),
        Some(project.adapter_id.as_str()),
        TargetPlatform::current(),
    )
}

/// Fallible manifest-aware discovery for a [`ProjectContext`] on the current host OS.
///
/// Returns a structured [`AppError`] whenever a `scripts.json` manifest or `<script>.json` sidecar
/// exists but cannot be read, resolves outside its scripts root, or contains malformed JSON.
pub fn try_discover_scripts_for_context(
    app_dir: Option<&Path>,
    project: &ProjectContext,
) -> Result<Vec<ScriptDescriptor>, AppError> {
    try_discover_scripts_filtered(
        app_dir,
        Some(&project.project_path),
        Some(&project.repo_path),
        Some(project.adapter_id.as_str()),
        TargetPlatform::current(),
    )
}

/// Cross-platform script discovery parameterized by [`TargetPlatform`] for deterministic testing
/// (without adapter filtering).
pub fn discover_scripts_for_platform(
    app_dir: Option<&Path>,
    project_dir: Option<&Path>,
    repo_dir: Option<&Path>,
    platform: TargetPlatform,
) -> Vec<ScriptDescriptor> {
    discover_scripts_filtered(app_dir, project_dir, repo_dir, None, platform)
}

/// Cross-platform, manifest-aware script discovery filtered by optional `adapter_id` and
/// [`TargetPlatform`].
///
/// Fails closed on malformed/unreadable manifests or sidecars (skipping affected scripts/folders
/// so safeguards are never silently stripped). Use [`try_discover_scripts_filtered`] when errors
/// should be surfaced to the caller.
pub fn discover_scripts_filtered(
    app_dir: Option<&Path>,
    project_dir: Option<&Path>,
    repo_dir: Option<&Path>,
    adapter_id: Option<&str>,
    platform: TargetPlatform,
) -> Vec<ScriptDescriptor> {
    discover_scripts_internal(app_dir, project_dir, repo_dir, adapter_id, platform, false)
        .unwrap_or_default()
}

/// Fallible cross-platform, manifest-aware script discovery filtered by optional `adapter_id` and
/// [`TargetPlatform`].
///
/// Rejects symlinks/junctions whose canonical paths escape their scripts root and returns a
/// structured [`AppError`] on unreadable or malformed `scripts.json` / `<script>.json` metadata.
pub fn try_discover_scripts_filtered(
    app_dir: Option<&Path>,
    project_dir: Option<&Path>,
    repo_dir: Option<&Path>,
    adapter_id: Option<&str>,
    platform: TargetPlatform,
) -> Result<Vec<ScriptDescriptor>, AppError> {
    discover_scripts_internal(app_dir, project_dir, repo_dir, adapter_id, platform, true)
}

fn discover_scripts_internal(
    app_dir: Option<&Path>,
    project_dir: Option<&Path>,
    repo_dir: Option<&Path>,
    adapter_id: Option<&str>,
    platform: TargetPlatform,
    strict_metadata: bool,
) -> Result<Vec<ScriptDescriptor>, AppError> {
    let mut results = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    // Determine whether `repo_dir` is distinct from `project_dir` (subfolder project).
    let distinct_repo_dir = match (project_dir, repo_dir) {
        (Some(proj), Some(repo)) => canonical_path_key(proj) != canonical_path_key(repo),
        (None, Some(_)) => true,
        (_, None) => false,
    };

    // 1. Project scripts: `<ProjectDir>/.gitquay/scripts/` (`project:` prefix)
    //    and (when project lives in a repo subfolder) `<RepoDir>/.gitquay/scripts/` (`repo:` prefix).
    if let Some(proj) = project_dir {
        collect_scripts_in_dir(
            proj,
            &[".gitquay", "scripts"],
            ScriptScope::Project,
            ScriptScope::Project.id_prefix(),
            adapter_id,
            platform,
            strict_metadata,
            &mut seen_paths,
            &mut seen_ids,
            &mut results,
        )?;
    }
    if distinct_repo_dir {
        if let Some(repo) = repo_dir {
            let prefix = if project_dir.is_some() {
                "repo"
            } else {
                ScriptScope::Project.id_prefix()
            };
            collect_scripts_in_dir(
                repo,
                &[".gitquay", "scripts"],
                ScriptScope::Project,
                prefix,
                adapter_id,
                platform,
                strict_metadata,
                &mut seen_paths,
                &mut seen_ids,
                &mut results,
            )?;
        }
    }

    // 2. Global scripts: `<AppDir>/scripts/` (`global:` prefix).
    if let Some(app) = app_dir {
        collect_scripts_in_dir(
            app,
            &[GLOBAL_SCRIPTS_SUBDIR],
            ScriptScope::Global,
            ScriptScope::Global.id_prefix(),
            adapter_id,
            platform,
            strict_metadata,
            &mut seen_paths,
            &mut seen_ids,
            &mut results,
        )?;
    }

    results.sort_by(|a, b| {
        a.scope
            .cmp(&b.scope)
            .then_with(|| {
                let ag = a.group.as_deref().map(str::to_ascii_lowercase);
                let bg = b.group.as_deref().map(str::to_ascii_lowercase);
                ag.cmp(&bg)
            })
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            .then_with(|| {
                a.relative_path
                    .to_ascii_lowercase()
                    .cmp(&b.relative_path.to_ascii_lowercase())
            })
            .then_with(|| a.path.cmp(&b.path))
    });

    Ok(results)
}

/// Validates that a scripts root constructed by appending `sub_segments` (e.g. `[".gitquay", "scripts"]`
/// or `["scripts"]`) under `owner_dir` exists as real, non-symlink directories whose canonical paths
/// stay strictly within `owner_dir`.
///
/// Returns `Ok(None)` when `owner_dir` or any intermediate directory does not exist yet,
/// `Ok(Some((root_dir, canonical_root)))` when valid, or `Err(AppError)` if any segment is a
/// symlink/junction or resolves outside `owner_dir`.
pub(crate) fn validate_scripts_root_within_owner(
    owner_dir: &Path,
    sub_segments: &[&str],
    stage: &str,
) -> Result<Option<(PathBuf, PathBuf)>, AppError> {
    if !owner_dir.is_dir() {
        return Ok(None);
    }
    let canonical_owner = fs::canonicalize(owner_dir).map_err(|err| {
        AppError::io(
            stage,
            format!(
                "Failed to canonicalize owning directory '{}': {err}",
                owner_dir.display()
            ),
            Some(owner_dir.display().to_string()),
        )
    })?;

    let mut current = owner_dir.to_path_buf();
    for segment in sub_segments {
        current.push(segment);
        let meta = match fs::symlink_metadata(&current) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(AppError::io(
                    stage,
                    format!("Failed to inspect scripts directory '{}': {err}", current.display()),
                    Some(current.display().to_string()),
                ));
            }
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(AppError::invalid_input(
                stage,
                format!(
                    "Scripts directory '{}' must not be a symbolic link or junction.",
                    current.display()
                ),
            )
            .with_technical(TechnicalDetails::new().with_file_path(current.display().to_string())));
        }
        let canon_cur = fs::canonicalize(&current).map_err(|err| {
            AppError::io(
                stage,
                format!(
                    "Failed to canonicalize scripts directory '{}': {err}",
                    current.display()
                ),
                Some(current.display().to_string()),
            )
        })?;
        if !canon_cur.starts_with(&canonical_owner) {
            return Err(AppError::invalid_input(
                stage,
                format!(
                    "Scripts directory '{}' resolves outside its owning directory '{}'.",
                    current.display(),
                    owner_dir.display()
                ),
            )
            .with_technical(TechnicalDetails::new().with_file_path(current.display().to_string())));
        }
    }

    let canonical_root = fs::canonicalize(&current).map_err(|err| {
        AppError::io(
            stage,
            format!(
                "Failed to canonicalize scripts root '{}': {err}",
                current.display()
            ),
            Some(current.display().to_string()),
        )
    })?;
    if !canonical_root.starts_with(&canonical_owner) {
        return Err(AppError::invalid_input(
            stage,
            format!(
                "Scripts root '{}' resolves outside its owning directory '{}'.",
                current.display(),
                owner_dir.display()
            ),
        )
        .with_technical(TechnicalDetails::new().with_file_path(current.display().to_string())));
    }

    Ok(Some((current, canonical_root)))
}

/// Verifies that `candidate` is not a symlink/junction and its canonical path resides strictly
/// within `canonical_root`.
pub(crate) fn canonical_path_within_root(canonical_root: &Path, candidate: &Path) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(candidate).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    let resolved = fs::canonicalize(candidate).ok()?;
    if resolved.starts_with(canonical_root) {
        Some(resolved)
    } else {
        None
    }
}

/// Verifies at execution time that `script_path` resides under one of the allowed `(owner_dir, sub_segments)`
/// scripts roots with zero symlinks/junctions on either the scripts root itself OR any path component
/// down to the script file.
pub(crate) fn ensure_script_within_owned_roots(
    script_path: &Path,
    allowed_owned_roots: &[(PathBuf, &[&str])],
) -> Result<PathBuf, AppError> {
    let leaf_meta = fs::symlink_metadata(script_path).map_err(|err| {
        AppError::io(
            "scripts.run.path_escape",
            format!("Custom script '{}' could not be inspected: {err}", script_path.display()),
            Some(script_path.display().to_string()),
        )
    })?;
    if leaf_meta.file_type().is_symlink() || !leaf_meta.file_type().is_file() {
        return Err(AppError::invalid_input(
            "scripts.run.path_escape",
            format!(
                "Custom script '{}' must be a regular file and not a symbolic link.",
                script_path.display()
            ),
        )
        .with_technical(TechnicalDetails::new().with_file_path(script_path.display().to_string())));
    }

    let resolved_script = fs::canonicalize(script_path).map_err(|err| {
        AppError::io(
            "scripts.run.path_escape",
            format!("Custom script '{}' could not be resolved: {err}", script_path.display()),
            Some(script_path.display().to_string()),
        )
    })?;

    for (owner_dir, sub_segments) in allowed_owned_roots {
        let Ok(Some((root_dir, canon_root))) = validate_scripts_root_within_owner(
            owner_dir,
            sub_segments,
            "scripts.run.path_escape",
        ) else {
            continue;
        };

        if !resolved_script.starts_with(&canon_root) {
            continue;
        }

        // Verify every intermediate component from `root_dir` down to `script_path` is a real
        // non-symlink path (rejecting both external escapes and in-root symlink/junction aliases).
        let rel = if let Ok(r) = script_path.strip_prefix(&root_dir) {
            r.to_path_buf()
        } else if let Ok(r) = resolved_script.strip_prefix(&canon_root) {
            r.to_path_buf()
        } else {
            continue;
        };

        let mut cursor = root_dir.clone();
        let mut all_real = true;
        for comp in rel.components() {
            match comp {
                std::path::Component::Normal(part) => {
                    cursor.push(part);
                    match fs::symlink_metadata(&cursor) {
                        Ok(m) if !m.file_type().is_symlink() => {}
                        _ => {
                            all_real = false;
                            break;
                        }
                    }
                }
                _ => {
                    all_real = false;
                    break;
                }
            }
        }

        if all_real {
            if let Ok(canon_cursor) = fs::canonicalize(&cursor) {
                if canon_cursor == resolved_script && canon_cursor.starts_with(&canon_root) {
                    return Ok(resolved_script);
                }
            }
        }
    }

    Err(AppError::invalid_input(
        "scripts.run.path_escape",
        format!(
            "Custom script '{}' resolves outside its allowed scripts directory or traverses a symbolic link.",
            script_path.display()
        ),
    )
    .with_technical(TechnicalDetails::new().with_file_path(script_path.display().to_string())))
}

#[allow(clippy::too_many_arguments)]
fn collect_scripts_in_dir(
    owner_dir: &Path,
    sub_segments: &[&str],
    scope: ScriptScope,
    id_prefix: &str,
    adapter_id: Option<&str>,
    platform: TargetPlatform,
    strict_metadata: bool,
    seen_paths: &mut HashSet<String>,
    seen_ids: &mut HashSet<String>,
    out: &mut Vec<ScriptDescriptor>,
) -> Result<(), AppError> {
    let (root_dir, canonical_root) =
        match validate_scripts_root_within_owner(owner_dir, sub_segments, "scripts.root.path_escape")
        {
            Ok(Some(pair)) => pair,
            Ok(None) => return Ok(()),
            Err(err) => {
                if strict_metadata {
                    return Err(err);
                }
                return Ok(());
            }
        };

    let manifest = match load_manifest_in_dir(&root_dir) {
        Ok(m) => m,
        Err(err) => {
            if strict_metadata {
                return Err(err);
            }
            // Fail closed in non-fallible discovery: never emit scripts when manifest is corrupt.
            return Ok(());
        }
    };

    let bundled_baseline = (scope == ScriptScope::Global).then(bundled_default_manifest);
    let case_insensitive = matches!(platform, TargetPlatform::Windows);
    let mut visited_dirs: HashSet<String> = HashSet::new();
    visited_dirs.insert(canonical_path_key(&canonical_root));

    collect_scripts_recursive(
        &root_dir,
        &canonical_root,
        &root_dir,
        0,
        scope,
        id_prefix,
        adapter_id,
        platform,
        case_insensitive,
        strict_metadata,
        bundled_baseline.as_ref(),
        manifest.as_ref(),
        &mut visited_dirs,
        seen_paths,
        seen_ids,
        out,
    )
}

#[allow(clippy::too_many_arguments)]
fn collect_scripts_recursive(
    root_dir: &Path,
    canonical_root: &Path,
    current_dir: &Path,
    depth: usize,
    scope: ScriptScope,
    id_prefix: &str,
    adapter_id: Option<&str>,
    platform: TargetPlatform,
    case_insensitive: bool,
    strict_metadata: bool,
    bundled_baseline: Option<&ScriptManifest>,
    manifest: Option<&ScriptManifest>,
    visited_dirs: &mut HashSet<String>,
    seen_paths: &mut HashSet<String>,
    seen_ids: &mut HashSet<String>,
    out: &mut Vec<ScriptDescriptor>,
) -> Result<(), AppError> {
    if depth > MAX_SCRIPT_SCAN_DEPTH {
        return Ok(());
    }
    let Ok(entries) = fs::read_dir(current_dir) else {
        return Ok(());
    };

    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();

    for path in paths {
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        // Skip hidden dotfiles and hidden directories (e.g., `.DS_Store`, `.swap.sh`, `.git`).
        if file_name.starts_with('.') {
            continue;
        }

        // Inspect without following links: reject ALL symlinks/junctions (both out-of-root escapes
        // and in-root aliases that could strip manifest/sidecar safeguards or shadow guarded scripts).
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }

        if meta.file_type().is_dir() {
            let Some(canon_dir) = canonical_path_within_root(canonical_root, &path) else {
                continue;
            };
            let dir_key = canonical_path_key(&canon_dir);
            if visited_dirs.insert(dir_key) {
                collect_scripts_recursive(
                    root_dir,
                    canonical_root,
                    &path,
                    depth + 1,
                    scope,
                    id_prefix,
                    adapter_id,
                    platform,
                    case_insensitive,
                    strict_metadata,
                    bundled_baseline,
                    manifest,
                    visited_dirs,
                    seen_paths,
                    seen_ids,
                    out,
                )?;
            }
            continue;
        }

        if !meta.file_type().is_file() {
            continue;
        }

        let Some(kind) = ScriptKind::from_path_for_platform(&path, platform) else {
            continue;
        };

        let Some(canon_file) = canonical_path_within_root(canonical_root, &path) else {
            continue;
        };

        let dedup_key = canonical_path_key(&canon_file);
        if !seen_paths.insert(dedup_key) {
            continue;
        }

        let rel_path = path
            .strip_prefix(root_dir)
            .ok()
            .map(|p| normalize_script_relative_path(&p.to_string_lossy()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| file_name.to_string());

        let sidecar = match load_sidecar_for_script(&path, Some(canonical_root)) {
            Ok(meta) => meta,
            Err(err) => {
                if strict_metadata {
                    return Err(err);
                }
                // Fail closed in non-fallible discovery: exclude scripts with corrupt sidecars.
                continue;
            }
        };

        let baseline = bundled_baseline
            .filter(|_| is_bundled_default_script(&rel_path, case_insensitive));
        let resolved = resolve_script_meta_with_baseline(
            &rel_path,
            baseline,
            manifest,
            sidecar.as_ref(),
            case_insensitive,
        );

        if !resolved.matches_platform(platform) || !resolved.matches_adapter(adapter_id) {
            continue;
        }

        let group = rel_path
            .rsplit_once('/')
            .map(|(dir_part, _)| dir_part.to_string())
            .filter(|s| !s.is_empty());

        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(file_name)
            .to_string();
        let name = resolved.label.unwrap_or(stem);

        let id = format!("{id_prefix}:{rel_path}");
        if !seen_ids.insert(id.clone()) {
            continue;
        }

        let file_bytes = match fs::read(&canon_file) {
            Ok(bytes) => bytes,
            Err(err) => {
                if strict_metadata {
                    return Err(AppError::io(
                        "scripts.read",
                        format!("Failed to read custom script '{}': {err}", path.display()),
                        Some(path.display().to_string()),
                    ));
                }
                continue;
            }
        };

        let fingerprint = compute_script_fingerprint(
            &id,
            &rel_path,
            &file_bytes,
            &name,
            resolved.description.as_deref(),
            resolved.confirm,
            resolved.requires_editor_closed,
            &resolved.adapters,
            &resolved.platforms,
        );

        out.push(ScriptDescriptor {
            id,
            name,
            file_name: file_name.to_string(),
            relative_path: rel_path,
            group,
            description: resolved.description,
            adapters: resolved.adapters,
            platforms: resolved.platforms,
            confirm: resolved.confirm,
            requires_editor_closed: resolved.requires_editor_closed,
            fingerprint,
            path: path.display().to_string(),
            scope,
            kind,
        });
    }

    Ok(())
}

/// Computes a deterministic SHA-256 hex fingerprint over a script's identity, exact file bytes,
/// and resolved metadata/safeguards so explicit user confirmation is bound strictly to what was
/// displayed in the confirmation dialog.
#[allow(clippy::too_many_arguments)]
fn compute_script_fingerprint(
    id: &str,
    relative_path: &str,
    file_bytes: &[u8],
    name: &str,
    description: Option<&str>,
    confirm: bool,
    requires_editor_closed: bool,
    adapters: &[String],
    platforms: &[String],
) -> String {
    fn feed_bytes(hasher: &mut Sha256, tag: &[u8], data: &[u8]) {
        hasher.update(tag);
        hasher.update((data.len() as u64).to_le_bytes());
        hasher.update(data);
    }

    let mut hasher = Sha256::new();
    hasher.update(b"gitquay:script-fingerprint:v1\0");
    feed_bytes(&mut hasher, b"id:", id.as_bytes());
    feed_bytes(&mut hasher, b"rel:", relative_path.as_bytes());
    feed_bytes(&mut hasher, b"bytes:", file_bytes);
    feed_bytes(&mut hasher, b"name:", name.as_bytes());
    feed_bytes(
        &mut hasher,
        b"desc:",
        description.unwrap_or_default().as_bytes(),
    );
    hasher.update([u8::from(confirm), u8::from(requires_editor_closed)]);
    hasher.update((adapters.len() as u64).to_le_bytes());
    for a in adapters {
        feed_bytes(&mut hasher, b"adapter:", a.as_bytes());
    }
    hasher.update((platforms.len() as u64).to_le_bytes());
    for p in platforms {
        feed_bytes(&mut hasher, b"platform:", p.as_bytes());
    }

    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn canonical_path_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    let s = resolved.display().to_string();
    #[cfg(windows)]
    {
        s.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s
    }
}

/// Builds the complete standardized environment variable map for executing a custom script:
///
/// 1. Caller-supplied `extra_env` (applied first so standardized `GITQUAY_*` keys take precedence).
/// 2. Adapter-provided variables from [`EngineAdapter::script_env`] (including `GITQUAY_ADAPTER_ID`,
///    `GITQUAY_ENGINE_PATH`, `GITQUAY_EDITOR_EXE`, `GITQUAY_UBT_EXE`, `GITQUAY_UBT_ASSEMBLY`,
///    `GITQUAY_UBT_DLL`, `GITQUAY_DOTNET_EXE`, `GITQUAY_MONO_EXE`, `GITQUAY_ENGINE_ASSOCIATION`).
/// 3. Guaranteed core variables: `GITQUAY_REPO_PATH`, `GITQUAY_PROJECT_PATH`,
///    `GITQUAY_PROJECT_NAME`, `GITQUAY_PROJECT_FILE` (when present), and `GITQUAY_GIT_EXE`
///    (when provided).
pub fn build_script_env(
    adapter: &dyn EngineAdapter,
    project: &ProjectContext,
    git_exe: Option<&Path>,
    extra_env: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut env = extra_env.clone();

    // Merge adapter-provided variables first.
    for (k, v) in adapter.script_env(project) {
        env.insert(k, v);
    }

    // Guarantee baseline standardized variables are always set even for minimal/mock adapters.
    env.entry("GITQUAY_ADAPTER_ID".to_string())
        .or_insert_with(|| adapter.id().to_string());
    env.insert(
        "GITQUAY_REPO_PATH".to_string(),
        project.repo_path.display().to_string(),
    );
    env.insert(
        "GITQUAY_PROJECT_PATH".to_string(),
        project.project_path.display().to_string(),
    );
    env.insert(
        "GITQUAY_PROJECT_NAME".to_string(),
        project.project_name.clone(),
    );
    if !env.contains_key("GITQUAY_PROJECT_FILE") {
        if let Some(ref project_file) = project.project_file {
            env.insert(
                "GITQUAY_PROJECT_FILE".to_string(),
                project_file.display().to_string(),
            );
        }
    }
    if let Some(git) = git_exe {
        env.insert("GITQUAY_GIT_EXE".to_string(), git.display().to_string());
    }

    env
}

/// Internal environment variable carrying the Windows batch script path for `cmd.exe /S /C`.
const INTERNAL_BATCH_SCRIPT_ENV: &str = "__GITQUAY_BATCH_SCRIPT__";

/// Prefix for internal environment variables carrying literal Windows batch arguments.
const INTERNAL_BATCH_ARG_ENV_PREFIX: &str = "__GITQUAY_BATCH_ARG_";

/// Resolved OS interpreter invocation `(program, args)` for executing a custom script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptInvocation {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Optional raw trailing command-line argument passed via `CommandExt::raw_arg` on Windows
    /// (used for `cmd.exe /D /V:OFF /S /C ""%__GITQUAY_BATCH_SCRIPT__%" ..."`).
    pub raw_tail_arg: Option<OsString>,
    /// Internal environment variables required by the launcher (applied after user/adapter env).
    pub internal_env: Vec<(String, String)>,
}

/// Validates that a Windows batch script path or argument does not contain characters that
/// cannot be safely represented inside double-quoted `cmd.exe` environment expansion.
fn validate_windows_batch_value(value: &str, label: &str, file_path: &str) -> Result<(), AppError> {
    if value.contains(['"', '\r', '\n', '\0']) {
        return Err(AppError::invalid_input(
            "scripts.validate",
            format!(
                "Windows batch scripts (.bat/.cmd) do not support {label} containing double quotes, newlines, or NUL characters."
            ),
        )
        .with_technical(TechnicalDetails::new().with_file_path(file_path)));
    }
    Ok(())
}

/// Builds the OS-appropriate interpreter invocation `(program, args)` for `script`.
pub fn build_script_invocation(
    script: &ScriptDescriptor,
    extra_args: &[String],
    platform: TargetPlatform,
) -> Result<ScriptInvocation, AppError> {
    let script_path = PathBuf::from(&script.path);
    if !script_path.is_file() {
        return Err(AppError::io(
            "scripts.validate",
            format!("Custom script '{}' does not exist.", script_path.display()),
            Some(script.path.clone()),
        ));
    }

    let expected_kind = ScriptKind::from_path_for_platform(&script_path, platform).ok_or_else(|| {
        AppError::invalid_input(
            "scripts.validate",
            format!(
                "Custom script '{}' is not supported on platform '{}'.",
                script.file_name,
                platform.as_str()
            ),
        )
        .with_technical(TechnicalDetails::new().with_file_path(&script.path))
    })?;

    if expected_kind != script.kind {
        return Err(AppError::invalid_input(
            "scripts.validate",
            format!(
                "Custom script '{}' kind mismatch (expected {:?}, got {:?}).",
                script.file_name, expected_kind, script.kind
            ),
        )
        .with_technical(TechnicalDetails::new().with_file_path(&script.path)));
    }

    let invocation = match expected_kind {
        ScriptKind::Batch => {
            // Pass the script path and every argument via dedicated internal environment variables
            // expanded once inside `"..."` under `cmd.exe /D /V:OFF /S /C ""...""`:
            // - `/D` disables AutoRun registry commands.
            // - `/V:OFF` disables delayed `!var!` expansion so `!` stays literal.
            // - `/S` strips strictly the single outermost quote pair.
            // - Single-pass `%VAR%` expansion inside `"..."` keeps cmd metacharacters
            //   (`&`, `|`, `<`, `>`, `(`, `)`, `^`, `%`, spaces) completely literal without
            //   ever executing secondary commands or expanding `%TEMP%` inside values.
            let script_str = script_path.to_str().ok_or_else(|| {
                AppError::invalid_input(
                    "scripts.validate",
                    format!(
                        "Custom script path '{}' contains non-UTF-8 characters.",
                        script_path.display()
                    ),
                )
            })?;
            validate_windows_batch_value(script_str, "a script path", &script.path)?;

            let mut internal_env = Vec::with_capacity(1 + extra_args.len());
            internal_env.push((INTERNAL_BATCH_SCRIPT_ENV.to_string(), script_str.to_string()));

            let mut cmd_inner = format!("\"%{INTERNAL_BATCH_SCRIPT_ENV}%\"");
            for (idx, arg) in extra_args.iter().enumerate() {
                validate_windows_batch_value(arg, "arguments", &script.path)?;
                let var_name = format!("{INTERNAL_BATCH_ARG_ENV_PREFIX}{idx}__");
                cmd_inner.push_str(&format!(" \"%{var_name}%\""));
                internal_env.push((var_name, arg.clone()));
            }
            let raw_cmd = format!("\"{cmd_inner}\"");

            ScriptInvocation {
                program: PathBuf::from("cmd.exe"),
                args: vec![
                    OsString::from("/D"),
                    OsString::from("/V:OFF"),
                    OsString::from("/S"),
                    OsString::from("/C"),
                ],
                raw_tail_arg: Some(OsString::from(raw_cmd)),
                internal_env,
            }
        }
        ScriptKind::PowerShell => {
            let mut args = Vec::with_capacity(7 + extra_args.len());
            args.push(OsString::from("-NoLogo"));
            args.push(OsString::from("-NoProfile"));
            args.push(OsString::from("-NonInteractive"));
            args.push(OsString::from("-ExecutionPolicy"));
            args.push(OsString::from("Bypass"));
            args.push(OsString::from("-File"));
            args.push(script_path.as_os_str().to_os_string());
            for a in extra_args {
                args.push(OsString::from(a));
            }
            ScriptInvocation {
                program: PathBuf::from("powershell.exe"),
                args,
                raw_tail_arg: None,
                internal_env: Vec::new(),
            }
        }
        ScriptKind::Shell => build_unix_shell_invocation(&script_path, extra_args),
    };

    Ok(invocation)
}

fn build_unix_shell_invocation(script_path: &Path, extra_args: &[String]) -> ScriptInvocation {
    let shebang = read_shebang(script_path);

    // On Unix, if the file is marked executable and specifies a `#!` shebang, invoke it directly.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if shebang.is_some() {
            if let Ok(meta) = fs::metadata(script_path) {
                if meta.permissions().mode() & 0o111 != 0 {
                    return ScriptInvocation {
                        program: script_path.to_path_buf(),
                        args: extra_args.iter().map(OsString::from).collect(),
                        raw_tail_arg: None,
                        internal_env: Vec::new(),
                    };
                }
            }
        }
    }

    if let Some((interp, interp_arg)) = shebang {
        let mut args = Vec::with_capacity(2 + extra_args.len());
        if let Some(arg) = interp_arg {
            args.push(OsString::from(arg));
        }
        args.push(script_path.as_os_str().to_os_string());
        for a in extra_args {
            args.push(OsString::from(a));
        }
        return ScriptInvocation {
            program: PathBuf::from(interp),
            args,
            raw_tail_arg: None,
            internal_env: Vec::new(),
        };
    }

    let mut args = Vec::with_capacity(1 + extra_args.len());
    args.push(script_path.as_os_str().to_os_string());
    for a in extra_args {
        args.push(OsString::from(a));
    }
    ScriptInvocation {
        program: PathBuf::from("/bin/sh"),
        args,
        raw_tail_arg: None,
        internal_env: Vec::new(),
    }
}

/// Parses an optional `#!interpreter [optional-arg]` shebang from the first line of `script_path`.
fn read_shebang(script_path: &Path) -> Option<(String, Option<String>)> {
    let bytes = fs::read(script_path).ok()?;
    let first_line_end = bytes
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(bytes.len());
    let first_line = std::str::from_utf8(&bytes[..first_line_end]).ok()?;
    let rest = first_line
        .trim_start_matches('\u{feff}')
        .strip_prefix("#!")?
        .trim();
    if rest.is_empty() {
        return None;
    }
    let mut parts = rest.splitn(2, char::is_whitespace);
    let interp = parts.next()?.trim();
    if interp.is_empty() {
        return None;
    }
    let arg = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    Some((interp.to_string(), arg))
}

/// Async custom script executor with live line streaming and full process-tree cancellation.
#[derive(Debug, Default, Clone, Copy)]
pub struct ScriptRunner;

impl ScriptRunner {
    /// Creates a new [`ScriptRunner`].
    pub const fn new() -> Self {
        Self
    }

    /// Runs a custom script with standardized `GITQUAY_*` environment injection, live `stdout`/`stderr`
    /// streaming, and full process-tree termination on cancellation or drop.
    pub async fn run(
        &self,
        adapter: &dyn EngineAdapter,
        project: &ProjectContext,
        git_exe: Option<&Path>,
        request: ScriptRunRequest,
    ) -> Result<ScriptRunResult, AppError> {
        let invocation = build_script_invocation(
            &request.script,
            &request.args,
            TargetPlatform::current(),
        )?;

        let run_id = format!(
            "script-run-{}",
            NEXT_SCRIPT_RUN_ID.fetch_add(1, Ordering::Relaxed)
        );
        let command_display = format_command_display(
            &invocation.program,
            &invocation.args,
            invocation.raw_tail_arg.as_deref(),
        );

        if let Some(ref token) = request.cancel_token {
            if token.is_cancelled() {
                return Err(script_cancelled_error(&request.script, &command_display));
            }
        }

        let working_dir = resolve_working_dir(request.working_dir.as_deref(), project)?;
        let env = build_script_env(adapter, project, git_exe, &request.extra_env);

        let mut cmd = Command::new(&invocation.program);
        cmd.args(&invocation.args);
        if let Some(ref raw_tail) = invocation.raw_tail_arg {
            #[cfg(windows)]
            cmd.raw_arg(raw_tail);
            #[cfg(not(windows))]
            cmd.arg(raw_tail);
        }
        cmd.current_dir(&working_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in &env {
            cmd.env(k, v);
        }
        // Apply launcher-internal env vars last so user/adapter env cannot collide with them.
        for (k, v) in &invocation.internal_env {
            cmd.env(k, v);
        }

        // Only the two bundled global terminal launchers (`OpenTerminal.bat` / `OpenTerminal.sh`)
        // run detached from the kill-on-close process-tree guard; all custom scripts keep full
        // process-tree cancellation so Stop always terminates compilers and child processes.
        let detached = is_bundled_terminal_launcher(&request.script);
        configure_command(&mut cmd, !detached);

        let started_at = Instant::now();
        let mut child = cmd.spawn().map_err(|err| {
            AppError::new(
                ErrorCategory::Io,
                "scripts.spawn",
                "Failed to Start Custom Script",
                format!(
                    "Could not launch custom script '{}' via '{}': {err}",
                    request.script.name,
                    invocation.program.display()
                ),
                TechnicalDetails::new()
                    .with_command(&command_display)
                    .with_file_path(&request.script.path),
                vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
                true,
            )
        })?;

        let tree_guard = if detached {
            ProcessTreeGuard::detached()
        } else {
            ProcessTreeGuard::attach_and_resume(&mut child).map_err(|reason| {
                AppError::new(
                    ErrorCategory::Platform,
                    "scripts.spawn",
                    "Failed to Initialize Script Process Guard",
                    format!(
                        "Could not attach process-tree guard for custom script '{}': {reason}",
                        request.script.name
                    ),
                    TechnicalDetails::new()
                        .with_command(&command_display)
                        .with_file_path(&request.script.path),
                    vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
                    true,
                )
            })?
        };

        let stdout_pipe = child.stdout.take().ok_or_else(|| {
            AppError::internal("scripts.spawn", "Custom script stdout pipe was unavailable.")
        })?;
        let stderr_pipe = child.stderr.take().ok_or_else(|| {
            AppError::internal("scripts.spawn", "Custom script stderr pipe was unavailable.")
        })?;

        let dispatcher = Arc::new(OutputDispatcher::new(request.on_output.clone()));

        let stdout_task = {
            let run_id = run_id.clone();
            let script_id = request.script.id.clone();
            let dispatcher = Arc::clone(&dispatcher);
            tokio::spawn(async move {
                stream_pipe_lines(
                    stdout_pipe,
                    run_id,
                    script_id,
                    ScriptOutputStream::Stdout,
                    dispatcher,
                )
                .await
            })
        };

        let stderr_task = {
            let run_id = run_id.clone();
            let script_id = request.script.id.clone();
            let dispatcher = Arc::clone(&dispatcher);
            tokio::spawn(async move {
                stream_pipe_lines(
                    stderr_pipe,
                    run_id,
                    script_id,
                    ScriptOutputStream::Stderr,
                    dispatcher,
                )
                .await
            })
        };

        let mut cleanup = ScriptCleanupGuard {
            dispatcher,
            tree_guard,
            stdout_task: Some(stdout_task),
            stderr_task: Some(stderr_task),
        };

        let cancel_token = request.cancel_token.clone();

        // Phase 1: Drain stdout and stderr concurrently BEFORE reaping `child` so Unix PGID
        // ownership stays valid while descendants may still hold pipe write-ends open.
        let (stdout, stderr) = if let Some(ref token) = cancel_token {
            tokio::select! {
                biased;
                _ = token.cancelled() => {
                    cleanup.terminate_and_reap(&mut child).await;
                    return Err(script_cancelled_error(&request.script, &command_display));
                }
                res = cleanup.drain_pipes(&command_display, &request.script.path) => res?,
            }
        } else {
            cleanup
                .drain_pipes(&command_display, &request.script.path)
                .await?
        };

        // Phase 2: Reap the child process while still observing cancellation.
        let status = if let Some(ref token) = cancel_token {
            tokio::select! {
                biased;
                _ = token.cancelled() => {
                    cleanup.terminate_and_reap(&mut child).await;
                    return Err(script_cancelled_error(&request.script, &command_display));
                }
                res = child.wait() => res.map_err(|err| {
                    AppError::io(
                        "scripts.wait",
                        format!("Failed waiting for custom script '{}': {err}", request.script.name),
                        Some(request.script.path.clone()),
                    )
                    .with_technical(TechnicalDetails::new().with_command(&command_display))
                })?
            }
        } else {
            child.wait().await.map_err(|err| {
                AppError::io(
                    "scripts.wait",
                    format!("Failed waiting for custom script '{}': {err}", request.script.name),
                    Some(request.script.path.clone()),
                )
                .with_technical(TechnicalDetails::new().with_command(&command_display))
            })?
        };

        cleanup.disarm();

        let exit_code = status.code().unwrap_or(-1);
        let duration_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);

        Ok(ScriptRunResult {
            run_id,
            script_id: request.script.id,
            exit_code,
            succeeded: status.success(),
            stdout,
            stderr,
            duration_ms,
        })
    }

    /// Executes a custom script on a [`ProjectHandle`]'s Exclusive Mutation Lane
    /// ([`MutationOperation::Script`]), automatically injecting `GITQUAY_GIT_EXE` from the
    /// project's [`crate::git::GitRunner`] and linking both the caller's cancellation token and
    /// the project actor's shutdown token.
    pub async fn run_on_project(
        &self,
        handle: &ProjectHandle,
        adapter: &dyn EngineAdapter,
        project: &ProjectContext,
        policy: MutationContentionPolicy,
        mut request: ScriptRunRequest,
    ) -> Result<ScriptRunResult, AppError> {
        let git_exe = handle.git_runner().executable().to_path_buf();
        let shutdown_token = handle.core().shutdown_token();

        let (linked_token, _forwarder) =
            link_cancellation_tokens(request.cancel_token.take(), shutdown_token);
        request.cancel_token = Some(linked_token);

        let runner = *self;
        handle
            .run_mutation(MutationOperation::Script, policy, move || async move {
                runner.run(adapter, project, Some(&git_exe), request).await
            })
            .await
    }
}

/// Links an optional caller cancellation token with a project shutdown token into a single
/// combined token, automatically aborting the background forwarder task on drop.
pub(crate) fn link_cancellation_tokens(
    caller: Option<CancellationToken>,
    shutdown: CancellationToken,
) -> (CancellationToken, AbortOnDrop) {
    let combined = CancellationToken::new();
    if caller.as_ref().is_some_and(CancellationToken::is_cancelled) || shutdown.is_cancelled() {
        combined.cancel();
    }
    let combined_clone = combined.clone();

    let handle = tokio::spawn(async move {
        if combined_clone.is_cancelled() {
            return;
        }
        match caller {
            Some(user_token) => {
                tokio::select! {
                    _ = user_token.cancelled() => combined_clone.cancel(),
                    _ = shutdown.cancelled() => combined_clone.cancel(),
                }
            }
            None => {
                shutdown.cancelled().await;
                combined_clone.cancel();
            }
        }
    });

    (combined, AbortOnDrop(handle))
}

pub(crate) struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn resolve_working_dir(
    explicit: Option<&Path>,
    project: &ProjectContext,
) -> Result<PathBuf, AppError> {
    if let Some(dir) = explicit {
        if dir.is_dir() {
            return Ok(dir.to_path_buf());
        }
        return Err(AppError::io(
            "scripts.validate",
            format!("Script working directory '{}' does not exist.", dir.display()),
            Some(dir.display().to_string()),
        ));
    }

    if project.project_path.is_dir() {
        return Ok(project.project_path.clone());
    }
    if project.repo_path.is_dir() {
        return Ok(project.repo_path.clone());
    }

    Err(AppError::io(
        "scripts.validate",
        format!(
            "Neither project directory '{}' nor repository directory '{}' exists.",
            project.project_path.display(),
            project.repo_path.display()
        ),
        Some(project.project_path.display().to_string()),
    ))
}

struct OutputDispatcherState {
    next_sequence: u64,
    stopped: bool,
}

/// Serializes sequence assignment and callback invocation across concurrent `stdout`/`stderr`
/// reader tasks, and guarantees zero callbacks are delivered once [`Self::stop`] is called.
struct OutputDispatcher {
    state: Mutex<OutputDispatcherState>,
    callback: Option<ScriptOutputCallback>,
}

impl OutputDispatcher {
    fn new(callback: Option<ScriptOutputCallback>) -> Self {
        Self {
            state: Mutex::new(OutputDispatcherState {
                next_sequence: 1,
                stopped: false,
            }),
            callback,
        }
    }

    fn emit(&self, run_id: &str, script_id: &str, stream: ScriptOutputStream, line: String) {
        let Some(ref cb) = self.callback else {
            return;
        };
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.stopped {
            return;
        }
        let sequence = guard.next_sequence;
        guard.next_sequence += 1;
        cb(ScriptOutputLine {
            run_id: run_id.to_string(),
            script_id: script_id.to_string(),
            stream,
            line,
            sequence,
        });
    }

    fn stop(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.stopped = true;
    }
}

struct ScriptCleanupGuard {
    dispatcher: Arc<OutputDispatcher>,
    tree_guard: ProcessTreeGuard,
    stdout_task: Option<JoinHandle<std::io::Result<String>>>,
    stderr_task: Option<JoinHandle<std::io::Result<String>>>,
}

impl ScriptCleanupGuard {
    async fn drain_pipes(
        &mut self,
        command_display: &str,
        script_path: &str,
    ) -> Result<(String, String), AppError> {
        // Clear each `JoinHandle` immediately when its result is consumed so cancelling this
        // future inside `tokio::select!` after one stream closes early can never re-poll a
        // completed `JoinHandle` inside `terminate_and_reap` (which would panic in Tokio).
        let mut out_join = None;
        let mut err_join = None;

        while out_join.is_none() || err_join.is_none() {
            tokio::select! {
                res = async { self.stdout_task.as_mut().expect("stdout task present").await }, if out_join.is_none() => {
                    self.stdout_task = None;
                    out_join = Some(res);
                }
                res = async { self.stderr_task.as_mut().expect("stderr task present").await }, if err_join.is_none() => {
                    self.stderr_task = None;
                    err_join = Some(res);
                }
            }
        }

        let out_join = out_join.expect("stdout task completed");
        let err_join = err_join.expect("stderr task completed");

        let stdout = out_join
            .map_err(|err| {
                AppError::internal(
                    "scripts.io",
                    format!("Script stdout reader task failed unexpectedly: {err}"),
                )
                .with_technical(
                    TechnicalDetails::new()
                        .with_command(command_display)
                        .with_file_path(script_path),
                )
            })?
            .map_err(|err| {
                AppError::io(
                    "scripts.io",
                    format!("Failed reading script stdout: {err}"),
                    Some(script_path.to_string()),
                )
                .with_technical(TechnicalDetails::new().with_command(command_display))
            })?;

        let stderr = err_join
            .map_err(|err| {
                AppError::internal(
                    "scripts.io",
                    format!("Script stderr reader task failed unexpectedly: {err}"),
                )
                .with_technical(
                    TechnicalDetails::new()
                        .with_command(command_display)
                        .with_file_path(script_path),
                )
            })?
            .map_err(|err| {
                AppError::io(
                    "scripts.io",
                    format!("Failed reading script stderr: {err}"),
                    Some(script_path.to_string()),
                )
                .with_technical(TechnicalDetails::new().with_command(command_display))
            })?;

        Ok((stdout, stderr))
    }

    async fn terminate_and_reap(&mut self, child: &mut Child) {
        // Stop callback delivery FIRST so buffered pipe lines cannot fire after Stop.
        self.dispatcher.stop();
        self.tree_guard.terminate(child).await;
        if let Some(h) = self.stdout_task.take() {
            h.abort();
            let _ = h.await;
        }
        if let Some(h) = self.stderr_task.take() {
            h.abort();
            let _ = h.await;
        }
    }

    fn disarm(&mut self) {
        self.tree_guard.disarm();
    }
}

impl Drop for ScriptCleanupGuard {
    fn drop(&mut self) {
        self.dispatcher.stop();
        if let Some(h) = self.stdout_task.take() {
            h.abort();
        }
        if let Some(h) = self.stderr_task.take() {
            h.abort();
        }
        self.tree_guard.terminate_descendants();
    }
}

/// Streams lines from an async pipe live through `dispatcher` while accumulating a bounded tail string.
async fn stream_pipe_lines<R: AsyncRead + Unpin>(
    pipe: R,
    run_id: String,
    script_id: String,
    stream: ScriptOutputStream,
    dispatcher: Arc<OutputDispatcher>,
) -> std::io::Result<String> {
    let mut reader = BufReader::new(pipe);
    let mut line_buf: Vec<u8> = Vec::new();
    let mut captured = String::new();

    loop {
        line_buf.clear();
        let n = read_line_bounded(&mut reader, &mut line_buf, MAX_STREAM_LINE_BYTES).await?;
        if n == 0 {
            break;
        }

        let ended_with_newline = line_buf.ends_with(b"\n");
        if ended_with_newline {
            line_buf.pop();
        }
        if line_buf.ends_with(b"\r") {
            line_buf.pop();
        }

        let text = String::from_utf8_lossy(&line_buf).into_owned();
        dispatcher.emit(&run_id, &script_id, stream, text.clone());

        append_bounded_tail(&mut captured, &text, ended_with_newline);
    }

    Ok(captured)
}

/// Reads bytes from `reader` up to `\n` or `max_bytes`, avoiding OOM on lines without newlines.
async fn read_line_bounded<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<usize> {
    let mut total = 0usize;
    while total < max_bytes {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            break;
        }
        let remaining = max_bytes - total;
        let search_len = available.len().min(remaining);
        if let Some(nl_pos) = available[..search_len].iter().position(|&b| b == b'\n') {
            let take = nl_pos + 1;
            out.extend_from_slice(&available[..take]);
            reader.consume(take);
            total += take;
            break;
        } else {
            out.extend_from_slice(&available[..search_len]);
            reader.consume(search_len);
            total += search_len;
        }
    }
    Ok(total)
}

fn append_bounded_tail(captured: &mut String, line: &str, with_newline: bool) {
    captured.push_str(line);
    if with_newline {
        captured.push('\n');
    }
    if captured.len() > MAX_CAPTURED_OUTPUT_BYTES {
        let excess = captured.len() - MAX_CAPTURED_OUTPUT_BYTES;
        let mut cut = excess;
        while cut < captured.len() && !captured.is_char_boundary(cut) {
            cut += 1;
        }
        captured.drain(..cut);
    }
}

fn script_cancelled_error(script: &ScriptDescriptor, command_display: &str) -> AppError {
    AppError::new(
        ErrorCategory::Cancelled,
        "scripts.cancelled",
        "Custom Script Stopped",
        format!("Custom script '{}' was stopped by the user.", script.name),
        TechnicalDetails::new()
            .with_command(command_display)
            .with_file_path(&script.path),
        Vec::new(),
        true,
    )
}

fn format_command_display(
    program: &Path,
    args: &[OsString],
    raw_tail_arg: Option<&std::ffi::OsStr>,
) -> String {
    let mut parts = Vec::with_capacity(args.len() + 2);
    parts.push(program.display().to_string());
    for arg in args {
        parts.push(arg.to_string_lossy().into_owned());
    }
    if let Some(raw) = raw_tail_arg {
        parts.push(raw.to_string_lossy().into_owned());
    }
    parts.join(" ")
}
