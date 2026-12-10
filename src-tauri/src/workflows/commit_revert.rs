//! Commit & Push, Local Changes, Local Ignore, and Guarded Safe Revert workflows
//! (`docs/SPECIFICATION.md` §§2.1, 3.2, 5, 6).
//!
//! Hard architectural invariants enforced throughout:
//! - NEVER invokes `git stash`.
//! - NEVER mutates global `~/.gitconfig` (all overrides are per-invocation via `GitRunner`).
//! - Passes batch path lists via `--literal-pathspecs --pathspec-from-file=- --pathspec-file-nul`.
//! - Uses the project actor's Exclusive Mutation Lane for commit/push/revert and the
//!   Background Read-Only Lane for status/diff queries.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};
use specta::Type;
use tempfile::NamedTempFile;

use crate::adapter::unreal::{is_unreal_binary_asset, UNREAL_ADAPTER_ID};
use crate::adapter::{
    AdapterRegistry, DiffMergeTool, DiffMergeToolKind, EngineAdapter, ProjectContext,
};
use crate::config::{
    load_local_ignore, load_repo_config, load_repo_state, save_local_ignore,
    validate_and_normalize_ignore_path,
};
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::parsers::{parse_diff_name_status_z, parse_push_porcelain, DiffEntry, DiffStatus};
use crate::git::{
    BranchHeader, CancellationToken, GitCommand, GitRunner, PushFlag, PushResult, StatusEntry,
    StatusKind,
};
use crate::platform::file_lock::find_locking_processes;
use crate::platform::shell::{resolve_executable_candidate, ShellLauncher, SystemShellLauncher};
use crate::project::{
    validate_remote_name, BackgroundOperation, MutationContentionPolicy, MutationOperation,
    ProjectHandle, DEFAULT_REMOTE_NAME,
};
use crate::tx::journal::{gitquay_dir, read_journal};
use crate::tx::preflight::{check_index_lock, detect_external_git_state};
use crate::ue_plugin::DiffAssetsParams;
use crate::workflows::branches::resolve_ref_optional;
use crate::workflows::lfs_locks::{
    auto_unlock_affected_paths_unlocked, should_auto_unlock_on_commit,
    should_auto_unlock_on_revert,
};

/// Maximum text diff payload size returned inline (512 KiB) to keep IPC responsive.
pub const MAX_INLINE_DIFF_BYTES: usize = 512 * 1024;

/// Maximum bytes sampled when sniffing whether an untracked file is binary.
const BINARY_SNIFF_BYTES: usize = 8 * 1024;

/// Subdirectory under `<git_dir>/gitquay/` holding temporary left-side files for external diffs.
const DIFF_TEMP_SUBDIR: &str = "diff-tmp";

/// Age threshold after which stale temporary diff directories are pruned on next diff launch.
const DIFF_TEMP_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Monotonic counter ensuring unique temporary diff directories even within the same millisecond.
static DIFF_TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Content asset file extensions mapped to [`ChangeCategory::Content`] when not under `Source/`.
const CONTENT_EXTENSIONS: &[&str] = &[
    "uasset", "umap", "upk", "udk", "unity", "prefab", "asset", "mat", "fbx", "obj", "glb", "gltf",
    "blend", "png", "jpg", "jpeg", "tga", "bmp", "gif", "webp", "exr", "hdr", "dds", "psd", "wav",
    "ogg", "mp3", "flac", "mp4", "mov", "webm", "ttf", "otf", "woff", "woff2",
];

/// Source code file extensions mapped to [`ChangeCategory::Source`] when not under `Content/`.
const SOURCE_EXTENSIONS: &[&str] = &[
    "c", "cc", "cpp", "cxx", "h", "hh", "hpp", "hxx", "inl", "cs", "rs", "ts", "tsx", "js", "jsx",
    "mjs", "cjs", "py", "go", "java", "kt", "kts", "swift", "m", "mm", "hlsl", "hlsli", "usf",
    "ush", "glsl", "vert", "frag", "wgsl", "shader", "lua", "rb", "php", "sh", "bash", "zsh",
    "ps1", "psm1", "bat", "cmd", "cmake", "gradle", "sql", "html", "htm", "css", "scss", "sass",
    "less", "vue", "svelte",
];

// ---------------------------------------------------------------------------
// Public DTOs (tauri-specta typed IPC contracts)
// ---------------------------------------------------------------------------

/// UI grouping category for a working-tree change (`docs/SPECIFICATION.md` §2.1 & §9.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChangeCategory {
    Content,
    Source,
    Other,
    LocalIgnore,
}

/// Single working-tree entry returned by [`list_local_changes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LocalChangeItem {
    /// Current repository-relative path (forward-slash normalized).
    pub path: String,
    /// Original path when `kind == StatusKind::RenamedOrCopied`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_path: Option<String>,
    pub kind: StatusKind,
    /// Two-character Git porcelain v2 `XY` code (e.g. `"M."`, `".M"`, `"MM"`, `"??"`, `"UU"`).
    pub xy: String,
    /// Staged (index) status character (`X`).
    pub index_status: char,
    /// Unstaged (worktree) status character (`Y`).
    pub worktree_status: char,
    pub staged: bool,
    pub unstaged: bool,
    pub is_untracked: bool,
    pub is_unmerged: bool,
    /// `true` for engine binary assets (e.g., `.uasset` / `.umap`) handled via engine diff tools.
    pub is_binary_asset: bool,
    pub category: ChangeCategory,
    /// `true` when this path is matched by `.git/gitquay/ignore`.
    pub is_locally_ignored: bool,
    /// Default checkbox selection state for Commit UI (`false` when locally ignored or unmerged).
    pub default_selected: bool,
    /// Rename/copy similarity score (`0..=100`), if applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<u8>,
}

/// Aggregated working-tree status, categorization, local ignore list, and commit prefix suggestion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LocalChangesResponse {
    pub project_id: String,
    pub branch: BranchHeader,
    /// Optional suggested commit message prefix derived from the current branch / task key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_commit_prefix: Option<String>,
    /// Effective repository preference for automatic commit prefixes.
    pub auto_prefix_enabled: bool,
    pub items: Vec<LocalChangeItem>,
    pub local_ignore_paths: Vec<String>,
    pub has_unmerged: bool,
    pub total_count: u32,
    pub staged_count: u32,
    pub unstaged_count: u32,
    pub untracked_count: u32,
    pub locally_ignored_count: u32,
}

/// Scope selector for inline text diff retrieval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FileDiffScope {
    /// Diff working-tree and staged changes against `HEAD` (default for Commit view).
    #[default]
    Head,
    /// Diff staged index changes against `HEAD` (`git diff --cached`).
    Staged,
    /// Diff unstaged working-tree changes against the index (`git diff`).
    Unstaged,
}

/// Request payload for retrieving an inline text diff for a single repository file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FileDiffRequest {
    pub project_id: String,
    pub path: String,
    #[serde(default)]
    pub scope: FileDiffScope,
}

/// Inline text diff preview plus resolved external/engine diff tool metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FileDiffResponse {
    pub path: String,
    pub scope: FileDiffScope,
    pub patch: String,
    pub is_binary: bool,
    pub is_untracked: bool,
    pub truncated: bool,
    pub diff_tool: DiffMergeTool,
}

/// Request payload for launching an external or engine-native diff for a repository file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LaunchFileDiffRequest {
    pub project_id: String,
    pub path: String,
}

/// Mechanism selected to launch the external/engine diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LaunchDiffMethod {
    /// Diffed live inside a running Unreal Editor via `GitQuayEditorPlugin`.
    LiveUnrealEditorPlugin,
    /// Launched headless `gitquay merge-proxy --mode diff` wrapping `UnrealEditor`.
    UnrealMergeProxy,
    /// Launched the user-configured external text diff tool.
    ExternalDiffTool,
}

/// Outcome returned when launching an external or engine diff tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LaunchFileDiffResult {
    pub project_id: String,
    pub path: String,
    pub method: LaunchDiffMethod,
    pub diff_tool: DiffMergeTool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// Request payload for adding or removing paths in `.git/gitquay/ignore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LocalIgnoreUpdateRequest {
    pub project_id: String,
    pub paths: Vec<String>,
}

/// Suggested commit message prefix metadata derived from the current branch or explicit task key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CommitPrefixSuggestion {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    pub auto_prefix_enabled: bool,
}

/// Request payload for [`commit_only`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CommitRequest {
    pub project_id: String,
    pub message: String,
    /// Explicit list of repository-relative paths to stage & commit.
    ///
    /// When `None`, defaults to all working-tree changes EXCEPT paths in `.git/gitquay/ignore`.
    /// When `Some(paths)`, stages & commits ONLY those exact paths (allowing explicit opt-in of
    /// locally ignored paths when deliberately selected by the user).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
    /// Overrides the repository's automatic commit prefix preference for this commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_prefix: Option<bool>,
    /// Optional explicit task key (e.g., `"PROJ-123"`) used instead of parsing the branch name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_key: Option<String>,
    /// Optional explicit commit prefix override (e.g., `"Fixes #42 "` from a task tracker).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_prefix: Option<String>,
    /// Optional override for automatic Git LFS unlock on committed paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_unlock_lfs: Option<bool>,
}

/// Outcome returned by [`commit_only`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CommitResult {
    pub project_id: String,
    pub commit_hash: String,
    pub short_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_prefix: Option<String>,
    pub committed_paths: Vec<String>,
    #[serde(default)]
    pub unlocked_lfs_paths: Vec<String>,
    #[serde(default)]
    pub lfs_unlock_warnings: Vec<AppError>,
}

/// Request payload for [`push_unpushed`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PushUnpushedRequest {
    pub project_id: String,
    /// Optional target remote name (defaults to tracking remote or `"origin"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Automatically pass `--set-upstream` when the current branch has no tracking upstream yet
    /// (defaults to `true`).
    #[serde(default = "default_true")]
    pub set_upstream_if_missing: bool,
    /// Optional branch guard checked under the Exclusive Mutation Lane lock before pushing
    /// (prevents a partial `commit_and_push` retry from publishing an unrelated branch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_branch: Option<String>,
    /// Optional commit OID guard checked under the Exclusive Mutation Lane lock before pushing
    /// (verifies `HEAD` still points to the expected commit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_commit: Option<String>,
}

fn default_true() -> bool {
    true
}

/// Outcome returned by [`push_unpushed`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PushUnpushedResult {
    pub project_id: String,
    pub remote: String,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    pub up_to_date: bool,
    pub pushed_commits: u32,
    pub push_result: PushResult,
}

/// Request payload for [`commit_and_push`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CommitAndPushRequest {
    pub project_id: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_prefix: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    #[serde(default = "default_true")]
    pub set_upstream_if_missing: bool,
    /// Optional override for automatic Git LFS unlock after commit & push succeeds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_unlock_lfs: Option<bool>,
}

/// Combined outcome returned by [`commit_and_push`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CommitAndPushResult {
    pub commit: CommitResult,
    pub push: PushUnpushedResult,
}

/// Request payload for guarded batch safe revert ([`revert_local_changes`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RevertLocalChangesRequest {
    pub project_id: String,
    /// Explicit repository-relative paths to revert (tracked) or delete (untracked).
    pub paths: Vec<String>,
    /// Explicit confirmation guard — MUST be `true` or the operation is refused.
    pub confirmed: bool,
    /// Allows explicitly overriding the `EngineAdapter::is_editor_running` guard when `true`.
    #[serde(default)]
    pub allow_while_editor_running: bool,
    /// Optional override for automatic Git LFS unlock on reverted tracked paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_unlock_lfs: Option<bool>,
}

/// Outcome returned by [`revert_local_changes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RevertLocalChangesResult {
    pub project_id: String,
    pub reverted_tracked_paths: Vec<String>,
    pub deleted_untracked_paths: Vec<String>,
    #[serde(default)]
    pub unlocked_lfs_paths: Vec<String>,
    #[serde(default)]
    pub lfs_unlock_warnings: Vec<AppError>,
}

// ---------------------------------------------------------------------------
// Workflow execution context (injectable for deterministic testing)
// ---------------------------------------------------------------------------

/// Runtime dependencies passed into Commit/Push/Changes/Revert workflow operations.
#[derive(Clone)]
pub struct WorkflowContext {
    pub handle: ProjectHandle,
    pub project: ProjectContext,
    pub adapter_registry: Arc<AdapterRegistry>,
    pub shell_launcher: Arc<dyn ShellLauncher>,
    /// Optional override for the `gitquay` binary path when launching `merge-proxy` (used in tests).
    pub merge_proxy_executable: Option<PathBuf>,
}

impl WorkflowContext {
    /// Constructs a production [`WorkflowContext`] backed by [`SystemShellLauncher`].
    pub fn new(
        handle: ProjectHandle,
        project: ProjectContext,
        adapter_registry: Arc<AdapterRegistry>,
    ) -> Self {
        Self {
            handle,
            project,
            adapter_registry,
            shell_launcher: Arc::new(SystemShellLauncher),
            merge_proxy_executable: None,
        }
    }

    /// Replaces the [`ShellLauncher`] implementation (for deterministic testing).
    pub fn with_shell_launcher(mut self, shell_launcher: Arc<dyn ShellLauncher>) -> Self {
        self.shell_launcher = shell_launcher;
        self
    }

    /// Overrides the executable used when invoking `gitquay merge-proxy` (for deterministic testing).
    pub fn with_merge_proxy_executable(mut self, exe: impl Into<PathBuf>) -> Self {
        self.merge_proxy_executable = Some(exe.into());
        self
    }

    /// Resolves the [`EngineAdapter`] bound to this project.
    pub fn adapter(&self) -> Arc<dyn EngineAdapter> {
        self.adapter_registry
            .resolve_for_project(Some(&self.project.adapter_id), self.handle.repo_path())
    }
}

// ---------------------------------------------------------------------------
// Pure helpers: path validation, categorization, local ignore, commit prefix
// ---------------------------------------------------------------------------

/// Validates and normalizes a repository-relative file path.
///
/// Rejects empty paths, NUL/newline characters, absolute or Windows drive-qualified paths,
/// parent traversal (`..`), and `.git` internal metadata paths.
pub fn validate_repo_relative_path(raw: &str, stage: &str) -> Result<String, AppError> {
    if raw.is_empty() {
        return Err(AppError::invalid_input(
            stage,
            "File path must not be empty.",
        ));
    }
    if raw.contains('\0') || raw.contains('\n') || raw.contains('\r') {
        return Err(AppError::invalid_input(
            stage,
            "File path must not contain NUL bytes or newline characters.",
        ));
    }

    let slashes = raw.replace('\\', "/");
    if slashes.starts_with('/') {
        return Err(AppError::invalid_input(
            stage,
            format!("Path '{raw}' must be repository-relative, not absolute."),
        ));
    }
    let bytes = slashes.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(AppError::invalid_input(
            stage,
            format!("Path '{raw}' must be repository-relative, not drive-qualified."),
        ));
    }

    let mut segments = Vec::new();
    for seg in slashes.split('/') {
        match seg {
            "" | "." => continue,
            ".." => {
                return Err(AppError::invalid_input(
                    stage,
                    format!("Path '{raw}' must not contain '..' parent traversal."),
                ));
            }
            other => segments.push(other),
        }
    }

    if segments.is_empty() {
        return Err(AppError::invalid_input(
            stage,
            format!("Path '{raw}' normalizes to an empty path."),
        ));
    }

    if segments[0].eq_ignore_ascii_case(".git") {
        return Err(AppError::invalid_input(
            stage,
            format!("Path '{raw}' targets internal Git metadata and is not permitted."),
        ));
    }

    Ok(segments.join("/"))
}

/// Returns `true` if `rel_path` matches any normalized entry in `.git/gitquay/ignore`
/// (exact file match or directory prefix match).
pub fn is_path_locally_ignored(rel_path: &str, ignore_entries: &[String]) -> bool {
    let norm = rel_path.replace('\\', "/");
    let norm = norm.trim_start_matches("./");
    ignore_entries.iter().any(|entry| {
        let entry = entry.trim_end_matches('/');
        norm == entry
            || norm
                .strip_prefix(entry)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// Returns `true` if a status entry matches `.git/gitquay/ignore` on either its current
/// path or its rename/copy source path (`orig_path`), so renaming a file out of a locally
/// ignored path cannot silently bypass Local Ignore.
pub fn is_entry_locally_ignored(entry: &StatusEntry, ignore_entries: &[String]) -> bool {
    is_path_locally_ignored(&entry.path, ignore_entries)
        || entry
            .orig_path
            .as_deref()
            .is_some_and(|orig| is_path_locally_ignored(orig, ignore_entries))
}

/// Classifies a working-tree path into `Content`, `Source`, `Other`, or `LocalIgnore`.
pub fn categorize_change_path(rel_path: &str, is_locally_ignored: bool) -> ChangeCategory {
    if is_locally_ignored {
        return ChangeCategory::LocalIgnore;
    }

    let norm = rel_path.replace('\\', "/");
    let segments: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();

    // Parent directory segments take priority over extension (e.g., `Content/...` vs `Source/...`).
    if segments.len() > 1 {
        let dir_segments = &segments[..segments.len() - 1];
        if dir_segments
            .iter()
            .any(|seg| seg.eq_ignore_ascii_case("content"))
        {
            return ChangeCategory::Content;
        }
        if dir_segments
            .iter()
            .any(|seg| seg.eq_ignore_ascii_case("source") || seg.eq_ignore_ascii_case("src"))
        {
            return ChangeCategory::Source;
        }
    }

    if let Some(ext) = Path::new(&norm).extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if CONTENT_EXTENSIONS.contains(&lower.as_str()) {
            return ChangeCategory::Content;
        }
        if SOURCE_EXTENSIONS.contains(&lower.as_str()) {
            return ChangeCategory::Source;
        }
    }

    ChangeCategory::Other
}

/// Extracts an uppercase tracker task key (such as `PROJ-123` or `GQ-42`) from a branch name.
///
/// Requires an uppercase project prefix of 2..=16 alphanumeric characters followed by `-<digits>`
/// surrounded by non-alphanumeric boundaries so common branch tokens like `v1-2` or `utf-8`
/// are not falsely matched.
pub fn derive_task_key_from_branch(branch: &str) -> Option<String> {
    static TASK_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|[^A-Za-z0-9])([A-Z][A-Z0-9]{1,15}-[0-9]+)(?:$|[^A-Za-z0-9])")
            .expect("task key regex must compile")
    });

    TASK_KEY_RE
        .captures(branch)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_string())
}

/// Formats the default commit message prefix for a task key (e.g., `"PROJ-123 #comment "`).
pub fn format_default_commit_prefix(task_key: &str) -> String {
    format!("{} #comment ", task_key.trim())
}

/// Derives an optional commit prefix from an explicit `task_key` or the current `branch` name.
pub fn derive_commit_prefix(
    branch: Option<&str>,
    explicit_task_key: Option<&str>,
) -> Option<String> {
    if let Some(key) = explicit_task_key.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(format_default_commit_prefix(key));
    }
    branch
        .and_then(derive_task_key_from_branch)
        .map(|key| format_default_commit_prefix(&key))
}

/// Applies an optional commit message prefix while preventing duplicate prefixes.
///
/// Returns `(final_message, applied_prefix)` where `applied_prefix` is `Some(...)` only when
/// a prefix was actually prepended.
pub fn apply_commit_prefix(message: &str, prefix: Option<&str>) -> (String, Option<String>) {
    let Some(raw_prefix) = prefix else {
        return (message.to_string(), None);
    };
    let trimmed_prefix = raw_prefix.trim();
    if trimmed_prefix.is_empty() {
        return (message.to_string(), None);
    }

    let trimmed_msg = message.trim_start();
    if has_existing_prefix(trimmed_msg, trimmed_prefix) {
        return (message.to_string(), None);
    }

    let normalized_prefix = if raw_prefix.ends_with(char::is_whitespace) {
        raw_prefix.to_string()
    } else {
        format!("{raw_prefix} ")
    };

    (
        format!("{normalized_prefix}{trimmed_msg}"),
        Some(normalized_prefix),
    )
}

fn has_existing_prefix(trimmed_msg: &str, trimmed_prefix: &str) -> bool {
    let msg_lower = trimmed_msg.to_ascii_lowercase();
    let prefix_lower = trimmed_prefix.to_ascii_lowercase();

    // 1. Direct case-insensitive prefix match (e.g. `PROJ-123 #comment ...` or `Fixes #42 ...`).
    if let Some(rest) = msg_lower.strip_prefix(&prefix_lower) {
        if rest.is_empty()
            || rest
                .chars()
                .next()
                .is_some_and(|c| !c.is_ascii_alphanumeric())
        {
            return true;
        }
    }

    // 2. Leading task key match (e.g. `PROJ-123: ...`, `[PROJ-123] ...`, `PROJ-123 ...`)
    //    when the prefix itself begins with a task key token.
    if let Some(leading_key) = trimmed_prefix
        .split_whitespace()
        .next()
        .and_then(derive_task_key_from_branch)
    {
        let key_lower = leading_key.to_ascii_lowercase();
        let unbracketed = msg_lower.strip_prefix('[').unwrap_or(&msg_lower);
        if let Some(rest) = unbracketed.strip_prefix(&key_lower) {
            if rest.is_empty()
                || rest.starts_with([
                    ' ', '\t', ':', '-', '#', ']', ')', '/', '\n', '\r',
                ])
            {
                return true;
            }
        }
    }

    false
}

// ---------------------------------------------------------------------------
// 1. Local Changes Listing & Diffs (Background Read-Only Lane)
// ---------------------------------------------------------------------------

/// Lists all current working-tree changes, categorizes each path (`Content`, `Source`, `Other`,
/// `LocalIgnore` backed by `.git/gitquay/ignore`), and computes the suggested commit prefix.
pub async fn list_local_changes(ctx: &WorkflowContext) -> Result<LocalChangesResponse, AppError> {
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let project_id = ctx.handle.project_id().to_string();
    ctx.handle
        .run_background(BackgroundOperation::Status, move |cancel| async move {
            let auto_prefix_enabled =
                load_repo_state(&git_dir)?.preferences.auto_prefix_commit_message;
            let status = git.status(&repo_path, Some(cancel)).await?;
            let local_ignore_paths = load_local_ignore(&git_dir)?;

            let mut items = Vec::with_capacity(status.entries.len());
            let mut has_unmerged = false;
            let mut staged_count: u32 = 0;
            let mut unstaged_count: u32 = 0;
            let mut untracked_count: u32 = 0;
            let mut locally_ignored_count: u32 = 0;

            for entry in status.entries {
                if entry.kind == StatusKind::Ignored {
                    continue;
                }

                let is_untracked = entry.kind == StatusKind::Untracked;
                let is_unmerged = entry.kind == StatusKind::Unmerged;
                let staged = !is_untracked && !is_unmerged && entry.index_status != '.';
                let unstaged = is_untracked || is_unmerged || entry.worktree_status != '.';
                let is_locally_ignored = is_entry_locally_ignored(&entry, &local_ignore_paths);
                let category = categorize_change_path(&entry.path, is_locally_ignored);
                let is_binary_asset = is_unreal_binary_asset(Path::new(&entry.path));
                let default_selected = !is_locally_ignored && !is_unmerged;

                if is_unmerged {
                    has_unmerged = true;
                }
                if staged {
                    staged_count = staged_count.saturating_add(1);
                }
                if unstaged {
                    unstaged_count = unstaged_count.saturating_add(1);
                }
                if is_untracked {
                    untracked_count = untracked_count.saturating_add(1);
                }
                if is_locally_ignored {
                    locally_ignored_count = locally_ignored_count.saturating_add(1);
                }

                items.push(LocalChangeItem {
                    path: entry.path,
                    orig_path: entry.orig_path,
                    kind: entry.kind,
                    xy: entry.xy,
                    index_status: entry.index_status,
                    worktree_status: entry.worktree_status,
                    staged,
                    unstaged,
                    is_untracked,
                    is_unmerged,
                    is_binary_asset,
                    category,
                    is_locally_ignored,
                    default_selected,
                    score: entry.score,
                });
            }

            let suggested_commit_prefix = derive_commit_prefix(status.branch.head.as_deref(), None);
            let total_count = u32::try_from(items.len()).unwrap_or(u32::MAX);

            Ok(LocalChangesResponse {
                project_id,
                branch: status.branch,
                suggested_commit_prefix,
                auto_prefix_enabled,
                items,
                local_ignore_paths,
                has_unmerged,
                total_count,
                staged_count,
                unstaged_count,
                untracked_count,
                locally_ignored_count,
            })
        })
        .await
}

/// Retrieves an inline unified text diff preview for a single working-tree file, along with
/// the adapter-resolved [`DiffMergeTool`] metadata.
pub async fn get_file_diff(
    ctx: &WorkflowContext,
    request: &FileDiffRequest,
) -> Result<FileDiffResponse, AppError> {
    let norm_path = validate_repo_relative_path(&request.path, "diff.inline.validate")?;
    let scope = request.scope;
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();

    ctx.handle
        .run_background(BackgroundOperation::DiffPreview, move |cancel| async move {
            ensure_path_within_repo(&repo_path, &norm_path, "diff.inline.resolve_path")?;
            let diff_tool = adapter.resolve_diff_merge_tool(&project_ctx, Path::new(&norm_path));

            // Avoid full working-tree `git status` scans on every file selection in Changes:
            // check unborn HEAD via `rev-parse`, inspect staged rename/copy entries via
            // index-only `git diff --cached --name-status -z` honoring `status.renames` /
            // `status.renameLimit`, and check untracked status for this single path via
            // pathspec-scoped `git ls-files --others --exclude-standard`.
            let is_unborn = resolve_ref_optional(&git, &repo_path, "HEAD", Some(cancel.clone()))
                .await?
                .is_none();
            let (staged_entry, status_renames) = if is_unborn {
                (None, None)
            } else {
                inspect_staged_diff_entry_for_path(
                    &git,
                    &repo_path,
                    &norm_path,
                    Some(cancel.clone()),
                )
                .await?
            };
            let is_untracked = staged_entry.is_none()
                && is_path_untracked(&git, &repo_path, &norm_path, Some(cancel.clone())).await?;

            if is_untracked {
                return build_untracked_file_diff(&repo_path, &norm_path, scope, diff_tool);
            }

            if diff_tool.kind == DiffMergeToolKind::UnrealAsset {
                return Ok(FileDiffResponse {
                    path: norm_path,
                    scope,
                    patch: String::new(),
                    is_binary: true,
                    is_untracked: false,
                    truncated: false,
                    diff_tool,
                });
            }

            let mut cmd = GitCommand::new("diff")
                .cwd(&repo_path)
                .env("GIT_OPTIONAL_LOCKS", "0")
                .literal_pathspecs()
                .args(["--no-ext-diff", "--no-textconv", "-U3"])
                .stage("diff.inline")
                .cancel_token(cancel);
            if let Some(ref renames_cfg) = status_renames {
                cmd = cmd.config("diff.renames", renames_cfg);
            }

            match scope {
                FileDiffScope::Staged => {
                    cmd = cmd.arg("--cached");
                }
                FileDiffScope::Unstaged => {}
                FileDiffScope::Head => {
                    if is_unborn {
                        // On an unborn branch, compare against the empty tree (staged) when staged,
                        // or show index diff.
                        cmd = cmd.arg("--cached");
                    } else {
                        cmd = cmd.arg("HEAD");
                    }
                }
            }

            cmd = cmd.arg("--").arg(&norm_path);
            if let Some(orig) = staged_entry.as_ref().and_then(|e| e.old_path.as_deref()) {
                cmd = cmd.arg(orig);
            }

            let output = git.run(cmd).await?;
            let raw_patch = output.stdout_str();
            let is_binary = detect_binary_diff_patch(&raw_patch);
            let (patch, truncated) = if is_binary {
                (String::new(), false)
            } else {
                truncate_utf8_bytes(&raw_patch, MAX_INLINE_DIFF_BYTES)
            };

            Ok(FileDiffResponse {
                path: norm_path,
                scope,
                patch,
                is_binary,
                is_untracked: false,
                truncated,
                diff_tool,
            })
        })
        .await
}

/// Reads `status.renames` and `status.renameLimit` from Git config (if configured) so
/// index-only `git diff --cached --name-status` matches `git status` rename/copy detection
/// identically (including `status.renames=copies` overriding `diff.renames`).
async fn read_status_rename_config(
    git: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<(Option<String>, Option<String>), AppError> {
    let output = match git
        .run(
            GitCommand::new("config")
                .cwd(repo_path)
                .args(["--get-regexp", "--null", r"^status\.(renames|renamelimit)$"])
                .stage("diff.inline.rename_config")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(out) => out,
        Err(err) if err.technical.exit_code == Some(1) => return Ok((None, None)),
        Err(err) => return Err(err),
    };

    let mut renames = None;
    let mut rename_limit = None;
    for record in output.stdout.split(|&b| b == 0) {
        if record.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(record);
        let (key, value) = match text.split_once('\n') {
            Some((k, v)) => (k.trim(), v.trim().to_string()),
            None => (text.trim(), "true".to_string()),
        };
        if key.eq_ignore_ascii_case("status.renames") && !value.is_empty() {
            renames = Some(value);
        } else if key.eq_ignore_ascii_case("status.renamelimit") && !value.is_empty() {
            rename_limit = Some(value);
        }
    }

    Ok((renames, rename_limit))
}

/// Inspects index-to-HEAD entries via `git diff --cached --name-status -z` (with
/// `GIT_OPTIONAL_LOCKS=0`, zero working-tree scan, and `status.renames` / `status.renameLimit`
/// forwarded as per-invocation `-c` overrides) and returns the first entry touching `norm_path`
/// as either destination (`path`) or rename/copy source (`old_path`), along with any explicit
/// `status.renames` value.
async fn inspect_staged_diff_entry_for_path(
    git: &GitRunner,
    repo_path: &Path,
    norm_path: &str,
    cancel: Option<CancellationToken>,
) -> Result<(Option<DiffEntry>, Option<String>), AppError> {
    let (status_renames, status_rename_limit) =
        read_status_rename_config(git, repo_path, cancel.clone()).await?;
    let mut cmd = GitCommand::new("diff")
        .cwd(repo_path)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["--cached", "--name-status", "-z"])
        .stage("diff.inline.staged_status")
        .maybe_cancel_token(cancel);
    if let Some(ref val) = status_renames {
        cmd = cmd.config("diff.renames", val);
    }
    if let Some(ref limit) = status_rename_limit {
        cmd = cmd.config("diff.renameLimit", limit);
    }
    let output = git.run(cmd).await?;
    let entries = parse_diff_name_status_z(&output.stdout)?;
    let entry = entries
        .into_iter()
        .find(|e| e.path == norm_path || e.old_path.as_deref() == Some(norm_path));
    Ok((entry, status_renames))
}

/// Checks whether a single repository-relative path is untracked using pathspec-scoped
/// `git --literal-pathspecs ls-files --others --exclude-standard -z -- <path>` (with
/// `GIT_OPTIONAL_LOCKS=0`), avoiding a full working-tree `git status` scan.
async fn is_path_untracked(
    git: &GitRunner,
    repo_path: &Path,
    norm_path: &str,
    cancel: Option<CancellationToken>,
) -> Result<bool, AppError> {
    let output = git
        .run(
            GitCommand::new("ls-files")
                .cwd(repo_path)
                .env("GIT_OPTIONAL_LOCKS", "0")
                .literal_pathspecs()
                .args(["--others", "--exclude-standard", "-z", "--", norm_path])
                .stage("diff.inline.untracked")
                .maybe_cancel_token(cancel),
        )
        .await?;
    Ok(output
        .stdout
        .split(|&b| b == 0)
        .any(|entry| entry == norm_path.as_bytes()))
}

fn build_untracked_file_diff(
    repo_path: &Path,
    norm_path: &str,
    scope: FileDiffScope,
    diff_tool: DiffMergeTool,
) -> Result<FileDiffResponse, AppError> {
    if scope == FileDiffScope::Staged {
        return Ok(FileDiffResponse {
            path: norm_path.to_string(),
            scope,
            patch: String::new(),
            is_binary: diff_tool.kind != DiffMergeToolKind::Text,
            is_untracked: true,
            truncated: false,
            diff_tool,
        });
    }

    if diff_tool.kind != DiffMergeToolKind::Text {
        return Ok(FileDiffResponse {
            path: norm_path.to_string(),
            scope,
            patch: String::new(),
            is_binary: true,
            is_untracked: true,
            truncated: false,
            diff_tool,
        });
    }

    let abs_path = ensure_path_within_repo(repo_path, norm_path, "diff.inline.untracked")?;
    let meta = fs::symlink_metadata(&abs_path).map_err(|err| {
        AppError::io(
            "diff.inline.untracked",
            format!("Failed to inspect untracked path '{norm_path}': {err}"),
            Some(abs_path.display().to_string()),
        )
    })?;

    // Never follow symlinks on the final path component: render the symlink target itself
    // (matching Git's `120000` symlink diff) so files outside the repository cannot be read.
    if meta.file_type().is_symlink() {
        let target = fs::read_link(&abs_path).map_err(|err| {
            AppError::io(
                "diff.inline.untracked",
                format!("Failed to read symlink target for '{norm_path}': {err}"),
                Some(abs_path.display().to_string()),
            )
        })?;
        let target_str = target.to_string_lossy();
        let patch = format!(
            "diff --git a/{norm_path} b/{norm_path}\nnew file mode 120000\n--- /dev/null\n+++ b/{norm_path}\n@@ -0,0 +1 @@\n+{target_str}\n"
        );
        let (patch, truncated) = truncate_utf8_bytes(&patch, MAX_INLINE_DIFF_BYTES);
        return Ok(FileDiffResponse {
            path: norm_path.to_string(),
            scope,
            patch,
            is_binary: false,
            is_untracked: true,
            truncated,
            diff_tool,
        });
    }

    if !meta.file_type().is_file() {
        return Err(AppError::invalid_input(
            "diff.inline.untracked",
            format!("Untracked path '{norm_path}' is not a regular file."),
        ));
    }

    // Bounded read: sniff the first `BINARY_SNIFF_BYTES` (8 KiB) first so huge binary files
    // never read past 8 KiB, then bound text reads to `MAX_INLINE_DIFF_BYTES + 1` so oversized
    // untracked files can never exhaust memory.
    let file = fs::File::open(&abs_path).map_err(|err| {
        AppError::io(
            "diff.inline.untracked",
            format!("Failed to open untracked file '{norm_path}': {err}"),
            Some(abs_path.display().to_string()),
        )
    })?;
    let initial_cap = usize::try_from(meta.len())
        .unwrap_or(BINARY_SNIFF_BYTES)
        .min(BINARY_SNIFF_BYTES);
    let mut raw = Vec::with_capacity(initial_cap);
    (&file)
        .take(BINARY_SNIFF_BYTES as u64)
        .read_to_end(&mut raw)
        .map_err(|err| {
            AppError::io(
                "diff.inline.untracked",
                format!("Failed to read untracked file '{norm_path}': {err}"),
                Some(abs_path.display().to_string()),
            )
        })?;

    if raw.contains(&0) {
        return Ok(FileDiffResponse {
            path: norm_path.to_string(),
            scope,
            patch: String::new(),
            is_binary: true,
            is_untracked: true,
            truncated: false,
            diff_tool,
        });
    }

    let remaining_budget = (MAX_INLINE_DIFF_BYTES + 1).saturating_sub(raw.len());
    if remaining_budget > 0 {
        file.take(remaining_budget as u64)
            .read_to_end(&mut raw)
            .map_err(|err| {
                AppError::io(
                    "diff.inline.untracked",
                    format!("Failed to read untracked file '{norm_path}': {err}"),
                    Some(abs_path.display().to_string()),
                )
            })?;
    }

    let read_truncated = raw.len() > MAX_INLINE_DIFF_BYTES;
    if read_truncated {
        raw.truncate(MAX_INLINE_DIFF_BYTES);
        trim_trailing_incomplete_utf8(&mut raw);
    }

    let text = String::from_utf8_lossy(&raw);
    let mut patch = format!(
        "diff --git a/{norm_path} b/{norm_path}\nnew file\n--- /dev/null\n+++ b/{norm_path}\n"
    );
    let lines: Vec<&str> = text.lines().collect();
    if !lines.is_empty() {
        patch.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
        for line in lines {
            patch.push('+');
            patch.push_str(line);
            patch.push('\n');
            if patch.len() > MAX_INLINE_DIFF_BYTES {
                break;
            }
        }
    }

    let (patch, patch_truncated) = truncate_utf8_bytes(&patch, MAX_INLINE_DIFF_BYTES);
    Ok(FileDiffResponse {
        path: norm_path.to_string(),
        scope,
        patch,
        is_binary: false,
        is_untracked: true,
        truncated: read_truncated || patch_truncated,
        diff_tool,
    })
}

fn trim_trailing_incomplete_utf8(bytes: &mut Vec<u8>) {
    // At most 3 trailing bytes can form an incomplete multi-byte UTF-8 sequence.
    let inspect_from = bytes.len().saturating_sub(4);
    if let Err(err) = std::str::from_utf8(&bytes[inspect_from..]) {
        if err.error_len().is_none() {
            bytes.truncate(inspect_from + err.valid_up_to());
        }
    }
}

pub(crate) fn detect_binary_diff_patch(patch: &str) -> bool {
    patch.lines().any(|line| {
        (line.starts_with("Binary files ") && line.ends_with(" differ")) || line == "GIT binary patch"
    })
}

pub(crate) fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    (input[..end].to_string(), true)
}

/// Launches an external or engine-native diff for a repository file, delegating tool resolution
/// and live editor diffing to the project's [`EngineAdapter`].
pub async fn launch_file_diff(
    ctx: &WorkflowContext,
    request: &LaunchFileDiffRequest,
) -> Result<LaunchFileDiffResult, AppError> {
    let norm_path = validate_repo_relative_path(&request.path, "diff.launch.validate")?;
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let adapter = ctx.adapter();
    let adapter_registry = Arc::clone(&ctx.adapter_registry);
    let shell_launcher = Arc::clone(&ctx.shell_launcher);
    let project_ctx = ctx.project.clone();
    let project_id = ctx.handle.project_id().to_string();
    let merge_proxy_override = ctx.merge_proxy_executable.clone();

    ctx.handle
        .run_background(BackgroundOperation::DiffPreview, move |cancel| async move {
            let diff_tool = adapter.resolve_diff_merge_tool(&project_ctx, Path::new(&norm_path));
            let abs_local =
                ensure_path_within_repo(&repo_path, &norm_path, "diff.launch.resolve_path")?;

            let local_exists = match fs::symlink_metadata(&abs_local) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(AppError::invalid_input(
                        "diff.launch.symlink_unsupported",
                        format!("Cannot launch external diff for symlink '{norm_path}'."),
                    ));
                }
                Ok(meta) => meta.file_type().is_file(),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
                Err(err) => {
                    return Err(AppError::io(
                        "diff.launch.resolve_path",
                        format!("Failed to inspect working-tree file '{norm_path}': {err}"),
                        Some(abs_local.display().to_string()),
                    ));
                }
            };

            // Resolve rename/copy source path in HEAD via index-only `git diff --cached` (zero
            // working-tree scan) so renamed files compare against their previous revision.
            let head_exists =
                resolve_ref_optional(&git, &repo_path, "HEAD", Some(cancel.clone()))
                    .await?
                    .is_some();
            let staged_rename_orig = if head_exists {
                inspect_staged_diff_entry_for_path(
                    &git,
                    &repo_path,
                    &norm_path,
                    Some(cancel.clone()),
                )
                .await?
                .0
                .filter(|e| {
                    matches!(e.status, DiffStatus::Renamed | DiffStatus::Copied)
                        && e.path == norm_path
                })
                .and_then(|e| e.old_path)
            } else {
                None
            };
            let head_lookup_path = staged_rename_orig.as_deref().unwrap_or(&norm_path);

            // Materialize HEAD revision through configured Git filters (including Git LFS smudge)
            // so engine asset diffs receive real package contents rather than raw LFS pointers.
            let head_bytes =
                materialize_head_blob(&git, &repo_path, head_lookup_path, Some(cancel)).await?;

            prune_stale_diff_temps(&git_dir);

            match diff_tool.kind {
                DiffMergeToolKind::UnrealAsset => {
                    let Some(old_bytes) = head_bytes else {
                        return Err(AppError::invalid_input(
                            "diff.launch.unreal_no_base",
                            format!(
                                "Cannot diff Unreal asset '{norm_path}' because it has no previous revision in HEAD."
                            ),
                        ));
                    };
                    if is_git_lfs_pointer(&old_bytes) {
                        return Err(AppError::new(
                            ErrorCategory::Platform,
                            "diff.launch.lfs_unavailable",
                            "Git LFS Asset Content Unavailable",
                            format!(
                                "The HEAD revision of '{norm_path}' is an unsmudged Git LFS pointer. Ensure Git LFS is installed, configured, and the LFS object is available locally before diffing."
                            ),
                            TechnicalDetails::new().with_file_path(&norm_path),
                            vec![
                                RecoveryAction::Retry,
                                RecoveryAction::OpenSettings {
                                    section: Some("git".to_string()),
                                },
                            ],
                            true,
                        ));
                    }
                    if !local_exists {
                        return Err(AppError::invalid_input(
                            "diff.launch.unreal_deleted",
                            format!(
                                "Cannot diff Unreal asset '{norm_path}' because the working-tree file has been deleted."
                            ),
                        ));
                    }

                    let old_file = write_diff_temp_file(&git_dir, &norm_path, "HEAD", &old_bytes)?;

                    // 1. Prefer live Unreal Editor diff when GitQuayEditorPlugin is connected.
                    if let Some(unreal) = adapter_registry.unreal_adapter() {
                        if unreal.plugin_connection_status(&project_ctx).connected {
                            let params = DiffAssetsParams {
                                old_file_path: old_file.display().to_string(),
                                new_file_path: abs_local.display().to_string(),
                                package_path: derive_ue_package_path(&norm_path),
                                old_revision: Some("HEAD".to_string()),
                                new_revision: Some("Working Tree".to_string()),
                            };
                            let res = unreal.diff_assets_in_editor(&project_ctx, params).await?;
                            if res.opened {
                                return Ok(LaunchFileDiffResult {
                                    project_id,
                                    path: norm_path,
                                    method: LaunchDiffMethod::LiveUnrealEditorPlugin,
                                    diff_tool,
                                    pid: None,
                                });
                            }
                            if !res.unsupported {
                                return Err(AppError::platform(
                                    "diff.launch.unreal_plugin",
                                    res.error.unwrap_or_else(|| {
                                        format!(
                                            "Connected Unreal Editor declined to open diff for '{norm_path}'."
                                        )
                                    }),
                                ));
                            }
                            // Unsupported live transport (e.g. legacy UDP 50505) falls back to merge-proxy.
                        }
                    }

                    // 2. Fallback to headless `gitquay merge-proxy --mode diff`.
                    let editor_exe = diff_tool.editor_exe.as_deref().ok_or_else(|| {
                        AppError::new(
                            ErrorCategory::Platform,
                            "diff.launch.unreal_engine",
                            "Unreal Engine Editor Not Configured",
                            diff_tool.warning.clone().unwrap_or_else(|| {
                                "Could not locate Unreal Editor executable for asset diff. Configure the engine path in Settings."
                                    .to_string()
                            }),
                            TechnicalDetails::new().with_file_path(&norm_path),
                            vec![RecoveryAction::OpenSettings {
                                section: Some("engine".to_string()),
                            }],
                            true,
                        )
                    })?;
                    let project_file = diff_tool.project_file.as_deref().ok_or_else(|| {
                        AppError::invalid_input(
                            "diff.launch.unreal_uproject",
                            "No .uproject file was resolved for this Unreal project.",
                        )
                    })?;

                    let proxy_exe = match merge_proxy_override {
                        Some(p) => p,
                        None => std::env::current_exe().map_err(|err| {
                            AppError::platform(
                                "diff.launch.merge_proxy",
                                format!("Failed to locate GitQuay executable for merge-proxy: {err}"),
                            )
                        })?,
                    };

                    let args = vec![
                        OsString::from("merge-proxy"),
                        OsString::from("--mode"),
                        OsString::from("diff"),
                        OsString::from("--editor"),
                        OsString::from(editor_exe),
                        OsString::from("--project"),
                        OsString::from(project_file),
                        OsString::from("--remote"),
                        old_file.as_os_str().to_os_string(),
                        OsString::from("--local"),
                        abs_local.as_os_str().to_os_string(),
                    ];
                    let env = adapter.script_env(&project_ctx);
                    let pid = shell_launcher.launch_detached(
                        &proxy_exe,
                        &args,
                        Some(&repo_path),
                        &env,
                    )?;

                    Ok(LaunchFileDiffResult {
                        project_id,
                        path: norm_path,
                        method: LaunchDiffMethod::UnrealMergeProxy,
                        diff_tool,
                        pid: Some(pid),
                    })
                }
                DiffMergeToolKind::Text => {
                    let diff_cmd = diff_tool.diff_command.as_deref().ok_or_else(|| {
                        AppError::new(
                            ErrorCategory::InvalidInput,
                            "diff.launch.no_tool",
                            "No External Diff Tool Configured",
                            "Configure an external diff tool in Settings to launch external text diffs, or use the built-in inline diff preview.",
                            TechnicalDetails::new().with_file_path(&norm_path),
                            vec![RecoveryAction::OpenSettings {
                                section: Some("tools".to_string()),
                            }],
                            true,
                        )
                    })?;

                    let old_file = write_diff_temp_file(
                        &git_dir,
                        &norm_path,
                        "HEAD",
                        head_bytes.as_deref().unwrap_or(&[]),
                    )?;
                    let new_file = if local_exists {
                        abs_local
                    } else {
                        write_diff_temp_file(&git_dir, &norm_path, "DELETED", &[])?
                    };

                    let (program, args) = build_external_diff_invocation(
                        diff_cmd,
                        &old_file,
                        &new_file,
                        "diff.launch.external",
                    )?;
                    let env = adapter.script_env(&project_ctx);
                    let pid =
                        shell_launcher.launch_detached(&program, &args, Some(&repo_path), &env)?;

                    Ok(LaunchFileDiffResult {
                        project_id,
                        path: norm_path,
                        method: LaunchDiffMethod::ExternalDiffTool,
                        diff_tool,
                        pid: Some(pid),
                    })
                }
            }
        })
        .await
}

/// Materializes the `HEAD` revision of `norm_path` through configured Git smudge filters
/// (`git cat-file --filters HEAD:<path>`, supporting Git LFS and custom filters).
///
/// Returns `Ok(None)` only when `HEAD:<norm_path>` does not exist in `HEAD`; filter failures
/// for an existing `HEAD` object are surfaced as structured [`AppError`] values.
async fn materialize_head_blob(
    git: &GitRunner,
    repo_path: &Path,
    norm_path: &str,
    cancel: Option<CancellationToken>,
) -> Result<Option<Vec<u8>>, AppError> {
    let spec = format!("HEAD:{norm_path}");
    match git
        .run(
            GitCommand::new("cat-file")
                .cwd(repo_path)
                .args(["-e", &spec])
                .stage("diff.launch.check_head")
                .maybe_cancel_token(cancel.clone()),
        )
        .await
    {
        Ok(_) => {}
        Err(err) if err.category == ErrorCategory::GitCommandFailed => return Ok(None),
        Err(err) => return Err(err),
    }

    let output = git
        .run(
            GitCommand::new("cat-file")
                .cwd(repo_path)
                .args(["--filters", &spec])
                .stage("diff.launch.materialize_head")
                .maybe_cancel_token(cancel),
        )
        .await
        .map_err(|err| {
            if err.category == ErrorCategory::Cancelled {
                return err;
            }
            AppError::new(
                err.category,
                "diff.launch.materialize_head",
                "Failed to Materialize File Revision",
                format!(
                    "Could not materialize HEAD revision of '{norm_path}' through Git filters (for example, Git LFS may be missing or the LFS object may not be downloaded)."
                ),
                (*err.technical).with_file_path(norm_path),
                vec![
                    RecoveryAction::Retry,
                    RecoveryAction::OpenSettings {
                        section: Some("git".to_string()),
                    },
                    RecoveryAction::CopyDiagnosticBundle,
                ],
                true,
            )
        })?;

    Ok(Some(output.stdout))
}

/// Detects an unsmudged Git LFS v1 pointer payload so binary asset diff tools never receive
/// pointer metadata instead of real package bytes.
pub(crate) fn is_git_lfs_pointer(bytes: &[u8]) -> bool {
    if bytes.len() > 1024 {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut has_version = false;
    let mut has_oid = false;
    let mut has_size = false;
    for line in text.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed == "version https://git-lfs.github.com/spec/v1" {
            has_version = true;
        } else if trimmed.starts_with("oid sha256:") {
            has_oid = true;
        } else if trimmed.starts_with("size ") {
            has_size = true;
        }
    }
    has_version && has_oid && has_size
}

pub(crate) fn write_diff_temp_file(
    git_dir: &Path,
    norm_path: &str,
    tag: &str,
    bytes: &[u8],
) -> Result<PathBuf, AppError> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = DIFF_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let basename = Path::new(norm_path)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("file");
    let dir = gitquay_dir(git_dir)
        .join(DIFF_TEMP_SUBDIR)
        .join(format!("{ts}-{seq}-{tag}"));
    fs::create_dir_all(&dir).map_err(|err| {
        AppError::io(
            "diff.launch.temp_dir",
            format!("Failed to create temporary diff directory '{}': {err}", dir.display()),
            Some(dir.display().to_string()),
        )
    })?;
    let target = dir.join(basename);
    fs::write(&target, bytes).map_err(|err| {
        AppError::io(
            "diff.launch.temp_write",
            format!("Failed to write temporary diff file '{}': {err}", target.display()),
            Some(target.display().to_string()),
        )
    })?;
    Ok(target)
}

pub(crate) fn prune_stale_diff_temps(git_dir: &Path) {
    let root = gitquay_dir(git_dir).join(DIFF_TEMP_SUBDIR);
    let Ok(entries) = fs::read_dir(&root) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(meta) = entry.metadata() {
            if let Ok(modified) = meta.modified() {
                if now.duration_since(modified).unwrap_or_default() > DIFF_TEMP_TTL {
                    let _ = fs::remove_dir_all(&path);
                }
            }
        }
    }
}

/// Computes the forward-slash-normalized repository-relative prefix of the selected Unreal
/// project root (`""` when the `.uproject` sits at the repository root, `"GameA"` when it sits
/// at `<repo>/GameA/GameA.uproject`, or `None` if the project root lies outside the repository).
pub(crate) fn unreal_project_rel_prefix(repo_path: &Path, project_ctx: &ProjectContext) -> Option<String> {
    let project_dir = project_ctx
        .project_file
        .as_deref()
        .and_then(|p| p.parent())
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(&project_ctx.project_path);

    let rel = project_dir.strip_prefix(repo_path).ok().map(Path::to_path_buf).or_else(|| {
        let canon_repo = fs::canonicalize(repo_path).ok()?;
        let canon_proj = fs::canonicalize(project_dir).ok()?;
        canon_proj
            .strip_prefix(&canon_repo)
            .ok()
            .map(Path::to_path_buf)
    })?;

    let normalized = rel
        .to_string_lossy()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string();
    if normalized == "." {
        Some(String::new())
    } else {
        Some(normalized)
    }
}

/// Maps a repository-relative Unreal asset path to its `/Game/...` package path strictly scoped
/// to `project_rel_prefix` (`""` for repo-root projects, `"GameA"` for `<repo>/GameA/`).
///
/// Prevents cross-project collisions when a single Git repository hosts multiple `.uproject`
/// roots with identical relative `Content/...` paths.
pub(crate) fn derive_ue_package_path_for_project(
    norm_path: &str,
    project_rel_prefix: Option<&str>,
) -> Option<String> {
    let prefix = project_rel_prefix?;
    let clean = norm_path.replace('\\', "/");
    let clean = clean.strip_prefix("./").unwrap_or(&clean);
    let expected_prefix = if prefix.is_empty() {
        "content/".to_string()
    } else {
        format!("{}/content/", prefix.trim_matches('/').to_ascii_lowercase())
    };
    if !clean.to_ascii_lowercase().starts_with(&expected_prefix) {
        return None;
    }
    let after_content = clean.get(expected_prefix.len()..)?;
    let without_ext = after_content
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(after_content);
    if without_ext.is_empty() {
        return None;
    }
    Some(format!("/Game/{without_ext}"))
}

pub(crate) fn derive_ue_package_path(norm_path: &str) -> Option<String> {
    let lower = norm_path.to_ascii_lowercase();
    let content_idx = if lower.starts_with("content/") {
        Some(0)
    } else {
        lower.find("/content/").map(|i| i + 1)
    }?;
    let after_content = &norm_path[content_idx + "content/".len()..];
    let without_ext = after_content
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(after_content);
    if without_ext.is_empty() {
        return None;
    }
    Some(format!("/Game/{without_ext}"))
}

pub(crate) fn build_external_diff_invocation(
    raw_command: &str,
    old_file: &Path,
    new_file: &Path,
    stage: &str,
) -> Result<(PathBuf, Vec<OsString>), AppError> {
    let tokens = split_command_tokens(raw_command);
    if tokens.is_empty() {
        return Err(AppError::invalid_input(
            stage,
            "Configured external diff tool command is empty.",
        ));
    }

    let raw_program = &tokens[0];
    let program = resolve_executable_candidate(raw_program)
        .unwrap_or_else(|| PathBuf::from(raw_program.trim().trim_matches('"')));

    let old_str = old_file.display().to_string();
    let new_str = new_file.display().to_string();
    let mut substituted = false;
    let mut args = Vec::new();

    for token in tokens.iter().skip(1) {
        if token.contains("$REMOTE") || token.contains("$LOCAL") {
            substituted = true;
            let expanded = token
                .replace("$REMOTE", &old_str)
                .replace("$LOCAL", &new_str);
            args.push(OsString::from(expanded));
        } else {
            args.push(OsString::from(token));
        }
    }

    if !substituted {
        args.push(old_file.as_os_str().to_os_string());
        args.push(new_file.as_os_str().to_os_string());
    }

    Ok((program, args))
}

pub(crate) fn split_command_tokens(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;

    for ch in input.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => {
                quote = None;
            }
            (Some(_), c) => {
                current.push(c);
            }
            (None, '"' | '\'') => {
                quote = Some(ch);
            }
            (None, c) if c.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            (None, c) => {
                current.push(c);
            }
        }
    }

    if !current.is_empty() {
        tokens.push(current);
    }

    tokens
}

// ---------------------------------------------------------------------------
// 2. Local Ignore Management (`.git/gitquay/ignore`, never touches `.gitignore`)
// ---------------------------------------------------------------------------

/// Lists normalized repository-relative paths currently persisted in `.git/gitquay/ignore`.
pub async fn list_local_ignore(ctx: &WorkflowContext) -> Result<Vec<String>, AppError> {
    let git_dir = ctx.handle.git_dir().to_path_buf();
    ctx.handle
        .run_background(BackgroundOperation::Status, move |_cancel| async move {
            load_local_ignore(&git_dir)
        })
        .await
}

/// Adds repository-relative paths to `.git/gitquay/ignore` without modifying `.gitignore`.
pub async fn add_local_ignore(
    ctx: &WorkflowContext,
    request: &LocalIgnoreUpdateRequest,
) -> Result<Vec<String>, AppError> {
    if request.paths.is_empty() {
        return Err(AppError::invalid_input(
            "local_ignore.add",
            "Specify at least one path to add to Local Ignore.",
        ));
    }

    let mut validated = Vec::with_capacity(request.paths.len());
    for raw in &request.paths {
        validated.push(validate_and_normalize_ignore_path(
            raw,
            "local_ignore.add.validate",
        )?);
    }

    let git_dir = ctx.handle.git_dir().to_path_buf();
    ctx.handle
        .with_local_ignore_lock(|| async move {
            let mut entries = load_local_ignore(&git_dir)?;
            let mut seen: HashSet<String> = entries.iter().cloned().collect();
            for path in validated {
                if seen.insert(path.clone()) {
                    entries.push(path);
                }
            }

            save_local_ignore(&git_dir, &entries)?;
            Ok(entries)
        })
        .await
}

/// Removes repository-relative paths from `.git/gitquay/ignore` without modifying `.gitignore`.
pub async fn remove_local_ignore(
    ctx: &WorkflowContext,
    request: &LocalIgnoreUpdateRequest,
) -> Result<Vec<String>, AppError> {
    if request.paths.is_empty() {
        return Err(AppError::invalid_input(
            "local_ignore.remove",
            "Specify at least one path to remove from Local Ignore.",
        ));
    }

    let mut to_remove = HashSet::with_capacity(request.paths.len());
    for raw in &request.paths {
        to_remove.insert(validate_and_normalize_ignore_path(
            raw,
            "local_ignore.remove.validate",
        )?);
    }

    let git_dir = ctx.handle.git_dir().to_path_buf();
    ctx.handle
        .with_local_ignore_lock(|| async move {
            let mut entries = load_local_ignore(&git_dir)?;
            entries.retain(|entry| !to_remove.contains(entry));

            save_local_ignore(&git_dir, &entries)?;
            Ok(entries)
        })
        .await
}

// ---------------------------------------------------------------------------
// 3. Commit Prefix Suggestion (Background Read-Only Lane)
// ---------------------------------------------------------------------------

/// Computes the suggested commit message prefix for the project's current branch or an
/// optional explicit `task_key`.
pub async fn suggest_commit_prefix(
    ctx: &WorkflowContext,
    explicit_task_key: Option<String>,
) -> Result<CommitPrefixSuggestion, AppError> {
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let project_id = ctx.handle.project_id().to_string();
    ctx.handle
        .run_background(BackgroundOperation::Status, move |cancel| async move {
            let auto_prefix_enabled =
                load_repo_state(&git_dir)?.preferences.auto_prefix_commit_message;
            let status = git.status(&repo_path, Some(cancel)).await?;
            let branch = status.branch.head;
            let resolved_task_key = explicit_task_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| branch.as_deref().and_then(derive_task_key_from_branch));
            let prefix = resolved_task_key
                .as_deref()
                .map(format_default_commit_prefix);

            Ok(CommitPrefixSuggestion {
                project_id,
                branch,
                task_key: resolved_task_key,
                prefix,
                auto_prefix_enabled,
            })
        })
        .await
}

// ---------------------------------------------------------------------------
// 4. Commit Only, Push Unpushed, and Commit & Push (Exclusive Mutation Lane)
// ---------------------------------------------------------------------------

/// Stages ONLY the selected paths via `--pathspec-from-file=- --pathspec-file-nul` and creates
/// a local commit (without pushing), applying optional commit message auto-prefixing.
pub async fn commit_only(
    ctx: &WorkflowContext,
    request: &CommitRequest,
) -> Result<CommitResult, AppError> {
    commit_only_with_prefix_resolver(ctx, request, |_, _| async { None }).await
}

/// Variant of [`commit_only`] that invokes `resolve_prefix` **inside** the Exclusive Mutation Lane
/// using the authoritative checked-out branch (`status.branch.head`) so a concurrent branch switch
/// can never attach an old branch's prefix to the recorded commit.
pub async fn commit_only_with_prefix_resolver<F, Fut>(
    ctx: &WorkflowContext,
    request: &CommitRequest,
    resolve_prefix: F,
) -> Result<CommitResult, AppError>
where
    F: FnOnce(Option<String>, Option<String>) -> Fut,
    Fut: std::future::Future<Output = Option<String>>,
{
    let req = request.clone();
    ctx.handle
        .run_mutation(
            MutationOperation::Commit,
            MutationContentionPolicy::Reject,
            || async move {
                let (result, _) =
                    perform_commit_unlocked(ctx, &req, true, Some(resolve_prefix)).await?;
                Ok(result)
            },
        )
        .await
}

/// Pushes existing unpushed commits via `git push --porcelain --progress`, returning a structured
/// `GIT_PUSH_REJECTED` error with `RecoveryAction::UpdateFromServer` on non-fast-forward rejection.
pub async fn push_unpushed(
    ctx: &WorkflowContext,
    request: &PushUnpushedRequest,
) -> Result<PushUnpushedResult, AppError> {
    let req = request.clone();
    ctx.handle
        .run_mutation(
            MutationOperation::Push,
            MutationContentionPolicy::Reject,
            || async move {
                perform_push_unlocked(
                    ctx,
                    req.remote.as_deref(),
                    req.set_upstream_if_missing,
                    false,
                    None,
                    req.expected_branch.as_deref(),
                    req.expected_commit.as_deref(),
                    "push.send",
                )
                .await
            },
        )
        .await
}

/// Executes Commit & Push atomically inside a single Exclusive Mutation Lane slot.
///
/// If the commit succeeds but the subsequent push is rejected due to non-fast-forward remote
/// divergence, returns `ErrorCategory::GitPushRejected` with `RecoveryAction::UpdateFromServer`
/// and explicitly informs the user that their commit is safely stored locally.
pub async fn commit_and_push(
    ctx: &WorkflowContext,
    request: &CommitAndPushRequest,
) -> Result<CommitAndPushResult, AppError> {
    commit_and_push_with_prefix_resolver(ctx, request, |_, _| async { None }).await
}

/// Variant of [`commit_and_push`] that invokes `resolve_prefix` **inside** the Exclusive Mutation
/// Lane using the authoritative checked-out branch (`status.branch.head`).
pub async fn commit_and_push_with_prefix_resolver<F, Fut>(
    ctx: &WorkflowContext,
    request: &CommitAndPushRequest,
    resolve_prefix: F,
) -> Result<CommitAndPushResult, AppError>
where
    F: FnOnce(Option<String>, Option<String>) -> Fut,
    Fut: std::future::Future<Output = Option<String>>,
{
    let commit_req = CommitRequest {
        project_id: request.project_id.clone(),
        message: request.message.clone(),
        paths: request.paths.clone(),
        auto_prefix: request.auto_prefix,
        task_key: request.task_key.clone(),
        commit_prefix: request.commit_prefix.clone(),
        auto_unlock_lfs: request.auto_unlock_lfs,
    };
    let remote = request.remote.clone();
    let set_upstream_if_missing = request.set_upstream_if_missing;

    ctx.handle
        .run_mutation(
            MutationOperation::Commit,
            MutationContentionPolicy::Reject,
            || async move {
                // Validate push preconditions BEFORE committing so detached HEAD, missing/ambiguous
                // remotes, or invalid remote names fail cleanly without leaving an unintended commit.
                validate_push_preconditions(ctx, remote.as_deref(), set_upstream_if_missing)
                    .await?;

                let (mut commit, affected_paths) =
                    perform_commit_unlocked(ctx, &commit_req, false, Some(resolve_prefix)).await?;
                let push = perform_push_unlocked(
                    ctx,
                    remote.as_deref(),
                    set_upstream_if_missing,
                    true,
                    Some(&commit.short_hash),
                    commit.branch.as_deref(),
                    Some(&commit.commit_hash),
                    "commit_and_push.push",
                )
                .await
                .map_err(|err| {
                    annotate_post_commit_push_error(
                        err,
                        "commit_and_push.push",
                        &commit.commit_hash,
                        &commit.short_hash,
                        commit.branch.as_deref(),
                    )
                })?;

                // Auto-unlock committed LFS files (including rename source paths) ONLY after push
                // succeeds so locks remain held if the push is rejected or fails.
                let repo_path = ctx.handle.repo_path();
                let git_dir = ctx.handle.git_dir();
                let repo_lfs = load_repo_config(repo_path, git_dir)
                    .ok()
                    .and_then(|loaded| loaded.config.lfs_locks);
                if should_auto_unlock_on_commit(
                    commit_req.auto_unlock_lfs,
                    repo_lfs.as_ref(),
                    &ctx.project.settings,
                ) {
                    let (unlocked, warnings) = auto_unlock_affected_paths_unlocked(
                        ctx.handle.git_runner(),
                        repo_path,
                        git_dir,
                        &affected_paths,
                        Some(push.remote.as_str()),
                        "commit_and_push.lfs_unlock",
                    )
                    .await;
                    commit.unlocked_lfs_paths = unlocked;
                    commit.lfs_unlock_warnings = warnings;
                }

                Ok(CommitAndPushResult { commit, push })
            },
        )
        .await
}

async fn perform_commit_unlocked<F, Fut>(
    ctx: &WorkflowContext,
    request: &CommitRequest,
    run_auto_unlock: bool,
    resolve_prefix: Option<F>,
) -> Result<(CommitResult, Vec<String>), AppError>
where
    F: FnOnce(Option<String>, Option<String>) -> Fut,
    Fut: std::future::Future<Output = Option<String>>,
{
    if request.message.trim().is_empty() {
        return Err(AppError::invalid_input(
            "commit.validate",
            "Commit message must not be empty.",
        ));
    }

    let repo_path = ctx.handle.repo_path();
    let git_dir = ctx.handle.git_dir();
    let git = ctx.handle.git_runner();

    ensure_no_blocking_git_state(git_dir, "commit.preflight", "committing").await?;

    let status = git.status(repo_path, None).await?;
    if status.entries.iter().any(|e| e.kind == StatusKind::Unmerged) {
        return Err(AppError::invalid_input(
            "commit.unmerged",
            "Cannot commit while unresolved merge conflicts exist. Resolve all conflicts first.",
        ));
    }

    let local_ignore = load_local_ignore(git_dir)?;
    let resolved_paths = resolve_commit_paths(
        repo_path,
        &status.entries,
        request.paths.as_deref(),
        &local_ignore,
    )?;

    // Determine and apply optional commit message auto-prefix using the authoritative checked-out
    // branch inside the Exclusive Mutation Lane.
    let auto_prefix_enabled = match request.auto_prefix {
        Some(override_value) => override_value,
        None => load_repo_state(git_dir)?.preferences.auto_prefix_commit_message,
    };
    let resolved_prefix = if auto_prefix_enabled {
        let explicit_prefix = request
            .commit_prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if explicit_prefix.is_some() {
            explicit_prefix
        } else {
            let provider_prefix = match resolve_prefix {
                Some(resolver) => resolver(status.branch.head.clone(), request.task_key.clone())
                    .await
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                None => None,
            };
            provider_prefix.or_else(|| {
                derive_commit_prefix(status.branch.head.as_deref(), request.task_key.as_deref())
            })
        }
    } else {
        None
    };

    let (final_message, applied_prefix) =
        apply_commit_prefix(&request.message, resolved_prefix.as_deref());

    // Write the commit message to a temporary file under `<git_dir>/gitquay/` so stdin remains
    // available for `--pathspec-from-file=- --pathspec-file-nul` and multiline/Unicode messages
    // never suffer shell or argv quoting issues.
    let gq_dir = gitquay_dir(git_dir);
    fs::create_dir_all(&gq_dir).map_err(|err| {
        AppError::io(
            "commit.message_file",
            format!(
                "Failed to prepare GitQuay metadata directory '{}': {err}",
                gq_dir.display()
            ),
            Some(gq_dir.display().to_string()),
        )
    })?;
    let mut msg_file = NamedTempFile::new_in(&gq_dir).map_err(|err| {
        AppError::io(
            "commit.message_file",
            format!("Failed to create temporary commit message file: {err}"),
            Some(gq_dir.display().to_string()),
        )
    })?;
    msg_file.write_all(final_message.as_bytes()).map_err(|err| {
        AppError::io(
            "commit.message_file",
            format!("Failed to write temporary commit message file: {err}"),
            Some(msg_file.path().display().to_string()),
        )
    })?;
    msg_file.flush().map_err(|err| {
        AppError::io(
            "commit.message_file",
            format!("Failed to flush temporary commit message file: {err}"),
            Some(msg_file.path().display().to_string()),
        )
    })?;
    let msg_path_str = msg_file.path().to_string_lossy().into_owned();

    if !status.branch.initial {
        // Stage ONLY selected paths that actually have unstaged/untracked working-tree changes
        // (skipping already-staged renames/deletions whose old paths no longer exist in index/worktree).
        if !resolved_paths.paths_to_stage.is_empty() {
            git.add_paths(repo_path, &resolved_paths.paths_to_stage, None)
                .await?;
        }

        // `--only` + NUL pathspecs guarantees only the explicitly chosen paths are committed,
        // leaving any unrelated pre-staged index entries untouched.
        git.run(
            GitCommand::new("commit")
                .cwd(repo_path)
                .args(["--only", "-F", &msg_path_str])
                .pathspecs_nul(&resolved_paths.commit_pathspecs)
                .stage("commit.create"),
        )
        .await?;
    } else {
        // On an unborn branch (initial commit), Git does not allow `--only` partial commits.
        // Build the initial commit in an isolated temporary `GIT_INDEX_FILE` so the live index
        // (including exact staged blobs of unselected files that were later edited or deleted
        // in the worktree) is NEVER modified before commit succeeds and NEVER reconstructed
        // from the working tree.
        let tmp_index_guard = TempIndexGuard::new(&gq_dir)?;
        let live_index_path = git_dir.join("index");
        if live_index_path.is_file() {
            fs::copy(&live_index_path, tmp_index_guard.path()).map_err(|err| {
                AppError::io(
                    "commit.initial.tmp_index",
                    format!("Failed to copy live Git index for initial commit: {err}"),
                    Some(live_index_path.display().to_string()),
                )
            })?;
        }
        let tmp_index_str = tmp_index_guard.path().to_string_lossy().into_owned();

        let selected_set: HashSet<&str> = resolved_paths
            .commit_pathspecs
            .iter()
            .map(String::as_str)
            .collect();
        let unselected_staged: Vec<String> = status
            .entries
            .iter()
            .filter(|e| {
                e.kind != StatusKind::Untracked
                    && e.kind != StatusKind::Ignored
                    && e.index_status != '.'
                    && !selected_set.contains(e.path.as_str())
            })
            .map(|e| e.path.clone())
            .collect();

        if !unselected_staged.is_empty() {
            git.run(
                GitCommand::new("rm")
                    .cwd(repo_path)
                    .env("GIT_INDEX_FILE", &tmp_index_str)
                    .args(["--cached", "-f", "--ignore-unmatch"])
                    .pathspecs_nul(&unselected_staged)
                    .stage("commit.initial.prune_tmp_index"),
            )
            .await?;
        }

        if !resolved_paths.paths_to_stage.is_empty() {
            git.run(
                GitCommand::new("add")
                    .cwd(repo_path)
                    .env("GIT_INDEX_FILE", &tmp_index_str)
                    .pathspecs_nul(&resolved_paths.paths_to_stage)
                    .stage("commit.initial.stage_tmp_index"),
            )
            .await?;
        }

        // Create the initial commit exclusively from `tmp_index`. If this fails (e.g. hook
        // rejection), the live `.git/index` remains completely untouched.
        git.run(
            GitCommand::new("commit")
                .cwd(repo_path)
                .env("GIT_INDEX_FILE", &tmp_index_str)
                .args(["-F", &msg_path_str])
                .stage("commit.create"),
        )
        .await?;

        drop(tmp_index_guard);

        // Sync ONLY the committed paths into the live `.git/index` from the newly created HEAD,
        // preserving exact staged blobs for every unselected entry.
        git.run(
            GitCommand::new("restore")
                .cwd(repo_path)
                .args(["--source=HEAD", "--staged"])
                .pathspecs_nul(&resolved_paths.commit_pathspecs)
                .stage("commit.initial.sync_index"),
        )
        .await?;
    }

    drop(msg_file);

    let commit_hash = git
        .run(
            GitCommand::new("rev-parse")
                .cwd(repo_path)
                .arg("HEAD")
                .stage("commit.rev_parse"),
        )
        .await?
        .stdout_str()
        .trim()
        .to_string();
    let short_hash = git
        .run(
            GitCommand::new("rev-parse")
                .cwd(repo_path)
                .args(["--short", "HEAD"])
                .stage("commit.rev_parse"),
        )
        .await?
        .stdout_str()
        .trim()
        .to_string();

    let (unlocked_lfs_paths, lfs_unlock_warnings) = if run_auto_unlock {
        let repo_lfs = load_repo_config(repo_path, git_dir)
            .ok()
            .and_then(|loaded| loaded.config.lfs_locks);
        if should_auto_unlock_on_commit(
            request.auto_unlock_lfs,
            repo_lfs.as_ref(),
            &ctx.project.settings,
        ) {
            auto_unlock_affected_paths_unlocked(
                git,
                repo_path,
                git_dir,
                &resolved_paths.commit_pathspecs,
                None,
                "commit.lfs_unlock",
            )
            .await
        } else {
            (Vec::new(), Vec::new())
        }
    } else {
        (Vec::new(), Vec::new())
    };

    Ok((
        CommitResult {
            project_id: ctx.handle.project_id().to_string(),
            commit_hash,
            short_hash,
            branch: status.branch.head,
            message: final_message,
            applied_prefix,
            committed_paths: resolved_paths.display_paths,
            unlocked_lfs_paths,
            lfs_unlock_warnings,
        },
        resolved_paths.commit_pathspecs,
    ))
}

struct ResolvedCommitPaths {
    display_paths: Vec<String>,
    paths_to_stage: Vec<String>,
    commit_pathspecs: Vec<String>,
}

fn resolve_commit_paths(
    repo_path: &Path,
    entries: &[StatusEntry],
    requested_paths: Option<&[String]>,
    local_ignore: &[String],
) -> Result<ResolvedCommitPaths, AppError> {
    let mut by_path: HashMap<&str, Vec<&StatusEntry>> = HashMap::new();
    for entry in entries {
        if entry.kind != StatusKind::Ignored {
            by_path.entry(entry.path.as_str()).or_default().push(entry);
        }
    }

    let mut display_paths = Vec::new();
    let mut display_seen = HashSet::new();
    let mut paths_to_stage = Vec::new();
    let mut stage_seen = HashSet::new();
    let mut commit_pathspecs = Vec::new();
    let mut commit_seen = HashSet::new();
    let mut selected_renames: Vec<(String, String)> = Vec::new();

    let mut push_entry = |entry: &StatusEntry| {
        if display_seen.insert(entry.path.clone()) {
            display_paths.push(entry.path.clone());
        }
        if (entry.kind == StatusKind::Untracked || entry.worktree_status != '.')
            && stage_seen.insert(entry.path.clone())
        {
            paths_to_stage.push(entry.path.clone());
        }
        if commit_seen.insert(entry.path.clone()) {
            commit_pathspecs.push(entry.path.clone());
        }
        if entry.kind == StatusKind::RenamedOrCopied && entry.index_status == 'R' {
            if let Some(orig) = &entry.orig_path {
                selected_renames.push((entry.path.clone(), orig.clone()));
                if commit_seen.insert(orig.clone()) {
                    commit_pathspecs.push(orig.clone());
                }
            }
        }
    };

    match requested_paths {
        Some(explicit) => {
            if explicit.is_empty() {
                return Err(AppError::invalid_input(
                    "commit.paths.empty",
                    "Select at least one file to commit.",
                ));
            }
            for raw in explicit {
                let norm = validate_repo_relative_path(raw, "commit.paths.validate")?;
                let Some(matching) = by_path.get(norm.as_str()) else {
                    return Err(AppError::invalid_input(
                        "commit.paths.not_changed",
                        format!("Selected file '{norm}' has no uncommitted changes."),
                    ));
                };
                for entry in matching {
                    if entry.kind == StatusKind::Unmerged {
                        return Err(AppError::invalid_input(
                            "commit.unmerged",
                            format!("Cannot commit conflicted file '{norm}' before resolving it."),
                        ));
                    }
                    push_entry(entry);
                }
            }
        }
        None => {
            let mut skipped_ignored = 0usize;
            for entry in entries {
                if entry.kind == StatusKind::Ignored || entry.kind == StatusKind::Unmerged {
                    continue;
                }
                if is_entry_locally_ignored(entry, local_ignore) {
                    skipped_ignored += 1;
                    continue;
                }
                push_entry(entry);
            }
            if display_paths.is_empty() {
                let msg = if skipped_ignored > 0 {
                    format!(
                        "No commit-eligible changes found ({skipped_ignored} changed file(s) are in Local Ignore). Select them explicitly if you want to commit them."
                    )
                } else {
                    "There are no local changes to commit.".to_string()
                };
                return Err(AppError::invalid_input("commit.nothing_to_commit", msg));
            }
        }
    }

    // Detect unselected replacement files recreated at a selected rename's source path:
    // `git commit --only -- <dest> <orig>` would silently include the replacement file at `<orig>`.
    for (dest, orig) in selected_renames {
        if !display_seen.contains(orig.as_str())
            && (by_path.contains_key(orig.as_str())
                || fs::symlink_metadata(repo_path.join(&orig)).is_ok())
        {
            return Err(AppError::invalid_input(
                "commit.rename_source_collision",
                format!(
                    "Cannot commit rename '{orig}' -> '{dest}' alone because an unselected file exists at '{orig}'. Include '{orig}' in the commit selection or move it aside first."
                ),
            ));
        }
    }

    Ok(ResolvedCommitPaths {
        display_paths,
        paths_to_stage,
        commit_pathspecs,
    })
}

struct TempIndexGuard {
    path: PathBuf,
}

impl TempIndexGuard {
    fn new(gq_dir: &Path) -> Result<Self, AppError> {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let seq = DIFF_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = gq_dir.join(format!("tmp_commit_index_{ts}_{seq}"));
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempIndexGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

async fn validate_push_preconditions(
    ctx: &WorkflowContext,
    explicit_remote: Option<&str>,
    set_upstream_if_missing: bool,
) -> Result<(), AppError> {
    let repo_path = ctx.handle.repo_path();
    let git_dir = ctx.handle.git_dir();
    let git = ctx.handle.git_runner();

    ensure_no_blocking_git_state(git_dir, "push.preflight", "pushing").await?;

    let status = git.status(repo_path, None).await?;
    if status.branch.detached || status.branch.head.is_none() {
        return Err(AppError::invalid_input(
            "push.detached_head",
            "Cannot push while HEAD is detached. Switch to a local branch first.",
        ));
    }

    let local_branch = status
        .branch
        .head
        .as_deref()
        .expect("checked head is_some above");
    let _ = resolve_push_target(
        git,
        repo_path,
        local_branch,
        status.branch.upstream.as_deref(),
        explicit_remote,
        set_upstream_if_missing,
    )
    .await?;

    Ok(())
}

fn annotate_post_commit_push_error(
    mut err: AppError,
    stage: &str,
    commit_hash: &str,
    local_commit_short_hash: &str,
    branch: Option<&str>,
) -> AppError {
    if err.category == ErrorCategory::GitPushRejected {
        let mut technical = (*err.technical).with_committed_hash(commit_hash);
        if let Some(b) = branch {
            technical = technical.with_committed_branch(b);
        }
        return AppError::git_push_rejected(stage, true, technical);
    }
    err.stage = stage.to_string();
    err.technical.committed_hash = Some(commit_hash.to_string());
    if let Some(b) = branch {
        err.technical.committed_branch = Some(b.to_string());
    }
    if !err.message.contains("safely stored locally") {
        err.message.push_str(&format!(
            " Your commit ({local_commit_short_hash}) is safely stored locally."
        ));
    }
    err
}

#[allow(clippy::too_many_arguments)]
async fn perform_push_unlocked(
    ctx: &WorkflowContext,
    explicit_remote: Option<&str>,
    set_upstream_if_missing: bool,
    commit_saved_locally: bool,
    local_commit_short_hash: Option<&str>,
    expected_branch: Option<&str>,
    expected_commit: Option<&str>,
    stage: &str,
) -> Result<PushUnpushedResult, AppError> {
    let repo_path = ctx.handle.repo_path();
    let git_dir = ctx.handle.git_dir();
    let git = ctx.handle.git_runner();

    ensure_no_blocking_git_state(git_dir, "push.preflight", "pushing").await?;

    let status = git.status(repo_path, None).await?;
    if status.branch.detached || status.branch.head.is_none() {
        return Err(AppError::invalid_input(
            "push.detached_head",
            "Cannot push while HEAD is detached. Switch to a local branch first.",
        ));
    }
    if status.branch.initial {
        return Err(AppError::invalid_input(
            "push.unborn_branch",
            "Cannot push a branch that has no commits yet.",
        ));
    }

    let local_branch = status
        .branch
        .head
        .clone()
        .expect("checked head is_some above");

    if let Some(exp_branch) = expected_branch.map(str::trim).filter(|s| !s.is_empty()) {
        if local_branch != exp_branch {
            return Err(AppError::invalid_input(
                "push.branch_mismatch",
                format!(
                    "Refusing to push branch '{local_branch}' because this retry targets branch '{exp_branch}'. Switch back to '{exp_branch}' first."
                ),
            ));
        }
    }

    if let Some(exp_commit) = expected_commit.map(str::trim).filter(|s| !s.is_empty()) {
        let head_oid = status.branch.oid.as_deref().unwrap_or("");
        if head_oid != exp_commit {
            return Err(AppError::invalid_input(
                "push.commit_mismatch",
                format!(
                    "Refusing to push because branch '{local_branch}' HEAD ({}) no longer matches the expected commit ({exp_commit}). Review branch history before pushing.",
                    if head_oid.is_empty() { "unknown" } else { head_oid }
                ),
            ));
        }
    }

    let (remote, refspec, set_upstream) = resolve_push_target(
        git,
        repo_path,
        &local_branch,
        status.branch.upstream.as_deref(),
        explicit_remote,
        set_upstream_if_missing,
    )
    .await?;

    let ahead_before = match status.branch.ahead {
        Some(ahead) => ahead,
        None => count_head_commits(git, repo_path).await.unwrap_or(1),
    };

    let ssh_public_url = load_repo_config(repo_path, git_dir)
        .ok()
        .and_then(|loaded| loaded.config.ssh_public_url);

    let mut cmd = GitCommand::new("push")
        .cwd(repo_path)
        .args(["--porcelain", "--progress"])
        .stage(stage)
        .ssh_public_url(ssh_public_url);

    if set_upstream {
        cmd = cmd.arg("--set-upstream");
    }
    cmd = cmd.arg(&remote).arg(&refspec);

    let output = match git.run(cmd).await {
        Ok(out) => out,
        Err(mut err) => {
            if err.category == ErrorCategory::GitPushRejected && commit_saved_locally {
                return Err(AppError::git_push_rejected(stage, true, *err.technical));
            }
            if commit_saved_locally {
                let note = match local_commit_short_hash {
                    Some(hash) => {
                        format!(" Your commit ({hash}) is safely stored locally.")
                    }
                    None => " Your commit is safely stored locally.".to_string(),
                };
                if !err.message.contains("safely stored locally") {
                    err.message.push_str(&note);
                }
            }
            return Err(err);
        }
    };

    let push_result = parse_push_porcelain(&output.stdout_str())?;

    if push_result.has_non_fast_forward_rejection() {
        let technical = TechnicalDetails::new()
            .with_exit_code(output.exit_code)
            .with_stdout(output.stdout_str())
            .with_stderr(&output.error_stderr)
            .with_file_path(repo_path.display().to_string());
        return Err(AppError::git_push_rejected(
            stage,
            commit_saved_locally,
            technical,
        ));
    }

    if push_result.has_rejected() {
        let technical = TechnicalDetails::new()
            .with_exit_code(output.exit_code)
            .with_stdout(output.stdout_str())
            .with_stderr(&output.error_stderr)
            .with_file_path(repo_path.display().to_string());
        let msg = if commit_saved_locally {
            "Your commit is safely stored locally, but the remote rejected the push. Inspect technical details for more information."
        } else {
            "The remote server rejected the push. Inspect technical details for more information."
        };
        return Err(AppError::new(
            ErrorCategory::GitCommandFailed,
            stage,
            "Push Rejected",
            msg,
            technical,
            vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
            true,
        ));
    }

    let up_to_date = !push_result.updates.is_empty()
        && push_result
            .updates
            .iter()
            .all(|u| u.flag == PushFlag::UpToDate);
    let pushed_commits = if up_to_date { 0 } else { ahead_before.max(1) };

    let upstream = if status.branch.upstream.is_some() {
        status.branch.upstream
    } else if set_upstream {
        Some(format!("{remote}/{local_branch}"))
    } else {
        None
    };

    Ok(PushUnpushedResult {
        project_id: ctx.handle.project_id().to_string(),
        remote,
        branch: local_branch,
        upstream,
        up_to_date,
        pushed_commits,
        push_result,
    })
}

async fn resolve_push_target(
    git: &GitRunner,
    repo_path: &Path,
    local_branch: &str,
    upstream: Option<&str>,
    explicit_remote: Option<&str>,
    set_upstream_if_missing: bool,
) -> Result<(String, String, bool), AppError> {
    let configured_remote =
        git_config_get_optional(git, repo_path, &format!("branch.{local_branch}.remote")).await?;
    let configured_merge =
        git_config_get_optional(git, repo_path, &format!("branch.{local_branch}.merge")).await?;

    let remote = if let Some(req_remote) = explicit_remote.map(str::trim).filter(|s| !s.is_empty())
    {
        validate_remote_name(req_remote, "push.remote.validate")?;
        req_remote.to_string()
    } else if let Some(ref track_remote) = configured_remote {
        track_remote.clone()
    } else {
        resolve_default_remote(git, repo_path).await?
    };

    // Only reuse `branch.<name>.merge` when pushing to the branch's actual tracking remote;
    // when pushing to a different remote (e.g. a fork while tracking `upstream/main`), target
    // `refs/heads/<local_branch>` on the chosen remote instead of overwriting `fork/main`.
    let pushing_to_tracking_remote = configured_remote.as_deref() == Some(remote.as_str());
    let target_ref = if pushing_to_tracking_remote {
        configured_merge.unwrap_or_else(|| format!("refs/heads/{local_branch}"))
    } else {
        format!("refs/heads/{local_branch}")
    };
    let refspec = format!("refs/heads/{local_branch}:{target_ref}");
    let set_upstream = upstream.is_none() && set_upstream_if_missing;

    Ok((remote, refspec, set_upstream))
}

pub(crate) async fn git_config_get_optional(
    git: &GitRunner,
    repo_path: &Path,
    key: &str,
) -> Result<Option<String>, AppError> {
    let res = git
        .run(
            GitCommand::new("config")
                .cwd(repo_path)
                .args(["--get", key])
                .stage("push.config"),
        )
        .await;
    match res {
        Ok(out) => {
            let trimmed = out.stdout_str().trim().to_string();
            Ok((!trimmed.is_empty()).then_some(trimmed))
        }
        Err(err) if err.technical.exit_code == Some(1) => Ok(None),
        Err(err) => Err(err),
    }
}

pub(crate) async fn resolve_default_remote(git: &GitRunner, repo_path: &Path) -> Result<String, AppError> {
    let output = git
        .run(
            GitCommand::new("remote")
                .cwd(repo_path)
                .stage("push.resolve_remote"),
        )
        .await?;
    let remotes: Vec<String> = output
        .stdout_str()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    if remotes.iter().any(|r| r == DEFAULT_REMOTE_NAME) {
        return Ok(DEFAULT_REMOTE_NAME.to_string());
    }
    if remotes.len() == 1 {
        return Ok(remotes[0].clone());
    }
    if remotes.is_empty() {
        return Err(AppError::invalid_input(
            "push.no_remote",
            "No Git remote is configured for this repository.",
        ));
    }

    Err(AppError::invalid_input(
        "push.ambiguous_remote",
        format!(
            "No upstream is configured and multiple remotes exist ({}). Specify a target remote explicitly.",
            remotes.join(", ")
        ),
    ))
}

async fn count_head_commits(git: &GitRunner, repo_path: &Path) -> Option<u32> {
    let output = git
        .run(
            GitCommand::new("rev-list")
                .cwd(repo_path)
                .args(["--count", "HEAD"])
                .stage("push.count_commits"),
        )
        .await
        .ok()?;
    output.stdout_str().trim().parse::<u32>().ok()
}

// ---------------------------------------------------------------------------
// 5. Guarded Safe Revert (Exclusive Mutation Lane, NEVER uses `git stash`)
// ---------------------------------------------------------------------------

/// Batch reverts tracked files (via `git restore --source=HEAD --staged --worktree` with
/// NUL-delimited stdin pathspecs) and deletes untracked files, guarded by:
/// 1. Explicit user confirmation (`request.confirmed == true`).
/// 2. `EngineAdapter::is_editor_running` guard (unless `request.allow_while_editor_running == true`).
/// 3. Index-lock and active-transaction safety checks.
pub async fn revert_local_changes(
    ctx: &WorkflowContext,
    request: &RevertLocalChangesRequest,
) -> Result<RevertLocalChangesResult, AppError> {
    if !request.confirmed {
        return Err(AppError::invalid_input(
            "revert.confirmation_required",
            "Reverting local changes discards work permanently and requires explicit confirmation.",
        ));
    }
    if request.paths.is_empty() {
        return Err(AppError::invalid_input(
            "revert.empty_paths",
            "Select at least one file to revert.",
        ));
    }

    let mut normalized_paths = Vec::with_capacity(request.paths.len());
    let mut seen = HashSet::new();
    for raw in &request.paths {
        let norm = validate_repo_relative_path(raw, "revert.validate_path")?;
        if seen.insert(norm.clone()) {
            normalized_paths.push(norm);
        }
    }

    let allow_while_editor_running = request.allow_while_editor_running;
    let auto_unlock_override = request.auto_unlock_lfs;
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();

    ctx.handle
        .run_mutation(
            MutationOperation::Revert,
            MutationContentionPolicy::Reject,
            || async move {
                // Guard 1: EngineAdapter editor-running check (unless explicitly overridden).
                if !allow_while_editor_running {
                    if let Some(editor) = adapter.is_editor_running(&project_ctx).await? {
                        return Err(AppError::editor_running(
                            "revert.editor_guard",
                            editor.name,
                            Some(editor.pid),
                        ));
                    }
                }

                let repo_path = ctx.handle.repo_path();
                let git_dir = ctx.handle.git_dir();
                let git = ctx.handle.git_runner();

                // Guard 2: Refuse if index.lock or active GitQuay transaction is present.
                check_index_lock(git_dir).await?;
                if let Some(existing) = read_journal(git_dir)? {
                    return Err(AppError::transaction_failed(
                        "revert.active_transaction",
                        format!(
                            "Cannot revert files while GitQuay transaction '{}' (state {:?}) is active. Roll back or finalize the transaction first.",
                            existing.id, existing.state
                        ),
                        TechnicalDetails::new(),
                    ));
                }

                let status = git.status(repo_path, None).await?;
                let mut by_path: HashMap<&str, Vec<&StatusEntry>> = HashMap::new();
                for entry in &status.entries {
                    if entry.kind != StatusKind::Ignored {
                        by_path.entry(entry.path.as_str()).or_default().push(entry);
                    }
                }

                let selected_set: HashSet<&str> =
                    normalized_paths.iter().map(String::as_str).collect();
                let mut tracked_to_restore: Vec<String> = Vec::new();
                let mut added_staged_to_unstage: Vec<String> = Vec::new();
                let mut worktree_files_to_delete: Vec<String> = Vec::new();
                let mut reverted_tracked_paths: Vec<String> = Vec::new();
                let mut deleted_untracked_paths: Vec<String> = Vec::new();

                // Classify ALL matching status records for every target path upfront before
                // mutating the repository (preserving both tracked and untracked records when
                // a deleted or renamed tracked path was recreated as an untracked file).
                for norm in &normalized_paths {
                    let Some(matching) = by_path.get(norm.as_str()) else {
                        return Err(AppError::invalid_input(
                            "revert.path_not_changed",
                            format!("File '{norm}' has no local changes to revert."),
                        ));
                    };

                    for entry in matching {
                        match entry.kind {
                            StatusKind::Untracked => {
                                worktree_files_to_delete.push(entry.path.clone());
                                deleted_untracked_paths.push(entry.path.clone());
                            }
                            StatusKind::Ordinary => {
                                if entry.index_status == 'A' {
                                    added_staged_to_unstage.push(entry.path.clone());
                                    if entry.worktree_status != 'D' {
                                        worktree_files_to_delete.push(entry.path.clone());
                                    }
                                    deleted_untracked_paths.push(entry.path.clone());
                                } else {
                                    tracked_to_restore.push(entry.path.clone());
                                    reverted_tracked_paths.push(entry.path.clone());
                                }
                            }
                            StatusKind::Unmerged => {
                                tracked_to_restore.push(entry.path.clone());
                                reverted_tracked_paths.push(entry.path.clone());
                            }
                            StatusKind::RenamedOrCopied => {
                                if entry.index_status == 'R' {
                                    if let Some(orig) = &entry.orig_path {
                                        if !selected_set.contains(orig.as_str())
                                            && (by_path.contains_key(orig.as_str())
                                                || fs::symlink_metadata(repo_path.join(orig))
                                                    .is_ok())
                                        {
                                            return Err(AppError::invalid_input(
                                                "revert.rename_source_collision",
                                                format!(
                                                    "Cannot revert rename '{orig}' -> '{}' alone because an unselected file exists at '{orig}'. Include '{orig}' in the revert selection or move it aside first.",
                                                    entry.path
                                                ),
                                            ));
                                        }
                                        tracked_to_restore.push(orig.clone());
                                        reverted_tracked_paths.push(orig.clone());
                                    }
                                }
                                let dest_exists_in_head = !status.branch.initial
                                    && path_exists_in_head(git, repo_path, &entry.path).await;
                                if dest_exists_in_head {
                                    tracked_to_restore.push(entry.path.clone());
                                    reverted_tracked_paths.push(entry.path.clone());
                                } else {
                                    added_staged_to_unstage.push(entry.path.clone());
                                    if entry.worktree_status != 'D' {
                                        worktree_files_to_delete.push(entry.path.clone());
                                    }
                                    deleted_untracked_paths.push(entry.path.clone());
                                }
                            }
                            StatusKind::Ignored => {
                                return Err(AppError::invalid_input(
                                    "revert.path_ignored",
                                    format!(
                                        "File '{norm}' is ignored by Git and cannot be reverted."
                                    ),
                                ));
                            }
                        }
                    }
                }

                dedup_preserving_order(&mut tracked_to_restore);
                dedup_preserving_order(&mut added_staged_to_unstage);
                dedup_preserving_order(&mut worktree_files_to_delete);
                dedup_preserving_order(&mut reverted_tracked_paths);
                dedup_preserving_order(&mut deleted_untracked_paths);

                // Resolve restore vs. delete collisions BEFORE mutating: any path scheduled for
                // tracked restoration from HEAD (e.g. a renamed or deleted tracked file that was
                // recreated as an untracked file) must NOT be deleted after `git restore`.
                let restore_set: HashSet<&str> =
                    tracked_to_restore.iter().map(String::as_str).collect();
                added_staged_to_unstage.retain(|p| !restore_set.contains(p.as_str()));
                worktree_files_to_delete.retain(|p| !restore_set.contains(p.as_str()));
                deleted_untracked_paths.retain(|p| !restore_set.contains(p.as_str()));

                // 1. Unstage newly added index entries that do not exist in HEAD.
                if !added_staged_to_unstage.is_empty() {
                    git.run(
                        GitCommand::new("rm")
                            .cwd(repo_path)
                            .args(["--cached", "-f", "--ignore-unmatch"])
                            .pathspecs_nul(&added_staged_to_unstage)
                            .stage("revert.unstage_added"),
                    )
                    .await?;
                }

                // 2. Batch restore tracked files (both index and worktree) from HEAD.
                if !tracked_to_restore.is_empty() {
                    git.run(
                        GitCommand::new("restore")
                            .cwd(repo_path)
                            .args(["--source=HEAD", "--staged", "--worktree"])
                            .pathspecs_nul(&tracked_to_restore)
                            .stage("revert.restore_tracked"),
                    )
                    .await?;
                }

                // 3. Delete untracked and newly added working-tree files safely inside repo_path.
                for rel in &worktree_files_to_delete {
                    let abs = ensure_path_within_repo(repo_path, rel, "revert.delete_untracked")?;
                    delete_worktree_file_safely(&abs, rel).await?;
                }

                // 4. Optional standard Git LFS auto-unlock on reverted tracked paths.
                let repo_lfs = load_repo_config(repo_path, git_dir)
                    .ok()
                    .and_then(|loaded| loaded.config.lfs_locks);
                let (unlocked_lfs_paths, lfs_unlock_warnings) = if should_auto_unlock_on_revert(
                    auto_unlock_override,
                    repo_lfs.as_ref(),
                    &project_ctx.settings,
                ) {
                    auto_unlock_affected_paths_unlocked(
                        git,
                        repo_path,
                        git_dir,
                        &reverted_tracked_paths,
                        None,
                        "revert.lfs_unlock",
                    )
                    .await
                } else {
                    (Vec::new(), Vec::new())
                };

                Ok(RevertLocalChangesResult {
                    project_id: ctx.handle.project_id().to_string(),
                    reverted_tracked_paths,
                    deleted_untracked_paths,
                    unlocked_lfs_paths,
                    lfs_unlock_warnings,
                })
            },
        )
        .await
}

async fn path_exists_in_head(git: &GitRunner, repo_path: &Path, norm_path: &str) -> bool {
    let spec = format!("HEAD:{norm_path}");
    git.run(
        GitCommand::new("cat-file")
            .cwd(repo_path)
            .args(["-e", &spec])
            .stage("revert.check_head"),
    )
    .await
    .is_ok()
}

pub(crate) async fn ensure_no_blocking_git_state(
    git_dir: &Path,
    stage: &str,
    action_gerund: &str,
) -> Result<(), AppError> {
    check_index_lock(git_dir).await?;

    if let Some(existing) = read_journal(git_dir)? {
        return Err(AppError::transaction_failed(
            stage,
            format!(
                "An unfinished GitQuay transaction ('{}', state {:?}) is currently active. Finalize or roll it back before {action_gerund}.",
                existing.id, existing.state
            ),
            TechnicalDetails::new(),
        ));
    }

    if let Some(ext) = detect_external_git_state(git_dir)? {
        return Err(AppError::new(
            ErrorCategory::TransactionFailed,
            stage,
            "External Git Operation In Progress",
            format!(
                "An external Git {} is currently in progress ({}). Complete or abort it before {action_gerund}.",
                ext.kind.display_name(),
                ext.marker_path
            ),
            TechnicalDetails::new().with_file_path(ext.marker_path),
            vec![RecoveryAction::Retry, RecoveryAction::CopyDiagnosticBundle],
            true,
        ));
    }

    Ok(())
}

pub(crate) fn ensure_path_within_repo(
    repo_root: &Path,
    norm_rel: &str,
    stage: &str,
) -> Result<PathBuf, AppError> {
    let canon_root = fs::canonicalize(repo_root)
        .or_else(|_| std::path::absolute(repo_root))
        .map_err(|err| {
            AppError::io(
                stage,
                format!(
                    "Failed to resolve repository root '{}': {err}",
                    repo_root.display()
                ),
                Some(repo_root.display().to_string()),
            )
        })?;

    let mut current = repo_root.to_path_buf();
    let segments: Vec<&str> = norm_rel.split('/').filter(|s| !s.is_empty()).collect();

    // Verify existing ancestor directories do not escape repo_root via symlinks.
    for (idx, seg) in segments.iter().enumerate() {
        current.push(seg);
        let is_last = idx + 1 == segments.len();
        if !is_last && current.exists() {
            let canon_parent = fs::canonicalize(&current).map_err(|err| {
                AppError::io(
                    stage,
                    format!("Failed to verify directory '{}': {err}", current.display()),
                    Some(current.display().to_string()),
                )
            })?;
            if !canon_parent.starts_with(&canon_root) {
                return Err(AppError::invalid_input(
                    stage,
                    format!(
                        "Path '{norm_rel}' traverses outside repository root via symlink and is refused."
                    ),
                ));
            }
        }
    }

    Ok(current)
}

async fn delete_worktree_file_safely(abs_path: &Path, rel_path: &str) -> Result<(), AppError> {
    let meta = match fs::symlink_metadata(abs_path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(AppError::io(
                "revert.delete_untracked",
                format!("Failed to inspect untracked path '{rel_path}': {err}"),
                Some(abs_path.display().to_string()),
            ));
        }
    };

    let remove_res = if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir(abs_path)
    } else {
        fs::remove_file(abs_path)
    };

    match remove_res {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => {
            let probe_path = abs_path.to_path_buf();
            let lockers = tokio::task::spawn_blocking(move || find_locking_processes(&probe_path))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();

            if !lockers.is_empty() || err.kind() == std::io::ErrorKind::PermissionDenied {
                let tech = TechnicalDetails::new().with_stderr(err.to_string());
                return Err(AppError::fs_file_locked(
                    "revert.delete_untracked",
                    rel_path,
                    lockers,
                    tech,
                ));
            }

            Err(AppError::io(
                "revert.delete_untracked",
                format!("Failed to delete untracked file '{rel_path}': {err}"),
                Some(abs_path.display().to_string()),
            ))
        }
    }
}

/// Request payload for revealing a repository file in the native OS file manager
/// (Windows Explorer, macOS Finder, Linux `xdg-open`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RevealInExplorerRequest {
    pub project_id: String,
    pub path: String,
}

/// Reveals a repository-relative path in the native OS file manager (`docs/SPECIFICATION.md` §2.1).
///
/// Validates that `path` stays inside the repository root (rejecting traversal or symlink escapes)
/// and falls back to the nearest existing ancestor inside the repository when the file was deleted.
pub async fn reveal_local_change_in_explorer(
    ctx: &WorkflowContext,
    request: &RevealInExplorerRequest,
) -> Result<(), AppError> {
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let shell_launcher = Arc::clone(&ctx.shell_launcher);
    if request.path.trim() == "." {
        return ctx
            .handle
            .run_background(BackgroundOperation::Status, move |_cancel| async move {
                shell_launcher.open_folder(&repo_path)
            })
            .await;
    }

    let norm_path = validate_repo_relative_path(&request.path, "changes.reveal.validate")?;

    ctx.handle
        .run_background(BackgroundOperation::Status, move |_cancel| async move {
            let abs_target =
                ensure_path_within_repo(&repo_path, &norm_path, "changes.reveal.resolve_path")?;
            let target = if abs_target.exists() {
                abs_target
            } else {
                // Walk upward while staying inside `repo_path`.
                let mut cursor = abs_target.parent();
                let mut resolved = repo_path.clone();
                while let Some(dir) = cursor {
                    if !dir.starts_with(&repo_path) {
                        break;
                    }
                    if dir.is_dir() {
                        resolved = dir.to_path_buf();
                        break;
                    }
                    cursor = dir.parent();
                }
                resolved
            };
            shell_launcher.reveal_in_file_manager(&target)
        })
        .await
}

/// Request payload for resolving World Partition actor labels (`__ExternalActors__` /
/// `__ExternalObjects__`) via a connected `GitQuayEditorPlugin` session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WorldPartitionLabelsRequest {
    pub project_id: String,
    pub paths: Vec<String>,
}

/// Resolved World Partition metadata for a single repository-relative asset path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WorldPartitionLabelItem {
    pub path: String,
    pub package_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outer_map: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Batched World Partition label lookup response for the Changes & Commit view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WorldPartitionLabelsResponse {
    pub project_id: String,
    pub plugin_connected: bool,
    pub items: Vec<WorldPartitionLabelItem>,
}

/// Returns `true` when `rel_path` resides under Unreal Engine's World Partition external
/// folders (`__ExternalActors__` or `__ExternalObjects__`).
pub fn is_world_partition_external_path(rel_path: &str) -> bool {
    let norm = rel_path.replace('\\', "/");
    norm.split('/').any(|seg| {
        seg.eq_ignore_ascii_case("__ExternalActors__")
            || seg.eq_ignore_ascii_case("__ExternalObjects__")
    })
}

/// Response payload enumerating all World Partition external assets (`__ExternalActors__` /
/// `__ExternalObjects__`) in an Unreal Engine repository (including clean checkouts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WorldPartitionAssetsResponse {
    pub project_id: String,
    pub is_unreal: bool,
    pub plugin_connected: bool,
    pub paths: Vec<String>,
    pub total_count: u32,
}

/// Enumerates all repository-relative World Partition external assets (`__ExternalActors__` /
/// `__ExternalObjects__`) on the Background Read-Only Lane via `git ls-files -z --cached --others --exclude-standard`.
///
/// Works on both clean and dirty Unreal Engine checkouts. Returns `is_unreal: false` with an
/// empty `paths` list for non-Unreal projects.
pub async fn list_world_partition_assets(
    ctx: &WorkflowContext,
) -> Result<WorldPartitionAssetsResponse, AppError> {
    let project_id = ctx.handle.project_id().to_string();
    if ctx.project.adapter_id != UNREAL_ADAPTER_ID {
        return Ok(WorldPartitionAssetsResponse {
            project_id,
            is_unreal: false,
            plugin_connected: false,
            paths: Vec::new(),
            total_count: 0,
        });
    }

    let git = ctx.handle.git_runner().clone();
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let project_ctx = ctx.project.clone();
    let project_rel_prefix = unreal_project_rel_prefix(&repo_path, &project_ctx);
    let adapter_registry = Arc::clone(&ctx.adapter_registry);

    ctx.handle
        .run_background(BackgroundOperation::Status, move |cancel| async move {
            let plugin_connected = adapter_registry
                .unreal_adapter()
                .map(|u| u.plugin_connection_status(&project_ctx).connected)
                .unwrap_or(false);

            let Some(ref rel_prefix) = project_rel_prefix else {
                return Ok(WorldPartitionAssetsResponse {
                    project_id,
                    is_unreal: true,
                    plugin_connected,
                    paths: Vec::new(),
                    total_count: 0,
                });
            };

            let mut cmd = GitCommand::new("ls-files")
                .cwd(&repo_path)
                .args(["-z", "--cached", "--others", "--exclude-standard"])
                .stage("world_partition.list_assets")
                .cancel_token(cancel);
            if !rel_prefix.is_empty() {
                cmd = cmd.arg("--").arg(rel_prefix.as_str());
            }

            let output = git.run(cmd).await?;

            let mut seen = HashSet::new();
            let mut paths = Vec::new();
            for raw_bytes in output.stdout.split(|b| *b == 0) {
                if raw_bytes.is_empty() {
                    continue;
                }
                let raw = String::from_utf8_lossy(raw_bytes);
                let norm = raw.replace('\\', "/");
                if is_world_partition_external_path(&norm)
                    && derive_ue_package_path_for_project(&norm, Some(rel_prefix.as_str()))
                        .is_some()
                    && seen.insert(norm.clone())
                {
                    paths.push(norm);
                }
            }
            paths.sort();
            let total_count = u32::try_from(paths.len()).unwrap_or(u32::MAX);

            Ok(WorldPartitionAssetsResponse {
                project_id,
                is_unreal: true,
                plugin_connected,
                paths,
                total_count,
            })
        })
        .await
}

/// Asynchronously queries `GitQuayEditorPlugin` for World Partition actor labels for the
/// requested repository-relative paths on the Background Read-Only Lane.
///
/// Scopes package resolution to the selected Unreal project root so sibling `.uproject`
/// directories in the same repository never collide or receive cross-project metadata.
/// Returns `plugin_connected: false` with an empty `items` list when the project does not use
/// `UnrealAdapter` or the editor plugin is offline.
pub async fn get_world_partition_labels(
    ctx: &WorkflowContext,
    request: &WorldPartitionLabelsRequest,
) -> Result<WorldPartitionLabelsResponse, AppError> {
    let project_id = ctx.handle.project_id().to_string();
    let project_rel_prefix = unreal_project_rel_prefix(ctx.handle.repo_path(), &ctx.project);
    let mut path_pairs: Vec<(String, String)> = Vec::new();
    let mut seen_paths = HashSet::new();

    for raw in &request.paths {
        let norm = validate_repo_relative_path(raw, "world_partition.labels.validate")?;
        if !seen_paths.insert(norm.clone()) {
            continue;
        }
        if let Some(pkg) =
            derive_ue_package_path_for_project(&norm, project_rel_prefix.as_deref())
        {
            path_pairs.push((norm, pkg));
        }
    }

    let Some(unreal) = ctx.adapter_registry.unreal_adapter() else {
        return Ok(WorldPartitionLabelsResponse {
            project_id,
            plugin_connected: false,
            items: Vec::new(),
        });
    };

    if !unreal.plugin_connection_status(&ctx.project).connected {
        return Ok(WorldPartitionLabelsResponse {
            project_id,
            plugin_connected: false,
            items: Vec::new(),
        });
    }

    if path_pairs.is_empty() {
        return Ok(WorldPartitionLabelsResponse {
            project_id,
            plugin_connected: true,
            items: Vec::new(),
        });
    }

    let project_ctx = ctx.project.clone();
    let adapter_registry = Arc::clone(&ctx.adapter_registry);

    ctx.handle
        .run_background(BackgroundOperation::Status, move |cancel| async move {
            let cancelled_err = || {
                AppError::new(
                    ErrorCategory::Cancelled,
                    "world_partition.labels",
                    "Operation Cancelled",
                    "World Partition metadata lookup was cancelled.",
                    TechnicalDetails::new(),
                    Vec::new(),
                    true,
                )
            };
            if cancel.is_cancelled() {
                return Err(cancelled_err());
            }
            let Some(unreal) = adapter_registry.unreal_adapter() else {
                return Ok(WorldPartitionLabelsResponse {
                    project_id,
                    plugin_connected: false,
                    items: Vec::new(),
                });
            };
            if !unreal.plugin_connection_status(&project_ctx).connected {
                return Ok(WorldPartitionLabelsResponse {
                    project_id,
                    plugin_connected: false,
                    items: Vec::new(),
                });
            }

            let mut unique_packages = Vec::new();
            let mut seen_pkgs = HashSet::new();
            for (_, pkg) in &path_pairs {
                if seen_pkgs.insert(pkg.clone()) {
                    unique_packages.push(pkg.clone());
                }
            }

            let infos = tokio::select! {
                _ = cancel.cancelled() => {
                    return Err(cancelled_err());
                }
                res = unreal.get_external_asset_info(&project_ctx, unique_packages) => res?,
            };
            let by_pkg: HashMap<String, crate::ue_plugin::ExternalAssetInfo> = infos
                .into_iter()
                .map(|info| (info.package_path.clone(), info))
                .collect();

            let items = path_pairs
                .into_iter()
                .map(|(path, package_path)| {
                    if let Some(info) = by_pkg.get(&package_path) {
                        WorldPartitionLabelItem {
                            path,
                            package_path,
                            actor_label: info.actor_label.clone(),
                            asset_class: info.asset_class.clone(),
                            outer_map: info.outer_map.clone(),
                            error: info.error.clone(),
                        }
                    } else {
                        WorldPartitionLabelItem {
                            path,
                            package_path,
                            actor_label: None,
                            asset_class: None,
                            outer_map: None,
                            error: None,
                        }
                    }
                })
                .collect();

            Ok(WorldPartitionLabelsResponse {
                project_id,
                plugin_connected: true,
                items,
            })
        })
        .await
}

fn dedup_preserving_order(items: &mut Vec<String>) {
    let mut seen = HashSet::new();
    items.retain(|item| seen.insert(item.clone()));
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn categorize_change_path_handles_local_ignore_content_source_and_other() {
        assert_eq!(
            categorize_change_path("Source/Game/Player.cpp", true),
            ChangeCategory::LocalIgnore
        );
        assert_eq!(
            categorize_change_path("Content/Maps/Main.umap", false),
            ChangeCategory::Content
        );
        assert_eq!(
            categorize_change_path("Plugins/MyPlugin/Content/UI/Icon.png", false),
            ChangeCategory::Content
        );
        assert_eq!(
            categorize_change_path("Assets/Hero.uasset", false),
            ChangeCategory::Content
        );
        assert_eq!(
            categorize_change_path("Source/MyGame/Actor.cpp", false),
            ChangeCategory::Source
        );
        assert_eq!(
            categorize_change_path("src-tauri/src/workflows/commit_revert.rs", false),
            ChangeCategory::Source
        );
        assert_eq!(
            categorize_change_path("scripts/check.ps1", false),
            ChangeCategory::Source
        );
        assert_eq!(
            categorize_change_path("README.md", false),
            ChangeCategory::Other
        );
        assert_eq!(
            categorize_change_path("Config/DefaultEngine.ini", false),
            ChangeCategory::Other
        );
    }

    #[test]
    fn derive_task_key_and_apply_commit_prefix_avoid_duplicates() {
        assert_eq!(
            derive_task_key_from_branch("feature/PROJ-123"),
            Some("PROJ-123".to_string())
        );
        assert_eq!(
            derive_task_key_from_branch("bugfix/GQ-42-fix-crash"),
            Some("GQ-42".to_string())
        );
        assert_eq!(
            derive_task_key_from_branch("UE5-9001"),
            Some("UE5-9001".to_string())
        );
        assert_eq!(derive_task_key_from_branch("main"), None);
        assert_eq!(derive_task_key_from_branch("Allex/FixVehicleCrash"), None);
        assert_eq!(derive_task_key_from_branch("release/v1-2-0"), None);

        let prefix = derive_commit_prefix(Some("feature/PROJ-123"), None);
        assert_eq!(prefix.as_deref(), Some("PROJ-123 #comment "));

        // Normal prefixing
        let (msg, applied) = apply_commit_prefix("Fix vehicle suspension", prefix.as_deref());
        assert_eq!(msg, "PROJ-123 #comment Fix vehicle suspension");
        assert_eq!(applied.as_deref(), Some("PROJ-123 #comment "));

        // Avoid duplicating exact prefix (case-insensitive)
        let (msg, applied) =
            apply_commit_prefix("PROJ-123 #comment Fix vehicle suspension", prefix.as_deref());
        assert_eq!(msg, "PROJ-123 #comment Fix vehicle suspension");
        assert_eq!(applied, None);

        let (msg, applied) =
            apply_commit_prefix("proj-123 #comment Fix vehicle suspension", prefix.as_deref());
        assert_eq!(msg, "proj-123 #comment Fix vehicle suspension");
        assert_eq!(applied, None);

        // Avoid duplicating when message already starts with the task key
        let (msg, applied) =
            apply_commit_prefix("PROJ-123: Fix vehicle suspension", prefix.as_deref());
        assert_eq!(msg, "PROJ-123: Fix vehicle suspension");
        assert_eq!(applied, None);

        let (msg, applied) =
            apply_commit_prefix("[PROJ-123] Fix vehicle suspension", prefix.as_deref());
        assert_eq!(msg, "[PROJ-123] Fix vehicle suspension");
        assert_eq!(applied, None);

        // Custom non-Jira prefix deduplication
        let (msg, applied) = apply_commit_prefix("Fixes #42 handle edge case", Some("Fixes #42 "));
        assert_eq!(msg, "Fixes #42 handle edge case");
        assert_eq!(applied, None);

        let (msg, applied) = apply_commit_prefix("handle edge case", Some("Fixes #42"));
        assert_eq!(msg, "Fixes #42 handle edge case");
        assert_eq!(applied.as_deref(), Some("Fixes #42 "));
    }

    #[test]
    fn validate_repo_relative_path_rejects_unsafe_inputs() {
        assert_eq!(
            validate_repo_relative_path("./src\\main.rs", "test").unwrap(),
            "src/main.rs"
        );
        assert!(validate_repo_relative_path("", "test").is_err());
        assert!(validate_repo_relative_path("../escape.txt", "test").is_err());
        assert!(validate_repo_relative_path("a/../../escape.txt", "test").is_err());
        assert!(validate_repo_relative_path("/etc/passwd", "test").is_err());
        assert!(validate_repo_relative_path("C:/Windows/System32", "test").is_err());
        assert!(validate_repo_relative_path(".git/config", "test").is_err());
        assert!(validate_repo_relative_path(".GIT/HEAD", "test").is_err());
        assert!(validate_repo_relative_path("foo\0bar", "test").is_err());
    }

    #[test]
    fn local_ignore_matching_supports_exact_and_directory_prefix() {
        let ignored = vec![
            "scratch.log".to_string(),
            "Saved/Logs".to_string(),
        ];
        assert!(is_path_locally_ignored("scratch.log", &ignored));
        assert!(is_path_locally_ignored("Saved/Logs", &ignored));
        assert!(is_path_locally_ignored("Saved/Logs/run1.txt", &ignored));
        assert!(!is_path_locally_ignored("Saved/LogsBackup/run1.txt", &ignored));
        assert!(!is_path_locally_ignored("other.log", &ignored));
    }

    #[test]
    fn detects_world_partition_external_asset_paths() {
        assert!(is_world_partition_external_path(
            "Content/__ExternalActors__/Maps/Main/A/BC/Actor01.uasset"
        ));
        assert!(is_world_partition_external_path(
            "Game\\Content\\__ExternalObjects__\\Maps\\Main\\Obj01.uasset"
        ));
        assert!(!is_world_partition_external_path(
            "Content/Maps/Main.umap"
        ));
    }

    #[tokio::test]
    async fn lists_world_partition_assets_on_clean_unreal_checkout_and_skips_generic_projects() {
        let dir = tempfile::TempDir::new().expect("tempdir should be created");
        let git = GitRunner::resolve_default(None)
            .await
            .expect("git should resolve");
        git.run(GitCommand::new("init").cwd(dir.path()).stage("test.init"))
            .await
            .expect("git init should succeed");
        git.run(
            GitCommand::new("config")
                .cwd(dir.path())
                .args(["user.name", "Test User"])
                .stage("test.cfg"),
        )
        .await
        .expect("git config user.name");
        git.run(
            GitCommand::new("config")
                .cwd(dir.path())
                .args(["user.email", "test@studio.dev"])
                .stage("test.cfg"),
        )
        .await
        .expect("git config user.email");

        let actor_file = dir
            .path()
            .join("Content/__ExternalActors__/Maps/MainArena/A/BC/Actor01.uasset");
        let obj_file = dir
            .path()
            .join("Content/__ExternalObjects__/Maps/MainArena/0/FF/Obj02.uasset");
        let regular_file = dir.path().join("Content/Maps/MainArena.umap");
        fs::create_dir_all(actor_file.parent().unwrap()).unwrap();
        fs::create_dir_all(obj_file.parent().unwrap()).unwrap();
        fs::create_dir_all(regular_file.parent().unwrap()).unwrap();
        fs::write(&actor_file, b"actor").unwrap();
        fs::write(&obj_file, b"obj").unwrap();
        fs::write(&regular_file, b"map").unwrap();

        git.run(
            GitCommand::new("add")
                .cwd(dir.path())
                .arg(".")
                .stage("test.add"),
        )
        .await
        .expect("git add");
        git.run(
            GitCommand::new("commit")
                .cwd(dir.path())
                .args(["-m", "initial clean checkout"])
                .stage("test.commit"),
        )
        .await
        .expect("git commit");

        let pm = crate::project::ProjectManager::new();
        let handle = pm
            .open_project(crate::project::ProjectActorConfig {
                project_id: "proj-wp".to_string(),
                repo_path: dir.path().to_path_buf(),
                git_dirs: None,
                git_runner: git,
                watcher: crate::project::FsWatcherConfig {
                    enabled: false,
                    ..crate::project::FsWatcherConfig::default()
                },
                poller: crate::project::RemotePollConfig {
                    interval: std::time::Duration::ZERO,
                    ..crate::project::RemotePollConfig::default()
                },
            })
            .await
            .expect("open_project");
        let mut unreal_proj = ProjectContext::new(dir.path());
        unreal_proj.project_id = "proj-wp".to_string();
        unreal_proj.project_name = "UnrealGame".to_string();
        unreal_proj.adapter_id = UNREAL_ADAPTER_ID.to_string();
        let unreal_ctx = WorkflowContext::new(
            handle.clone(),
            unreal_proj,
            Arc::new(AdapterRegistry::with_defaults()),
        );

        let res = list_world_partition_assets(&unreal_ctx)
            .await
            .expect("list_world_partition_assets should succeed");
        assert!(res.is_unreal);
        assert_eq!(res.total_count, 2);
        assert_eq!(
            res.paths,
            vec![
                "Content/__ExternalActors__/Maps/MainArena/A/BC/Actor01.uasset".to_string(),
                "Content/__ExternalObjects__/Maps/MainArena/0/FF/Obj02.uasset".to_string(),
            ]
        );

        let mut generic_proj = ProjectContext::new(dir.path());
        generic_proj.project_id = "proj-wp".to_string();
        generic_proj.project_name = "GenericRepo".to_string();
        generic_proj.adapter_id = "generic".to_string();
        let generic_ctx = WorkflowContext::new(
            handle,
            generic_proj,
            Arc::new(AdapterRegistry::with_defaults()),
        );
        let generic_res = list_world_partition_assets(&generic_ctx)
            .await
            .expect("generic should return empty");
        assert!(!generic_res.is_unreal);
        assert!(generic_res.paths.is_empty());
    }

    #[tokio::test]
    async fn scopes_world_partition_assets_and_package_resolution_across_two_uproject_roots() {
        let dir = tempfile::TempDir::new().expect("tempdir should be created");
        let git = GitRunner::resolve_default(None)
            .await
            .expect("git should resolve");
        git.run(GitCommand::new("init").cwd(dir.path()).stage("test.init"))
            .await
            .expect("git init");
        git.run(
            GitCommand::new("config")
                .cwd(dir.path())
                .args(["user.name", "Test User"])
                .stage("test.cfg"),
        )
        .await
        .expect("git config user.name");
        git.run(
            GitCommand::new("config")
                .cwd(dir.path())
                .args(["user.email", "test@studio.dev"])
                .stage("test.cfg"),
        )
        .await
        .expect("git config user.email");

        // Two Unreal projects in the same Git repo with colliding relative external actor paths!
        let uproj_a = dir.path().join("GameA/GameA.uproject");
        let uproj_b = dir.path().join("GameB/GameB.uproject");
        let actor_a = dir
            .path()
            .join("GameA/Content/__ExternalActors__/Maps/Main/0/AA/Actor01.uasset");
        let actor_b = dir
            .path()
            .join("GameB/Content/__ExternalActors__/Maps/Main/0/AA/Actor01.uasset");
        let obj_b = dir
            .path()
            .join("GameB/Content/__ExternalObjects__/Maps/Main/0/BB/Obj01.uasset");

        for f in [&uproj_a, &uproj_b, &actor_a, &actor_b, &obj_b] {
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, b"{}").unwrap();
        }

        git.run(GitCommand::new("add").cwd(dir.path()).arg(".").stage("test.add"))
            .await
            .expect("git add");
        git.run(
            GitCommand::new("commit")
                .cwd(dir.path())
                .args(["-m", "two unreal projects"])
                .stage("test.commit"),
        )
        .await
        .expect("git commit");

        let pm = crate::project::ProjectManager::new();
        let handle = pm
            .open_project(crate::project::ProjectActorConfig {
                project_id: "proj-a".to_string(),
                repo_path: dir.path().to_path_buf(),
                git_dirs: None,
                git_runner: git,
                watcher: crate::project::FsWatcherConfig {
                    enabled: false,
                    ..crate::project::FsWatcherConfig::default()
                },
                poller: crate::project::RemotePollConfig {
                    interval: std::time::Duration::ZERO,
                    ..crate::project::RemotePollConfig::default()
                },
            })
            .await
            .expect("open_project");

        // Start a real localhost TCP plugin service and connect a mock Unreal Editor for GameA.
        let ipc_dir = tempfile::TempDir::new().expect("ipc tempdir");
        let mut svc_cfg = crate::ue_plugin::UePluginServiceConfig::ephemeral(false);
        svc_cfg.tcp.ipc_file_path = Some(ipc_dir.path().join("ipc.json"));
        let plugin_service = Arc::new(
            crate::ue_plugin::UePluginService::start(svc_cfg)
                .await
                .expect("plugin service start"),
        );
        let tcp_port = plugin_service.tcp_port();

        let plugin_task = tokio::spawn({
            let uproj_a_dir = dir.path().join("GameA");
            async move {
                use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
                let stream = tokio::net::TcpStream::connect(("127.0.0.1", tcp_port))
                    .await
                    .expect("connect to plugin tcp");
                let (reader, mut writer) = stream.into_split();
                let mut lines = BufReader::new(reader).lines();

                let hello = serde_json::json!({
                    "jsonrpc": "2.0",
                    "method": "hello",
                    "params": {
                        "protocolVersion": 1,
                        "projectName": "GameA",
                        "projectPath": uproj_a_dir.display().to_string(),
                        "ueVersion": "5.4",
                        "pid": 12345
                    }
                });
                writer
                    .write_all(format!("{hello}\n").as_bytes())
                    .await
                    .expect("write hello");
                writer.flush().await.expect("flush hello");

                if let Ok(Some(line)) = lines.next_line().await {
                    let req: serde_json::Value = serde_json::from_str(&line).expect("jsonrpc req");
                    let id = req.get("id").cloned().unwrap_or(serde_json::json!(1));
                    let resp = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "items": [
                                {
                                    "packagePath": "/Game/__ExternalActors__/Maps/Main/0/AA/Actor01",
                                    "actorLabel": "GameA_HeroSpawn",
                                    "assetClass": "PlayerStart",
                                    "outerMap": "/Game/Maps/Main"
                                }
                            ]
                        }
                    });
                    writer
                        .write_all(format!("{resp}\n").as_bytes())
                        .await
                        .expect("write resp");
                    writer.flush().await.expect("flush resp");
                }
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            }
        });

        let registry = Arc::new(AdapterRegistry::with_plugin_service(Arc::clone(
            &plugin_service,
        )));

        let mut proj_a = ProjectContext::new(dir.path()).with_project_file(&uproj_a);
        proj_a.project_id = "proj-a".to_string();
        proj_a.project_name = "GameA".to_string();
        proj_a.adapter_id = UNREAL_ADAPTER_ID.to_string();
        let ctx_a = WorkflowContext::new(handle.clone(), proj_a.clone(), Arc::clone(&registry));

        let mut proj_b = ProjectContext::new(dir.path()).with_project_file(&uproj_b);
        proj_b.project_id = "proj-b".to_string();
        proj_b.project_name = "GameB".to_string();
        proj_b.adapter_id = UNREAL_ADAPTER_ID.to_string();
        let ctx_b = WorkflowContext::new(handle, proj_b, Arc::clone(&registry));

        // Wait briefly for mock plugin `hello` to register.
        for _ in 0..40 {
            if registry
                .unreal_adapter()
                .unwrap()
                .plugin_connection_status(&proj_a)
                .connected
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        // 1. Asset enumeration is strictly scoped to each `.uproject` root!
        let assets_a = list_world_partition_assets(&ctx_a)
            .await
            .expect("list assets A");
        assert_eq!(
            assets_a.paths,
            vec!["GameA/Content/__ExternalActors__/Maps/Main/0/AA/Actor01.uasset".to_string()]
        );

        let assets_b = list_world_partition_assets(&ctx_b)
            .await
            .expect("list assets B");
        assert_eq!(
            assets_b.paths,
            vec![
                "GameB/Content/__ExternalActors__/Maps/Main/0/AA/Actor01.uasset".to_string(),
                "GameB/Content/__ExternalObjects__/Maps/Main/0/BB/Obj01.uasset".to_string(),
            ]
        );

        // 2. Metadata resolution for GameA MUST NOT attach GameA's label to GameB's colliding path!
        let labels_a = get_world_partition_labels(
            &ctx_a,
            &WorldPartitionLabelsRequest {
                project_id: "proj-a".to_string(),
                paths: vec![
                    "GameA/Content/__ExternalActors__/Maps/Main/0/AA/Actor01.uasset".to_string(),
                    "GameB/Content/__ExternalActors__/Maps/Main/0/AA/Actor01.uasset".to_string(),
                ],
            },
        )
        .await
        .expect("get_world_partition_labels A");
        assert!(labels_a.plugin_connected);
        assert_eq!(labels_a.items.len(), 1);
        assert_eq!(
            labels_a.items[0].path,
            "GameA/Content/__ExternalActors__/Maps/Main/0/AA/Actor01.uasset"
        );
        assert_eq!(labels_a.items[0].actor_label.as_deref(), Some("GameA_HeroSpawn"));

        let _ = plugin_task.await;
    }
}
