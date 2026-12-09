//! Dashboard summary, repo-local identity/remote editing, trusted repository per-invocation
//! `safe.directory` storage, EngineAdapter quick actions, live `ProjectUpdateEvent`, and
//! cancellable streaming Zero-Stash Pull ("Update from Server") workflows
//! (`docs/SPECIFICATION.md` §§4, 6, 9).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri_specta::Event;

use crate::adapter::{AdapterAfterUpdateHook, AdapterEditorGuard, EngineAction};
use crate::config::atomic::write_json_atomic;
use crate::config::load_repo_config;
use crate::error::{redact_secrets, AppError, ErrorCategory, TechnicalDetails};
use crate::git::{
    BranchHeader, CancellationToken, CommitInfo, GitCommand, GitProgress, GitRunner,
    ProgressCallback, StatusKind,
};
use crate::project::poller::{validate_remote_name, DEFAULT_REMOTE_NAME};
use crate::project::{BackgroundOperation, MutationContentionPolicy, MutationOperation};
use crate::tx::journal::utc_rfc3339_now;
use crate::tx::{
    execute_transaction, finalize_transaction, inspect_recovery_state, list_conflicts,
    read_journal, ConflictPhase, EditorGuard, FinalizedTransaction, PreflightOptions,
    RecoveryState, SnapshotRequest, TransactionJournal, TransactionOperation, TransactionState,
    TransactionStepResult,
};
use crate::ue_plugin::{PluginConnectionStatus, UePluginService};
use crate::workflows::commit_revert::WorkflowContext;
use crate::workflows::lfs_locks::resolve_effective_lfs_policy;

/// Filename inside `<AppData>/GitQuay/` storing user-trusted repository directories passed
/// per-invocation via `-c safe.directory=<path>` (never mutating global `~/.gitconfig`).
pub const TRUSTED_REPOS_FILENAME: &str = "trusted_repos.json";

// ---------------------------------------------------------------------------
// Per-Operation Cancellation Registry (Operation Drawer Stop button)
// ---------------------------------------------------------------------------

/// Tracks active cancellable operations by their `operation_id` so the Operation Drawer's
/// **Stop** button cancels only the selected operation during its cancellable phase.
#[derive(Debug, Default)]
pub struct OperationCancelRegistry {
    tokens: Mutex<HashMap<String, CancellationToken>>,
}

impl OperationCancelRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new [`CancellationToken`] for `operation_id` and returns an RAII guard
    /// that removes it automatically when the cancellable phase ends or drops.
    pub fn register(self: &Arc<Self>, operation_id: impl Into<String>) -> OperationCancelGuard {
        let operation_id = operation_id.into();
        let token = CancellationToken::new();
        self.tokens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(operation_id.clone(), token.clone());
        OperationCancelGuard {
            registry: Arc::clone(self),
            operation_id,
            token,
            active: true,
        }
    }

    /// Cancels a single active cancellable operation by `operation_id`.
    /// Returns `true` if a matching cancellable operation was found and signaled.
    ///
    /// Both removal and `tok.cancel()` execute under `self.tokens` so a concurrent
    /// [`OperationCancelGuard::finish_cancellable_phase`] can never observe an uncancelled
    /// token after `cancel()` returned `true`.
    pub fn cancel(&self, operation_id: &str) -> bool {
        let mut map = self.tokens.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(tok) = map.remove(operation_id) {
            tok.cancel();
            true
        } else {
            false
        }
    }

    /// Cancels all registered cancellable operations (used during graceful app shutdown).
    pub fn cancel_all(&self) {
        let mut map = self.tokens.lock().unwrap_or_else(|p| p.into_inner());
        for (_, tok) in map.drain() {
            tok.cancel();
        }
    }

    fn finish_and_check_cancelled(&self, operation_id: &str, token: &CancellationToken) -> bool {
        let mut map = self.tokens.lock().unwrap_or_else(|p| p.into_inner());
        map.remove(operation_id);
        token.is_cancelled()
    }

    fn unregister(&self, operation_id: &str) {
        self.tokens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(operation_id);
    }
}

/// RAII guard unregistering an operation from [`OperationCancelRegistry`] when its
/// cancellable phase finishes or is dropped.
pub struct OperationCancelGuard {
    registry: Arc<OperationCancelRegistry>,
    operation_id: String,
    token: CancellationToken,
    active: bool,
}

impl OperationCancelGuard {
    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }

    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    /// Atomically exits the cancellable phase under the registry lock and reports whether
    /// cancellation was signaled before exiting.
    pub fn finish_cancellable_phase(mut self) -> bool {
        self.active = false;
        self.registry
            .finish_and_check_cancelled(&self.operation_id, &self.token)
    }
}

impl Drop for OperationCancelGuard {
    fn drop(&mut self) {
        if self.active {
            self.registry.unregister(&self.operation_id);
        }
    }
}

/// Outcome returned by [`crate::commands::cancel_operation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CancelOperationResult {
    pub operation_id: String,
    pub cancelled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

// ---------------------------------------------------------------------------
// Per-Invocation Trusted Repository Store (`safe.directory`, Zero Host Pollution)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrustedReposFile {
    #[serde(default = "default_trusted_version")]
    version: u32,
    #[serde(default)]
    directories: Vec<String>,
}

fn default_trusted_version() -> u32 {
    1
}

/// Strips Windows extended-length prefixes (`//?/` and `//?/UNC/`) while preserving UNC
/// network-share roots (`//server/share/...`) and drive-letter paths (`C:/...`), using
/// UTF-8 boundary-safe slicing so Unicode paths like `//?/D:/Проекты/Game` never panic.
pub(crate) fn strip_windows_extended_prefix(path: &str) -> String {
    let mut normalized = path.replace('\\', "/");
    // Handle `//?/UNC/server/share/...` (case-insensitive `UNC`) -> `//server/share/...`.
    if let Some(after_prefix) = normalized.strip_prefix("//?/") {
        if let Some(unc_rest) = after_prefix
            .get(..4)
            .filter(|head| head.eq_ignore_ascii_case("unc/"))
            .and_then(|_| after_prefix.get(4..))
        {
            normalized = format!("//{unc_rest}");
        } else {
            normalized = after_prefix.to_string();
        }
    }
    while normalized.len() > 2 && normalized.ends_with('/') && !normalized.ends_with(":/") {
        normalized.pop();
    }
    normalized
}

/// Normalizes a repository directory path for Git's `-c safe.directory=<path>` matching.
pub fn normalize_safe_directory_path(raw: &str, stage: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_control())
    {
        return Err(AppError::invalid_input(
            stage,
            "Repository path must be a valid non-empty directory path.",
        ));
    }

    let path = PathBuf::from(trimmed);
    let resolved = fs::canonicalize(&path)
        .or_else(|_| std::path::absolute(&path))
        .unwrap_or(path);
    Ok(strip_windows_extended_prefix(&resolved.to_string_lossy()))
}

/// Loads GitQuay's app-local trusted repositories list (`<app_dir>/trusted_repos.json`).
pub fn load_trusted_directories(app_dir: &Path) -> Result<Vec<String>, AppError> {
    let path = app_dir.join(TRUSTED_REPOS_FILENAME);
    let raw = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(AppError::io(
                "config.trusted_repos.read",
                format!("Failed to read trusted repositories '{}': {err}", path.display()),
                Some(path.display().to_string()),
            ));
        }
    };
    let parsed: TrustedReposFile = serde_json::from_str(&raw).map_err(|err| {
        AppError::new(
            ErrorCategory::InvalidInput,
            "config.trusted_repos.parse",
            "Invalid Trusted Repositories File",
            format!("Could not parse '{}': {err}", path.display()),
            TechnicalDetails::new().with_file_path(path.display().to_string()),
            Vec::new(),
            true,
        )
    })?;
    Ok(parsed.directories)
}

/// Persists `repo_path` in `<app_dir>/trusted_repos.json` and updates the live shared
/// `trusted_directories` list so every subsequent Git invocation passes `-c safe.directory=<path>`
/// without ever mutating global `~/.gitconfig`.
pub fn add_trusted_directory(
    app_dir: &Path,
    live_dirs: &Arc<RwLock<Vec<String>>>,
    repo_path: &str,
) -> Result<Vec<String>, AppError> {
    let normalized = normalize_safe_directory_path(repo_path, "recovery.trust_repository")?;
    let mut dirs = load_trusted_directories(app_dir)?;
    let already_present = dirs.iter().any(|existing| {
        #[cfg(windows)]
        {
            existing.eq_ignore_ascii_case(&normalized)
        }
        #[cfg(not(windows))]
        {
            existing == &normalized
        }
    });
    if !already_present {
        dirs.push(normalized);
        let file = TrustedReposFile {
            version: 1,
            directories: dirs.clone(),
        };
        write_json_atomic(
            &app_dir.join(TRUSTED_REPOS_FILENAME),
            &file,
            "config.trusted_repos.write",
        )?;
    }

    *live_dirs.write().unwrap_or_else(|p| p.into_inner()) = dirs.clone();
    Ok(dirs)
}

// ---------------------------------------------------------------------------
// Live Project & Plugin Update Event (Automatic Workspace Refresh)
// ---------------------------------------------------------------------------

/// High-level change category emitted when a project's live state updates in the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProjectUpdateKind {
    FsChanged,
    RemotePolled,
    RemoteUpdated,
    MutationFinished,
    PluginStatusChanged,
}

/// Real-time notification emitted to the frontend whenever a background remote poll,
/// filesystem change, mutation completion, or `GitQuayEditorPlugin` session event occurs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUpdateEvent {
    /// Originating project ID, or `None` when a global plugin connection status changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub kind: ProjectUpdateKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online: Option<bool>,
}

/// Callback sink receiving live [`ProjectUpdateEvent`] notifications.
pub type ProjectUpdateSink = Arc<dyn Fn(ProjectUpdateEvent) + Send + Sync>;

// ---------------------------------------------------------------------------
// Streaming Operation Progress Event (Operation Drawer)
// ---------------------------------------------------------------------------

/// Lifecycle state of a tracked operation displayed in the Operation Progress & Diagnostics Drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OperationStatus {
    Running,
    Completed,
    Cancelled,
    Failed,
}

/// Real-time streaming progress and diagnostic log event emitted to the Operation Drawer.
///
/// Every user-facing or diagnostic string is redacted via [`redact_secrets`] before emission.
/// App-owned titles, phases, and messages also carry optional `*_key` + `message_params` fields
/// so the frontend renders fully localized EN/RU copy while preserving raw Git output in `log_line`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct OperationProgressEvent {
    pub operation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_key: Option<String>,
    pub stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_key: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub message_params: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_line: Option<String>,
    pub cancellable: bool,
    pub status: OperationStatus,
    pub timestamp: String,
}

impl OperationProgressEvent {
    /// Returns a copy with all free-text fields sanitized via [`redact_secrets`].
    pub fn sanitize(mut self) -> Self {
        self.title = redact_secrets(&self.title);
        self.phase = self.phase.map(|s| redact_secrets(&s));
        self.message = self.message.map(|s| redact_secrets(&s));
        self.log_line = self.log_line.map(|s| redact_secrets(&s));
        for val in self.message_params.values_mut() {
            *val = redact_secrets(val);
        }
        self
    }
}

/// Callback sink receiving live [`OperationProgressEvent`] updates.
pub type OperationProgressSink = Arc<dyn Fn(OperationProgressEvent) + Send + Sync>;

// ---------------------------------------------------------------------------
// Public DTOs (tauri-specta typed IPC contracts)
// ---------------------------------------------------------------------------

/// Aggregated dashboard summary for a single GitQuay project (`docs/SPECIFICATION.md` §9.1–9.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDashboardResponse {
    pub project_id: String,
    pub project_name: String,
    pub repo_path: String,
    pub adapter_id: String,
    pub adapter_display_name: String,
    pub branch: BranchHeader,
    pub modified_count: u32,
    pub staged_count: u32,
    pub unstaged_count: u32,
    pub untracked_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_commit: Option<CommitInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online: Option<bool>,
    pub plugin_status: PluginConnectionStatus,
    pub adapter_actions: Vec<EngineAction>,
    pub recovery: RecoveryState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_transaction: Option<TransactionJournal>,
    pub conflicts_count: u32,
    pub lfs_locks_enabled: bool,
}

/// Request payload for updating repo-local `user.email` (and optionally `user.name`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRepoIdentityRequest {
    pub project_id: String,
    pub user_email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
}

/// Outcome returned by [`update_repo_identity`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RepoIdentityResponse {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_email: Option<String>,
}

/// Request payload for updating a repository remote's URL (`git remote set-url`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRepoRemoteUrlRequest {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_name: Option<String>,
    pub remote_url: String,
}

/// Outcome returned by [`update_repo_remote_url`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RepoRemoteUrlResponse {
    pub project_id: String,
    pub remote_name: String,
    pub remote_url: String,
}

/// Request payload for executing a Zero-Stash transactional Pull ("Update from Server").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PullFromServerRequest {
    pub project_id: String,
    /// Optional operation ID used to correlate streamed [`OperationProgressEvent`]s and Stop requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    /// When `true` (default), fetches from the configured remote before starting the Zero-Stash merge.
    #[serde(default = "default_true")]
    pub fetch_first: bool,
    /// When `true`, automatically finalizes a conflict-free `READY_TO_REVIEW` transaction.
    /// Defaults to `false` so the user can review incoming changes or click Apply.
    #[serde(default)]
    pub auto_finalize: bool,
    /// Allows explicitly overriding `EngineAdapter::is_editor_running` when `true`.
    #[serde(default)]
    pub allow_while_editor_running: bool,
}

fn default_true() -> bool {
    true
}

/// Outcome returned by [`pull_from_server`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PullFromServerResult {
    pub project_id: String,
    pub up_to_date: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_commit: Option<String>,
    pub finalized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<TransactionStepResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalized_result: Option<FinalizedTransaction>,
}

// ---------------------------------------------------------------------------
// Workflow entry points (dual-lane isolated)
// ---------------------------------------------------------------------------

/// Collects a full read-only Dashboard summary for `ctx` on the Background Read-Only Lane.
pub async fn get_project_dashboard(
    ctx: &WorkflowContext,
    plugin_service: Option<&UePluginService>,
) -> Result<ProjectDashboardResponse, AppError> {
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let project_id = ctx.handle.project_id().to_string();
    let project_name = ctx.project.project_name.clone();
    let adapter = ctx.adapter();
    let adapter_id = adapter.id().to_string();
    let adapter_display_name = adapter.display_name().to_string();
    let adapter_actions = adapter.toolbar_actions(&ctx.project);
    let online = ctx.handle.last_online();
    let repo_cfg = load_repo_config(&repo_path, &git_dir).ok();
    let lfs_locks_enabled = resolve_effective_lfs_policy(
        repo_cfg.as_ref().and_then(|c| c.config.lfs_locks.as_ref()),
        &ctx.project.settings,
    )
    .enabled;
    let plugin_status = plugin_service
        .map(|svc| {
            svc.connection_status_for_project(
                &ctx.project.project_path,
                ctx.project.project_file.as_deref(),
            )
        })
        .unwrap_or_else(PluginConnectionStatus::disconnected);

    ctx.handle
        .run_background(BackgroundOperation::Status, move |cancel| async move {
            let status = git.status(&repo_path, Some(cancel.clone())).await?;
            let mut staged_count = 0u32;
            let mut unstaged_count = 0u32;
            let mut untracked_count = 0u32;
            let mut modified_count = 0u32;

            for entry in &status.entries {
                if entry.kind == StatusKind::Ignored {
                    continue;
                }
                modified_count = modified_count.saturating_add(1);
                if entry.kind == StatusKind::Untracked {
                    untracked_count = untracked_count.saturating_add(1);
                } else {
                    if entry.index_status != '.' {
                        staged_count = staged_count.saturating_add(1);
                    }
                    if entry.worktree_status != '.' {
                        unstaged_count = unstaged_count.saturating_add(1);
                    }
                }
            }

            let last_commit = if status.branch.initial || status.branch.oid.is_none() {
                None
            } else {
                git.log_first_parent(&repo_path, 1, Some(cancel.clone()))
                    .await
                    .ok()
                    .and_then(|mut commits| commits.drain(..).next())
            };

            let user_name =
                read_git_config_key(&git, &repo_path, "user.name", false, Some(cancel.clone()))
                    .await?;
            let user_email =
                read_git_config_key(&git, &repo_path, "user.email", false, Some(cancel.clone()))
                    .await?;

            let remote_name = resolve_primary_remote(
                &git,
                &repo_path,
                status.branch.head.as_deref(),
                Some(cancel.clone()),
            )
            .await?;

            let remote_url = match remote_name.as_deref() {
                Some(name) => {
                    read_configured_remote_url(&git, &repo_path, name, Some(cancel.clone())).await?
                }
                None => None,
            };

            let recovery = inspect_recovery_state(&git, &repo_path, Some(cancel.clone())).await?;
            let active_transaction = read_journal(&git_dir)?;
            let conflicts_count = match active_transaction
                .as_ref()
                .and_then(|j| ConflictPhase::from_tx_state(j.state))
            {
                Some(phase) => list_conflicts(&git, &repo_path, phase, Some(cancel))
                    .await?
                    .len() as u32,
                None => 0,
            };

            Ok(ProjectDashboardResponse {
                project_id,
                project_name,
                repo_path: repo_path.display().to_string(),
                adapter_id,
                adapter_display_name,
                branch: status.branch,
                modified_count,
                staged_count,
                unstaged_count,
                untracked_count,
                last_commit,
                user_name,
                user_email,
                remote_name,
                remote_url,
                online,
                plugin_status,
                adapter_actions,
                recovery,
                active_transaction,
                conflicts_count,
                lfs_locks_enabled,
            })
        })
        .await
}

/// Updates repository-local `user.email` (and optionally `user.name`) strictly via
/// `git config --local` (never touching global `~/.gitconfig`).
pub async fn update_repo_identity(
    ctx: &WorkflowContext,
    request: &UpdateRepoIdentityRequest,
) -> Result<RepoIdentityResponse, AppError> {
    let email = request.user_email.trim().to_string();
    if email.is_empty() || email.contains('\n') || email.contains('\r') || !email.contains('@') {
        return Err(AppError::invalid_input(
            "dashboard.identity.validate",
            "Enter a valid email address (for example, dev@example.com).",
        ));
    }

    let user_name = match request.user_name.as_deref().map(str::trim) {
        Some("") => None,
        Some(name) => {
            if name.contains('\n') || name.contains('\r') {
                return Err(AppError::invalid_input(
                    "dashboard.identity.validate",
                    "User name must be a single line.",
                ));
            }
            Some(name.to_string())
        }
        None => None,
    };

    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_mutation(
            MutationOperation::UpdateFavorites,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git = ctx.handle.git_runner();

                git.run(
                    GitCommand::new("config")
                        .cwd(repo_path)
                        .args(["--local", "user.email", &email])
                        .stage("dashboard.identity.set_email"),
                )
                .await?;

                if let Some(ref name) = user_name {
                    git.run(
                        GitCommand::new("config")
                            .cwd(repo_path)
                            .args(["--local", "user.name", name])
                            .stage("dashboard.identity.set_name"),
                    )
                    .await?;
                }

                let resolved_name =
                    read_git_config_key(git, repo_path, "user.name", false, None).await?;
                let resolved_email =
                    read_git_config_key(git, repo_path, "user.email", false, None).await?;

                Ok(RepoIdentityResponse {
                    project_id,
                    user_name: resolved_name,
                    user_email: resolved_email,
                })
            },
        )
        .await
}

/// Updates a repository's remote URL strictly inside the repository's local `.git/config`.
///
/// Allows valid local filesystem paths containing spaces while rejecting empty values,
/// option-injection prefixes (`-`), and control characters.
pub async fn update_repo_remote_url(
    ctx: &WorkflowContext,
    request: &UpdateRepoRemoteUrlRequest,
) -> Result<RepoRemoteUrlResponse, AppError> {
    let remote_url = request.remote_url.trim().to_string();
    if remote_url.is_empty()
        || remote_url.starts_with('-')
        || remote_url.chars().any(|c| c.is_control())
    {
        return Err(AppError::invalid_input(
            "dashboard.remote.validate",
            "Enter a valid Git remote URL or local repository path without control characters.",
        ));
    }

    let remote_name = request
        .remote_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_REMOTE_NAME)
        .to_string();
    validate_remote_name(&remote_name, "dashboard.remote.validate")?;

    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_mutation(
            MutationOperation::UpdateFavorites,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git = ctx.handle.git_runner();

                let existing =
                    read_configured_remote_url(git, repo_path, &remote_name, None).await?;
                if existing.is_some() {
                    git.run(
                        GitCommand::new("remote")
                            .cwd(repo_path)
                            .args(["set-url", "--", &remote_name, &remote_url])
                            .stage("dashboard.remote.set_url"),
                    )
                    .await?;
                } else {
                    git.run(
                        GitCommand::new("remote")
                            .cwd(repo_path)
                            .args(["add", "--", &remote_name, &remote_url])
                            .stage("dashboard.remote.add"),
                    )
                    .await?;
                }

                Ok(RepoRemoteUrlResponse {
                    project_id,
                    remote_name,
                    remote_url,
                })
            },
        )
        .await
}

/// Executes an [`EngineAction`] exposed by the project's registered `EngineAdapter`.
pub async fn execute_adapter_action(
    ctx: &WorkflowContext,
    action_id: &str,
) -> Result<(), AppError> {
    let action_id = action_id.trim();
    if action_id.is_empty() {
        return Err(AppError::invalid_input(
            "adapter.action.validate",
            "Adapter action ID must not be empty.",
        ));
    }

    let adapter = ctx.adapter();
    let action = adapter
        .toolbar_actions(&ctx.project)
        .into_iter()
        .find(|a| a.id == action_id)
        .ok_or_else(|| {
            AppError::invalid_input(
                "adapter.action.unknown",
                format!(
                    "Action '{action_id}' is not supported by adapter '{}'.",
                    adapter.id()
                ),
            )
        })?;

    if !action.enabled {
        let reason = action
            .disabled_reason
            .unwrap_or_else(|| format!("Action '{}' is currently unavailable.", action.label));
        return Err(AppError::invalid_input("adapter.action.disabled", reason));
    }

    let project_ctx = ctx.project.clone();
    let action_id_owned = action_id.to_string();

    if action.requires_mutation_lane {
        ctx.handle
            .run_mutation(
                MutationOperation::Build,
                MutationContentionPolicy::Reject,
                || async move { adapter.execute_action(&project_ctx, &action_id_owned).await },
            )
            .await
    } else {
        adapter.execute_action(&project_ctx, &action_id_owned).await
    }
}

/// Executes a Zero-Stash transactional Pull ("Update from Server") with:
/// - Real targeted per-operation cancellation during the prepare/fetch phase via `cancel_registry`
/// - Secret-redacted [`OperationProgressEvent`] emission with localization keys
/// - Accurate Git upstream & remote resolution (supporting remotes with `/` and local-branch upstreams)
/// - Zero `git stash` usage
pub async fn pull_from_server(
    ctx: &WorkflowContext,
    request: &PullFromServerRequest,
    progress_sink: Option<OperationProgressSink>,
    cancel_registry: Option<Arc<OperationCancelRegistry>>,
) -> Result<PullFromServerResult, AppError> {
    let project_id = ctx.handle.project_id().to_string();
    let operation_id = request
        .operation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("pull-{}-{}", project_id, utc_rfc3339_now()));
    let fetch_first = request.fetch_first;
    let auto_finalize = request.auto_finalize;
    let allow_while_editor_running = request.allow_while_editor_running;
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();

    let registry = cancel_registry.unwrap_or_else(|| Arc::new(OperationCancelRegistry::new()));
    let cancel_guard = registry.register(operation_id.clone());
    let cancel_token = cancel_guard.token();

    let emit_event = {
        let sink = progress_sink.clone();
        let op_id = operation_id.clone();
        let pid = project_id.clone();
        move |stage: &str,
              phase: Option<&str>,
              phase_key: Option<&str>,
              percent: Option<u8>,
              message: Option<String>,
              message_key: Option<&str>,
              message_params: BTreeMap<String, String>,
              log_line: Option<String>,
              cancellable: bool,
              status: OperationStatus| {
            if let Some(ref s) = sink {
                s(OperationProgressEvent {
                    operation_id: op_id.clone(),
                    project_id: Some(pid.clone()),
                    title: "Update from Server".to_string(),
                    title_key: Some("op.pull".to_string()),
                    stage: stage.to_string(),
                    phase: phase.map(ToOwned::to_owned),
                    phase_key: phase_key.map(ToOwned::to_owned),
                    percent,
                    message,
                    message_key: message_key.map(ToOwned::to_owned),
                    message_params,
                    log_line,
                    cancellable,
                    status,
                    timestamp: utc_rfc3339_now(),
                }
                .sanitize());
            }
        }
    };

    emit_event(
        "pull.prepare",
        Some("Preparing"),
        Some("phase.preparing"),
        Some(5),
        Some("Inspecting branch and upstream tracking status...".to_string()),
        Some("msg.pull.preparing"),
        BTreeMap::new(),
        Some("Starting Zero-Stash Update from Server...".to_string()),
        true,
        OperationStatus::Running,
    );

    let inner_sink = progress_sink.clone();
    let inner_op_id = operation_id.clone();
    let inner_project_id = project_id.clone();

    let outcome: Result<PullFromServerResult, AppError> = ctx
        .handle
        .run_mutation(
            MutationOperation::Pull,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git = ctx.handle.git_runner();

                let status = git.status(repo_path, Some(cancel_token.clone())).await?;
                let head_oid = status.branch.oid.clone().ok_or_else(|| {
                    AppError::invalid_input(
                        "pull.unborn_head",
                        "Cannot update from server on a branch with no commits yet.",
                    )
                })?;

                let current_branch = status.branch.head.as_deref().ok_or_else(|| {
                    AppError::invalid_input(
                        "pull.detached_head",
                        "Cannot update from server while HEAD is detached.",
                    )
                })?;

                // Resolve configured upstream remote BEFORE fetching so a branch with valid
                // tracking config (`branch.<name>.remote` + `.merge`) whose local tracking ref
                // was pruned can restore its tracking ref via `git fetch` first.
                let tracking_cfg = resolve_branch_tracking_config(
                    git,
                    repo_path,
                    current_branch,
                    Some(cancel_token.clone()),
                )
                .await?;

                if fetch_first {
                    if let Some(ref remote_name) = tracking_cfg.remote_name {
                        let mut params = BTreeMap::new();
                        params.insert("remote".to_string(), remote_name.clone());
                        emit_event(
                            "pull.fetch",
                            Some("Fetching"),
                            Some("phase.fetching"),
                            Some(20),
                            Some(format!("Fetching latest commits from '{remote_name}'...")),
                            Some("msg.pull.fetching"),
                            params,
                            Some(format!("git fetch --progress -- {remote_name}")),
                            true,
                            OperationStatus::Running,
                        );

                        let fetch_progress_cb: Option<ProgressCallback> =
                            inner_sink.clone().map(|sink| {
                                let op_id = inner_op_id.clone();
                                let pid = inner_project_id.clone();
                                Arc::new(move |prog: GitProgress| {
                                    let scaled = prog.percent.map(|p| {
                                        20u8.saturating_add((p.min(100) as u16 * 40 / 100) as u8)
                                    });
                                    let sanitized_raw = redact_secrets(&prog.raw);
                                    let sanitized_phase = redact_secrets(&prog.phase);
                                    sink(
                                        OperationProgressEvent {
                                            operation_id: op_id.clone(),
                                            project_id: Some(pid.clone()),
                                            title: "Update from Server".to_string(),
                                            title_key: Some("op.pull".to_string()),
                                            stage: "pull.fetch".to_string(),
                                            phase: Some(sanitized_phase),
                                            phase_key: Some("phase.fetching".to_string()),
                                            percent: scaled,
                                            message: Some(sanitized_raw.clone()),
                                            message_key: None,
                                            message_params: BTreeMap::new(),
                                            log_line: Some(sanitized_raw),
                                            cancellable: true,
                                            status: OperationStatus::Running,
                                            timestamp: utc_rfc3339_now(),
                                        }
                                        .sanitize(),
                                    );
                                }) as ProgressCallback
                            });

                        let mut fetch_cmd = GitCommand::new("fetch")
                            .cwd(repo_path)
                            .args(["--progress", "--", remote_name])
                            .stage("pull.fetch")
                            .cancel_token(cancel_token.clone());
                        if let Some(cb) = fetch_progress_cb {
                            fetch_cmd = fetch_cmd.on_progress(cb);
                        }
                        git.run(fetch_cmd).await?;
                    }
                }

                // Now resolve the fully qualified upstream ref & commit AFTER fetch has had a
                // chance to restore any pruned/missing local tracking ref.
                let upstream_info = resolve_upstream_target_after_fetch(
                    git,
                    repo_path,
                    &tracking_cfg,
                    Some(cancel_token.clone()),
                )
                .await?;

                let target_commit = git
                    .run(
                        GitCommand::new("rev-parse")
                            .cwd(repo_path)
                            .args([
                                "--verify",
                                &format!("{}^{{commit}}", upstream_info.full_upstream_ref),
                            ])
                            .stage("pull.resolve_upstream")
                            .cancel_token(cancel_token.clone()),
                    )
                    .await?
                    .stdout_str()
                    .trim()
                    .to_string();

                let counts = git
                    .ahead_behind(
                        repo_path,
                        "HEAD",
                        &upstream_info.full_upstream_ref,
                        Some(cancel_token.clone()),
                    )
                    .await
                    .ok();

                // Leave the cancellable phase BEFORE checking up-to-date / mutating the worktree.
                if cancel_guard.finish_cancellable_phase() {
                    return Err(AppError::new(
                        ErrorCategory::Cancelled,
                        "pull.cancelled",
                        "Update Cancelled",
                        "Update from Server was cancelled before modifying the working tree.",
                        TechnicalDetails::default(),
                        Vec::new(),
                        true,
                    ));
                }

                if target_commit == head_oid || counts.is_some_and(|ab| ab.behind == 0) {
                    emit_event(
                        "pull.done",
                        Some("Up to date"),
                        Some("phase.up_to_date"),
                        Some(100),
                        Some("Repository is already up to date with server.".to_string()),
                        Some("msg.pull.up_to_date"),
                        BTreeMap::new(),
                        Some("Already up to date.".to_string()),
                        false,
                        OperationStatus::Completed,
                    );
                    return Ok(PullFromServerResult {
                        project_id: inner_project_id.clone(),
                        up_to_date: true,
                        target_ref: Some(upstream_info.display_upstream),
                        target_commit: Some(target_commit),
                        finalized: true,
                        step: None,
                        finalized_result: None,
                    });
                }

                let mut merge_params = BTreeMap::new();
                merge_params.insert("upstream".to_string(), upstream_info.display_upstream.clone());
                emit_event(
                    "pull.transaction",
                    Some("Merging"),
                    Some("phase.merging"),
                    Some(70),
                    Some(format!(
                        "Applying Zero-Stash transactional pull from '{}'...",
                        upstream_info.display_upstream
                    )),
                    Some("msg.pull.merging"),
                    merge_params,
                    Some(format!(
                        "Snapshotting worktree and merging {} ({target_commit})",
                        upstream_info.full_upstream_ref
                    )),
                    false,
                    OperationStatus::Running,
                );

                let snapshot_req = SnapshotRequest {
                    operation: TransactionOperation::Pull,
                    target_ref: upstream_info.full_upstream_ref.clone(),
                    target_commit: target_commit.clone(),
                };
                let editor_guard = (!allow_while_editor_running)
                    .then(|| AdapterEditorGuard::new(Arc::clone(&adapter), project_ctx.clone()));
                let preflight_opts = PreflightOptions {
                    editor_guard: editor_guard.as_ref().map(|g| g as &dyn EditorGuard),
                    cancel: None,
                };

                let step = execute_transaction(git, repo_path, &snapshot_req, preflight_opts).await?;

                let (finalized, finalized_result) = if auto_finalize
                    && step.journal.state == TransactionState::ReadyToReview
                    && step.conflicts.is_empty()
                {
                    emit_event(
                        "pull.finalize",
                        Some("Finalizing"),
                        Some("phase.finalizing"),
                        Some(90),
                        Some("Finalizing update and cleaning up transaction refs...".to_string()),
                        Some("msg.pull.finalizing"),
                        BTreeMap::new(),
                        Some("Finalizing clean Zero-Stash update.".to_string()),
                        false,
                        OperationStatus::Running,
                    );
                    let hook = AdapterAfterUpdateHook::new(Arc::clone(&adapter), project_ctx.clone());
                    let fin = finalize_transaction(
                        git,
                        repo_path,
                        &step.journal.id,
                        Some(&hook),
                        None,
                    )
                    .await?;
                    (true, Some(fin))
                } else {
                    (false, None)
                };

                let (final_msg, final_key, mut final_params) = if !step.conflicts.is_empty() {
                    let mut p = BTreeMap::new();
                    p.insert("count".to_string(), step.conflicts.len().to_string());
                    (
                        format!(
                            "Update paused with {} conflict(s) awaiting resolution.",
                            step.conflicts.len()
                        ),
                        "msg.pull.conflicts",
                        p,
                    )
                } else if finalized {
                    (
                        "Update from server applied cleanly.".to_string(),
                        "msg.pull.applied",
                        BTreeMap::new(),
                    )
                } else {
                    (
                        "Update ready to review — click Apply or Cancel & Rollback.".to_string(),
                        "msg.pull.ready_to_review",
                        BTreeMap::new(),
                    )
                };

                emit_event(
                    "pull.done",
                    Some("Completed"),
                    Some("phase.completed"),
                    Some(100),
                    Some(final_msg.clone()),
                    Some(final_key),
                    std::mem::take(&mut final_params),
                    Some(final_msg),
                    false,
                    OperationStatus::Completed,
                );

                Ok(PullFromServerResult {
                    project_id: inner_project_id.clone(),
                    up_to_date: false,
                    target_ref: Some(upstream_info.display_upstream),
                    target_commit: Some(target_commit),
                    finalized,
                    step: Some(step),
                    finalized_result,
                })
            },
        )
        .await;

    if let Err(ref err) = outcome {
        if let Some(ref s) = progress_sink {
            let cancelled = err.category == ErrorCategory::Cancelled;
            s(OperationProgressEvent {
                operation_id,
                project_id: Some(project_id),
                title: "Update from Server".to_string(),
                title_key: Some("op.pull".to_string()),
                stage: err.stage.clone(),
                phase: Some(if cancelled { "Cancelled" } else { "Failed" }.to_string()),
                phase_key: Some(
                    if cancelled {
                        "phase.cancelled"
                    } else {
                        "phase.failed"
                    }
                    .to_string(),
                ),
                percent: None,
                message: Some(err.message.clone()),
                message_key: cancelled.then(|| "msg.pull.cancelled".to_string()),
                message_params: BTreeMap::new(),
                log_line: Some(format!("[{}] {}", err.stage, err.message)),
                cancellable: false,
                status: if cancelled {
                    OperationStatus::Cancelled
                } else {
                    OperationStatus::Failed
                },
                timestamp: utc_rfc3339_now(),
            }
            .sanitize());
        }
    }

    outcome
}

// ---------------------------------------------------------------------------
// Internal helpers (exact Git plumbing, no string splitting on remote names)
// ---------------------------------------------------------------------------

pub(crate) struct BranchTrackingConfig {
    /// Configured remote name (e.g. `"origin"` or `"team/origin"`), or `None` when tracking
    /// another local branch (`branch.<name>.remote == "."`).
    remote_name: Option<String>,
    /// Configured `branch.<name>.merge` value (e.g. `"refs/heads/main"`), if present.
    merge_ref: Option<String>,
}

struct ResolvedUpstream {
    /// Fully qualified upstream ref resolved via `git rev-parse --symbolic-full-name @{upstream}`.
    full_upstream_ref: String,
    /// Abbreviated display ref resolved via `git rev-parse --abbrev-ref @{upstream}`.
    display_upstream: String,
}

/// Resolves the branch's upstream tracking configuration (`branch.<name>.remote` and `.merge`)
/// BEFORE fetching, without requiring the local remote-tracking ref to exist yet.
///
/// Propagates cancellation and other structured Git/I/O errors instead of masking them as
/// `pull.no_upstream`; only an absent config key (`git config --get` exit code 1 with empty stderr)
/// is treated as missing upstream configuration.
pub(crate) async fn resolve_branch_tracking_config(
    git: &GitRunner,
    repo_path: &Path,
    current_branch: &str,
    cancel: Option<CancellationToken>,
) -> Result<BranchTrackingConfig, AppError> {
    let remote_key = format!("branch.{current_branch}.remote");
    let merge_key = format!("branch.{current_branch}.merge");
    let configured_remote =
        read_git_config_key(git, repo_path, &remote_key, false, cancel.clone()).await?;
    let configured_merge =
        read_git_config_key(git, repo_path, &merge_key, false, cancel.clone()).await?;

    if configured_remote.is_none() || configured_merge.is_none() {
        return Err(AppError::invalid_input(
            "pull.no_upstream",
            "Current branch has no upstream tracking branch configured.",
        ));
    }

    let remote_name = match configured_remote.as_deref() {
        // Git uses `.` when a branch tracks another local branch in the same repository.
        Some(".") | None => None,
        Some(name) => {
            validate_remote_name(name, "pull.fetch")?;
            Some(name.to_string())
        }
    };

    Ok(BranchTrackingConfig {
        remote_name,
        merge_ref: configured_merge,
    })
}

/// Resolves the fully qualified upstream ref after `git fetch` has restored any missing
/// remote-tracking refs.
async fn resolve_upstream_target_after_fetch(
    git: &GitRunner,
    repo_path: &Path,
    tracking_cfg: &BranchTrackingConfig,
    cancel: Option<CancellationToken>,
) -> Result<ResolvedUpstream, AppError> {
    let full_upstream_ref = git
        .run(
            GitCommand::new("rev-parse")
                .cwd(repo_path)
                .args(["--symbolic-full-name", "@{upstream}"])
                .stage("pull.resolve_upstream")
                .maybe_cancel_token(cancel.clone()),
        )
        .await
        .map_err(|err| {
            if err.category == ErrorCategory::Cancelled {
                err
            } else {
                let target_desc = tracking_cfg
                    .merge_ref
                    .as_deref()
                    .unwrap_or("configured upstream");
                AppError::invalid_input(
                    "pull.upstream_missing",
                    format!(
                        "Configured upstream '{target_desc}' does not exist locally or on the remote after fetch."
                    ),
                )
            }
        })?
        .stdout_str()
        .trim()
        .to_string();

    if full_upstream_ref.is_empty() {
        return Err(AppError::invalid_input(
            "pull.upstream_missing",
            "Configured upstream could not be resolved after fetch.",
        ));
    }

    let display_upstream = match git
        .run(
            GitCommand::new("rev-parse")
                .cwd(repo_path)
                .args(["--abbrev-ref", "@{upstream}"])
                .stage("pull.resolve_upstream")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(o) => {
            let trimmed = o.stdout_str().trim().to_string();
            if trimmed.is_empty() {
                full_upstream_ref.clone()
            } else {
                trimmed
            }
        }
        Err(err) if err.category == ErrorCategory::Cancelled => return Err(err),
        Err(_) => full_upstream_ref.clone(),
    };

    Ok(ResolvedUpstream {
        full_upstream_ref,
        display_upstream,
    })
}

/// Reads a single Git config key (`git config [--local] --get <key>`), returning `Ok(None)`
/// ONLY when Git reports the key is absent (exit code 1 with empty stderr). All other errors
/// (including `ErrorCategory::Cancelled`, repo ownership, or corrupt config) are propagated.
async fn read_git_config_key(
    git: &GitRunner,
    repo_path: &Path,
    key: &str,
    local_only: bool,
    cancel: Option<CancellationToken>,
) -> Result<Option<String>, AppError> {
    let mut cmd = GitCommand::new("config")
        .cwd(repo_path)
        .stage("dashboard.config.read")
        .maybe_cancel_token(cancel);
    if local_only {
        cmd = cmd.arg("--local");
    }
    cmd = cmd.args(["--get", key]);

    match git.run(cmd).await {
        Ok(out) => {
            let val = out.stdout_str().trim().to_string();
            Ok((!val.is_empty()).then_some(val))
        }
        Err(err)
            if err.category == ErrorCategory::GitCommandFailed
                && err.technical.exit_code == Some(1)
                && err
                    .technical
                    .stderr_tail
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .is_empty() =>
        {
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

/// Resolves the primary configured remote for the repository without splitting abbreviated
/// upstream names on `'/'` (handling remotes like `team/origin` and local-branch upstreams `.`).
async fn resolve_primary_remote(
    git: &GitRunner,
    repo_path: &Path,
    current_branch: Option<&str>,
    cancel: Option<CancellationToken>,
) -> Result<Option<String>, AppError> {
    if let Some(branch) = current_branch {
        let key = format!("branch.{branch}.remote");
        if let Some(configured) =
            read_git_config_key(git, repo_path, &key, false, cancel.clone()).await?
        {
            if configured != "." && validate_remote_name(&configured, "dashboard.remote").is_ok() {
                return Ok(Some(configured));
            }
        }
    }

    let out = match git
        .run(
            GitCommand::new("remote")
                .cwd(repo_path)
                .stage("dashboard.remote.list")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(out) => out,
        Err(err) if err.category == ErrorCategory::Cancelled => return Err(err),
        Err(_) => return Ok(None),
    };
    let remotes: Vec<String> = out
        .stdout_str()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if remotes.iter().any(|r| r == DEFAULT_REMOTE_NAME) {
        Ok(Some(DEFAULT_REMOTE_NAME.to_string()))
    } else {
        Ok(remotes.into_iter().next())
    }
}

/// Reads the raw configured URL for `remote` (`remote.<name>.url`) without `url.<base>.insteadOf`
/// rewriting so saving from the inline editor never replaces the user's configured shorthand.
async fn read_configured_remote_url(
    git: &GitRunner,
    repo_path: &Path,
    remote: &str,
    cancel: Option<CancellationToken>,
) -> Result<Option<String>, AppError> {
    if validate_remote_name(remote, "dashboard.remote.get_url").is_err() {
        return Ok(None);
    }
    let key = format!("remote.{remote}.url");
    if let Some(raw_local) =
        read_git_config_key(git, repo_path, &key, true, cancel.clone()).await?
    {
        return Ok(Some(raw_local));
    }
    if let Some(raw_any) =
        read_git_config_key(git, repo_path, &key, false, cancel.clone()).await?
    {
        return Ok(Some(raw_any));
    }
    let out = match git
        .run(
            GitCommand::new("remote")
                .cwd(repo_path)
                .args(["get-url", "--", remote])
                .stage("dashboard.remote.get_url")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(out) => out,
        Err(err) if err.category == ErrorCategory::Cancelled => return Err(err),
        Err(_) => return Ok(None),
    };
    let url = out.stdout_str().trim().to_string();
    Ok((!url.is_empty()).then_some(url))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::adapter::{AdapterRegistry, ProjectContext};
    use crate::project::{FsWatcherConfig, ProjectActorConfig, ProjectManager, RemotePollConfig};
    use crate::tx::journal::{read_journal, write_journal_atomic};
    use crate::tx::snapshot::begin_transaction;
    use crate::tx::ExternalGitStateKind;
    use crate::workflows::transactions::{
        abort_external_git_state_workflow, cancel_transaction_workflow,
        mark_transaction_manually_resolved_workflow, CancelTransactionRequest,
        MarkTransactionResolvedRequest,
    };

    async fn run_git(git: &GitRunner, cwd: &Path, sub: &str, args: &[&str]) -> String {
        git.run(
            GitCommand::new(sub)
                .cwd(cwd)
                .args(args.iter().copied())
                .stage("test.git"),
        )
        .await
        .expect("git test command should succeed")
        .stdout_str()
    }

    async fn setup_repo_with_remote(
    ) -> (tempfile::TempDir, GitRunner, WorkflowContext, Arc<ProjectManager>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let bare = dir.path().join("remote.git");
        let work = dir.path().join("work");
        fs::create_dir_all(&bare).expect("mkdir bare");
        fs::create_dir_all(&work).expect("mkdir work");

        let git = GitRunner::resolve_default(None).await.expect("resolve git");
        run_git(&git, &bare, "init", &["--bare", "-b", "main"]).await;
        run_git(&git, &work, "init", &["-b", "main"]).await;
        run_git(&git, &work, "config", &["--local", "core.autocrlf", "false"]).await;
        run_git(&git, &work, "config", &["--local", "user.name", "Allex"]).await;
        run_git(&git, &work, "config", &["--local", "user.email", "allex@example.com"]).await;
        run_git(
            &git,
            &work,
            "remote",
            &["add", "origin", &bare.to_string_lossy()],
        )
        .await;

        fs::write(work.join("README.md"), "# GitQuay\n").expect("write readme");
        run_git(&git, &work, "add", &["README.md"]).await;
        run_git(&git, &work, "commit", &["-m", "Initial commit"]).await;
        run_git(&git, &work, "push", &["-u", "origin", "main"]).await;

        let manager = Arc::new(ProjectManager::new());
        let handle = manager
            .open_project(ProjectActorConfig {
                project_id: "demo".to_string(),
                repo_path: work.clone(),
                git_dirs: None,
                git_runner: git.clone(),
                watcher: FsWatcherConfig {
                    enabled: false,
                    ..FsWatcherConfig::default()
                },
                poller: RemotePollConfig {
                    enabled: false,
                    ..RemotePollConfig::default()
                },
            })
            .await
            .expect("open project");

        let registry = Arc::new(AdapterRegistry::with_defaults());
        let project_ctx = ProjectContext::new(&work).with_project_name("DemoProject");
        let ctx = WorkflowContext::new(handle, project_ctx, registry);

        (dir, git, ctx, manager)
    }

    #[tokio::test]
    async fn dashboard_summary_and_local_identity_and_remote_edits_work() {
        let (dir, git, ctx, manager) = setup_repo_with_remote().await;

        fs::write(ctx.handle.repo_path().join("README.md"), "# Modified\n").expect("modify");
        fs::write(ctx.handle.repo_path().join("notes.txt"), "scratch\n").expect("untracked");

        let summary = get_project_dashboard(&ctx, None)
            .await
            .expect("dashboard summary");
        assert_eq!(summary.project_id, "demo");
        assert_eq!(summary.branch.head.as_deref(), Some("main"));
        assert_eq!(summary.branch.upstream.as_deref(), Some("origin/main"));
        assert_eq!(summary.modified_count, 2);
        assert_eq!(summary.unstaged_count, 1);
        assert_eq!(summary.untracked_count, 1);
        assert_eq!(summary.user_email.as_deref(), Some("allex@example.com"));
        assert_eq!(summary.remote_name.as_deref(), Some("origin"));
        assert!(summary.remote_url.is_some());
        assert!(summary.last_commit.is_some());
        assert!(!summary.adapter_actions.is_empty());
        assert_eq!(summary.recovery, RecoveryState::Clean);

        // Update repo-local email (never global).
        let updated_id = update_repo_identity(
            &ctx,
            &UpdateRepoIdentityRequest {
                project_id: "demo".to_string(),
                user_email: "team@gitquay.dev".to_string(),
                user_name: Some("Team Dev".to_string()),
            },
        )
        .await
        .expect("update repo identity");
        assert_eq!(updated_id.user_email.as_deref(), Some("team@gitquay.dev"));
        assert_eq!(updated_id.user_name.as_deref(), Some("Team Dev"));

        let local_email = run_git(
            &git,
            ctx.handle.repo_path(),
            "config",
            &["--local", "--get", "user.email"],
        )
        .await;
        assert_eq!(local_email.trim(), "team@gitquay.dev");

        // Round-trip a local-path remote containing spaces.
        let spaced_remote = dir.path().join("my remote path with spaces.git");
        let spaced_str = spaced_remote.to_string_lossy().into_owned();
        let updated_remote = update_repo_remote_url(
            &ctx,
            &UpdateRepoRemoteUrlRequest {
                project_id: "demo".to_string(),
                remote_name: Some("origin".to_string()),
                remote_url: spaced_str.clone(),
            },
        )
        .await
        .expect("update remote url with spaces");
        assert_eq!(updated_remote.remote_url, spaced_str);

        let after_space = get_project_dashboard(&ctx, None)
            .await
            .expect("dashboard with spaced remote");
        assert_eq!(after_space.remote_url.as_deref(), Some(spaced_str.as_str()));

        // Verify `insteadOf` configured shorthand is preserved un-expanded in Dashboard summary.
        run_git(
            &git,
            ctx.handle.repo_path(),
            "config",
            &["--local", "url.https://github.com/.insteadOf", "gh:"],
        )
        .await;
        update_repo_remote_url(
            &ctx,
            &UpdateRepoRemoteUrlRequest {
                project_id: "demo".to_string(),
                remote_name: Some("origin".to_string()),
                remote_url: "gh:Allexin/GitQuay.git".to_string(),
            },
        )
        .await
        .expect("set insteadOf shorthand url");
        let after_shorthand = get_project_dashboard(&ctx, None)
            .await
            .expect("dashboard with insteadOf");
        assert_eq!(
            after_shorthand.remote_url.as_deref(),
            Some("gh:Allexin/GitQuay.git")
        );

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn upstream_resolution_handles_slash_remote_names_and_local_branch_upstreams() {
        let (dir, git, ctx, manager) = setup_repo_with_remote().await;
        let repo = ctx.handle.repo_path();

        // 1. Add a remote literally named `team/origin` (containing a slash) and track it.
        let slash_bare = dir.path().join("team-origin.git");
        fs::create_dir_all(&slash_bare).expect("mkdir slash bare");
        run_git(&git, &slash_bare, "init", &["--bare", "-b", "main"]).await;
        run_git(
            &git,
            repo,
            "remote",
            &["add", "team/origin", &slash_bare.to_string_lossy()],
        )
        .await;
        run_git(&git, repo, "push", &["-u", "team/origin", "main"]).await;

        // Push a new commit to `team/origin` via a peer clone.
        let peer = dir.path().join("peer-slash");
        run_git(
            &git,
            dir.path(),
            "clone",
            &[&slash_bare.to_string_lossy(), &peer.to_string_lossy()],
        )
        .await;
        run_git(&git, &peer, "config", &["--local", "user.name", "Peer"]).await;
        run_git(&git, &peer, "config", &["--local", "user.email", "peer@example.com"]).await;
        fs::write(peer.join("slash.txt"), "from team/origin\n").expect("write");
        run_git(&git, &peer, "add", &["slash.txt"]).await;
        run_git(&git, &peer, "commit", &["-m", "Slash remote commit"]).await;
        run_git(&git, &peer, "push", &["origin", "main"]).await;

        let dash = get_project_dashboard(&ctx, None)
            .await
            .expect("dashboard on slash remote");
        assert_eq!(dash.remote_name.as_deref(), Some("team/origin"));

        let pulled = pull_from_server(
            &ctx,
            &PullFromServerRequest {
                project_id: "demo".to_string(),
                operation_id: Some("pull-slash".to_string()),
                fetch_first: true,
                auto_finalize: true,
                allow_while_editor_running: true,
            },
            None,
            None,
        )
        .await
        .expect("pull from remote with slash in name");
        assert!(!pulled.up_to_date);
        assert!(repo.join("slash.txt").exists());

        // 2. Create a feature branch tracking local `main` (`branch.feature.remote == "."`).
        run_git(&git, repo, "checkout", &["-b", "feature", "--track", "main"]).await;
        run_git(&git, repo, "checkout", &["main"]).await;
        fs::write(repo.join("local-upstream.txt"), "from local main\n").expect("write");
        run_git(&git, repo, "add", &["local-upstream.txt"]).await;
        run_git(&git, repo, "commit", &["-m", "Advance local main"]).await;
        run_git(&git, repo, "checkout", &["feature"]).await;

        let local_pull = pull_from_server(
            &ctx,
            &PullFromServerRequest {
                project_id: "demo".to_string(),
                operation_id: Some("pull-local-upstream".to_string()),
                fetch_first: true,
                auto_finalize: true,
                allow_while_editor_running: true,
            },
            None,
            None,
        )
        .await
        .expect("pull from local branch upstream should not attempt bogus remote fetch");
        assert!(!local_pull.up_to_date);
        assert!(repo.join("local-upstream.txt").exists());

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn pull_from_server_uses_zero_stash_streams_redacted_progress_and_supports_cancel() {
        let (dir, git, ctx, manager) = setup_repo_with_remote().await;

        let peer = dir.path().join("peer");
        let bare = dir.path().join("remote.git");
        run_git(
            &git,
            dir.path(),
            "clone",
            &[&bare.to_string_lossy(), &peer.to_string_lossy()],
        )
        .await;
        run_git(&git, &peer, "config", &["--local", "user.name", "Peer"]).await;
        run_git(&git, &peer, "config", &["--local", "user.email", "peer@example.com"]).await;
        fs::write(peer.join("server.txt"), "from server\n").expect("write server file");
        run_git(&git, &peer, "add", &["server.txt"]).await;
        run_git(&git, &peer, "commit", &["-m", "Server update"]).await;
        run_git(&git, &peer, "push", &["origin", "main"]).await;

        // Dirty local file in worktree to prove Zero-Stash preservation.
        fs::write(ctx.handle.repo_path().join("README.md"), "# Local WIP\n").expect("dirty local");

        let registry = Arc::new(OperationCancelRegistry::new());
        let events: Arc<Mutex<Vec<OperationProgressEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_events = Arc::clone(&events);
        let sink: OperationProgressSink = Arc::new(move |ev| {
            sink_events.lock().unwrap().push(ev);
        });

        let result = pull_from_server(
            &ctx,
            &PullFromServerRequest {
                project_id: "demo".to_string(),
                operation_id: Some("pull-op-1".to_string()),
                fetch_first: true,
                auto_finalize: true,
                allow_while_editor_running: true,
            },
            Some(sink),
            Some(Arc::clone(&registry)),
        )
        .await
        .expect("pull should succeed");

        assert!(!result.up_to_date);
        assert!(result.finalized);
        assert!(ctx.handle.repo_path().join("server.txt").exists());
        assert_eq!(
            fs::read_to_string(ctx.handle.repo_path().join("README.md")).unwrap(),
            "# Local WIP\n"
        );

        // Once finished, cancelling `pull-op-1` MUST be refused (returns false).
        assert!(!registry.cancel("pull-op-1"));

        // Strictly verify git stash was NEVER created.
        assert!(!ctx.handle.git_dir().join("refs").join("stash").exists());
        let stash_ref = git
            .run(
                GitCommand::new("rev-parse")
                    .cwd(ctx.handle.repo_path())
                    .args(["--verify", "--quiet", "refs/stash"])
                    .stage("test.verify_no_stash"),
            )
            .await;
        assert!(stash_ref.is_err(), "refs/stash must not exist");

        {
            let captured = events.lock().unwrap();
            assert!(captured.len() >= 2);
            // Prepare/fetch events advertise cancellable: true; terminal event is Completed & false.
            assert!(captured.first().unwrap().cancellable);
            assert_eq!(captured.first().unwrap().title_key.as_deref(), Some("op.pull"));
            assert_eq!(captured.last().unwrap().status, OperationStatus::Completed);
            assert!(!captured.last().unwrap().cancellable);
        }

        // Verify cancelling an active pull via OperationCancelRegistry aborts cleanly with Cancelled.
        let cancel_events: Arc<Mutex<Vec<OperationProgressEvent>>> =
            Arc::new(Mutex::new(Vec::new()));
        let cancel_sink_events = Arc::clone(&cancel_events);
        let cancel_reg_for_sink = Arc::clone(&registry);
        let cancel_sink: OperationProgressSink = Arc::new(move |ev| {
            if ev.stage == "pull.prepare" && ev.cancellable {
                let cancelled = cancel_reg_for_sink.cancel(&ev.operation_id);
                assert!(cancelled, "registry must cancel the registered pull operation");
            }
            cancel_sink_events.lock().unwrap().push(ev);
        });

        let cancel_err = pull_from_server(
            &ctx,
            &PullFromServerRequest {
                project_id: "demo".to_string(),
                operation_id: Some("pull-op-cancel".to_string()),
                fetch_first: true,
                auto_finalize: true,
                allow_while_editor_running: true,
            },
            Some(cancel_sink),
            Some(Arc::clone(&registry)),
        )
        .await
        .expect_err("cancelled pull must return Cancelled error");
        assert_eq!(cancel_err.category, ErrorCategory::Cancelled);

        {
            let captured = cancel_events.lock().unwrap();
            assert_eq!(captured.last().unwrap().status, OperationStatus::Cancelled);
            assert!(!captured.last().unwrap().cancellable);
        }

        // Verify OperationProgressEvent::sanitize strips secrets including http.extraHeader.
        let dirty_event = OperationProgressEvent {
            operation_id: "op-redact".to_string(),
            project_id: Some("demo".to_string()),
            title: "Pull".to_string(),
            title_key: None,
            stage: "pull.fetch".to_string(),
            phase: Some("Fetching".to_string()),
            phase_key: None,
            percent: Some(50),
            message: Some(
                "git -c http.extraHeader=\"X-Custom: superSecretToken\" fetch https://user:pass99@host/repo.git".to_string(),
            ),
            message_key: None,
            message_params: BTreeMap::new(),
            log_line: Some("Authorization: Bearer topSecretJwt123".to_string()),
            cancellable: true,
            status: OperationStatus::Running,
            timestamp: utc_rfc3339_now(),
        }
        .sanitize();
        let msg = dirty_event.message.unwrap();
        let log = dirty_event.log_line.unwrap();
        assert!(!msg.contains("superSecretToken"));
        assert!(!msg.contains("pass99"));
        assert!(!log.contains("topSecretJwt123"));

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn mark_resolved_rejects_crash_after_worktree_cleanup_and_rollback_restores_edits() {
        let (_dir, git, ctx, manager) = setup_repo_with_remote().await;
        let repo = ctx.handle.repo_path();
        let git_dir = ctx.handle.git_dir();

        // Create a precious local edit.
        fs::write(repo.join("README.md"), "# Precious Local Edit\n").expect("write local edit");
        let head_oid = run_git(&git, repo, "rev-parse", &["HEAD"]).await.trim().to_string();

        // Create a real Zero-Stash snapshot, then simulate a crash during MERGING_REMOTE
        // right AFTER worktree cleanup (`git reset --hard HEAD`) with zero unmerged files.
        let started = begin_transaction(
            &git,
            repo,
            &SnapshotRequest {
                operation: TransactionOperation::Pull,
                target_ref: "refs/remotes/origin/main".to_string(),
                target_commit: head_oid.clone(),
            },
            PreflightOptions::default(),
        )
        .await
        .expect("begin transaction");

        let mut journal = read_journal(git_dir).unwrap().expect("journal exists");
        journal.state = TransactionState::MergingRemote;
        write_journal_atomic(git_dir, &journal).expect("write MERGING_REMOTE journal");

        // Simulate worktree cleanup having removed local edits before crash (no conflicts exist!).
        run_git(&git, repo, "reset", &["--hard", &head_oid]).await;
        assert_eq!(fs::read_to_string(repo.join("README.md")).unwrap(), "# GitQuay\n");

        // 1. Inspecting recovery state MUST report `can_mark_resolved == false` and `can_rollback == true`.
        let inspected = inspect_recovery_state(&git, repo, None)
            .await
            .expect("inspect recovery");
        assert!(matches!(
            inspected,
            RecoveryState::TransactionRecoveryRequired {
                interrupted_state: TransactionState::MergingRemote,
                can_rollback: true,
                can_mark_resolved: false,
                ..
            }
        ));

        // 2. Backend MUST refuse Mark Manually Resolved so snapshots are never deleted!
        let err = mark_transaction_manually_resolved_workflow(
            &ctx,
            &MarkTransactionResolvedRequest {
                project_id: "demo".to_string(),
                transaction_id: started.journal.id.clone(),
            },
        )
        .await
        .expect_err("mark_resolved must refuse in MERGING_REMOTE");
        assert_eq!(err.stage, "tx.recovery.unsafe_state");
        assert!(read_journal(git_dir).unwrap().is_some(), "journal must remain intact");

        // 3. Rollback MUST restore the user's exact precious local edits!
        cancel_transaction_workflow(
            &ctx,
            &CancelTransactionRequest {
                project_id: "demo".to_string(),
                transaction_id: Some(started.journal.id),
            },
        )
        .await
        .expect("rollback must succeed");
        assert_eq!(
            fs::read_to_string(repo.join("README.md")).unwrap(),
            "# Precious Local Edit\n"
        );

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn trusted_directory_persists_to_app_dir_and_injects_per_invocation_safe_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let app_dir = dir.path().join("appdata");
        let repo_dir = dir.path().join("repo");
        fs::create_dir_all(&app_dir).expect("mkdir app");
        fs::create_dir_all(&repo_dir).expect("mkdir repo");

        let live_dirs = Arc::new(RwLock::new(Vec::new()));
        let saved = add_trusted_directory(&app_dir, &live_dirs, &repo_dir.to_string_lossy())
            .expect("add trusted dir");
        assert_eq!(saved.len(), 1);
        assert!(app_dir.join(TRUSTED_REPOS_FILENAME).exists());

        // Reloading from disk matches live list.
        let reloaded = load_trusted_directories(&app_dir).expect("reload trusted dirs");
        assert_eq!(reloaded, saved);

        // GitRunner with trusted directories injects `-c safe.directory=<dir>` per invocation.
        let observed_args: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let observer_clone = Arc::clone(&observed_args);
        let git = GitRunner::resolve_default(None)
            .await
            .expect("resolve git")
            .with_trusted_directories(Arc::clone(&live_dirs))
            .with_command_observer(Arc::new(move |_sub, args| {
                *observer_clone.lock().unwrap() = args.to_vec();
            }));

        let _ = git.run(GitCommand::new("--version").stage("test.version")).await;
        let args = observed_args.lock().unwrap().clone();
        assert!(
            args.windows(2)
                .any(|w| w[0] == "-c" && w[1] == format!("safe.directory={}", saved[0])),
            "GitRunner must inject per-invocation -c safe.directory=<dir>, got: {args:?}"
        );
    }

    #[tokio::test]
    async fn abort_external_git_state_and_mark_resolved_workflows_succeed() {
        let (_dir, git, ctx, manager) = setup_repo_with_remote().await;

        // Simulate an external merge conflict on a side branch.
        run_git(&git, ctx.handle.repo_path(), "checkout", &["-b", "side"]).await;
        fs::write(ctx.handle.repo_path().join("README.md"), "side\n").expect("write side");
        run_git(&git, ctx.handle.repo_path(), "commit", &["-am", "side change"]).await;
        run_git(&git, ctx.handle.repo_path(), "checkout", &["main"]).await;
        fs::write(ctx.handle.repo_path().join("README.md"), "main\n").expect("write main");
        run_git(&git, ctx.handle.repo_path(), "commit", &["-am", "main change"]).await;

        let _ = git
            .run(
                GitCommand::new("merge")
                    .cwd(ctx.handle.repo_path())
                    .arg("side")
                    .stage("test.external_merge"),
            )
            .await;

        let before = get_project_dashboard(&ctx, None)
            .await
            .expect("dashboard before abort");
        assert!(matches!(
            before.recovery,
            RecoveryState::ExternalGitState {
                state: crate::tx::ExternalGitState {
                    kind: ExternalGitStateKind::Merge,
                    ..
                }
            }
        ));

        let aborted = abort_external_git_state_workflow(&ctx)
            .await
            .expect("abort external merge");
        assert!(aborted.is_some());

        let after = get_project_dashboard(&ctx, None)
            .await
            .expect("dashboard after abort");
        assert_eq!(after.recovery, RecoveryState::Clean);

        // Verify mark_transaction_manually_resolved rejects blank ID cleanly.
        let err = mark_transaction_manually_resolved_workflow(
            &ctx,
            &MarkTransactionResolvedRequest {
                project_id: "demo".to_string(),
                transaction_id: "   ".to_string(),
            },
        )
        .await
        .expect_err("blank tx id rejected");
        assert_eq!(err.category, ErrorCategory::InvalidInput);

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn mark_resolved_rejects_ready_to_review_after_external_reset_hard_and_preserves_rollback()
    {
        let (dir, git, ctx, manager) = setup_repo_with_remote().await;
        let repo = ctx.handle.repo_path();
        let git_dir = ctx.handle.git_dir();

        // Push a non-conflicting incoming server commit on a separate file.
        let peer = dir.path().join("peer-reset");
        let bare = dir.path().join("remote.git");
        run_git(
            &git,
            dir.path(),
            "clone",
            &[&bare.to_string_lossy(), &peer.to_string_lossy()],
        )
        .await;
        run_git(&git, &peer, "config", &["--local", "user.name", "Peer"]).await;
        run_git(&git, &peer, "config", &["--local", "user.email", "peer@example.com"]).await;
        fs::write(peer.join("incoming.txt"), "incoming\n").expect("write incoming");
        run_git(&git, &peer, "add", &["incoming.txt"]).await;
        run_git(&git, &peer, "commit", &["-m", "Incoming server file"]).await;
        run_git(&git, &peer, "push", &["origin", "main"]).await;

        // Dirty local edit on README.md, pull paused in READY_TO_REVIEW (`auto_finalize: false`).
        fs::write(repo.join("README.md"), "# Precious ReadyToReview Edit\n").expect("dirty");
        let pulled = pull_from_server(
            &ctx,
            &PullFromServerRequest {
                project_id: "demo".to_string(),
                operation_id: Some("pull-rtr".to_string()),
                fetch_first: true,
                auto_finalize: false,
                allow_while_editor_running: true,
            },
            None,
            None,
        )
        .await
        .expect("pull should pause in READY_TO_REVIEW");
        let tx_id = pulled.step.as_ref().expect("step").journal.id.clone();
        assert_eq!(pulled.step.as_ref().unwrap().journal.state, TransactionState::ReadyToReview);

        // User runs external `git reset --hard HEAD` discarding re-applied edits while journal still says READY_TO_REVIEW!
        run_git(&git, repo, "reset", &["--hard", "HEAD"]).await;
        assert_eq!(fs::read_to_string(repo.join("README.md")).unwrap(), "# GitQuay\n");

        // 1. inspect_recovery_state MUST report `can_mark_resolved == false`.
        let inspected = inspect_recovery_state(&git, repo, None)
            .await
            .expect("inspect recovery");
        assert!(matches!(
            inspected,
            RecoveryState::TransactionRecoveryRequired {
                interrupted_state: TransactionState::ReadyToReview,
                can_rollback: true,
                can_mark_resolved: false,
                ..
            }
        ));

        // 2. mark_transaction_manually_resolved MUST reject and keep snapshots intact!
        let err = mark_transaction_manually_resolved_workflow(
            &ctx,
            &MarkTransactionResolvedRequest {
                project_id: "demo".to_string(),
                transaction_id: tx_id.clone(),
            },
        )
        .await
        .expect_err("mark_resolved must refuse when READY_TO_REVIEW tree was discarded externally");
        assert_eq!(err.stage, "tx.engine.local_changes_discarded_externally");
        assert!(read_journal(git_dir).unwrap().is_some());

        // 3. Rollback MUST still succeed and restore the user's exact edits!
        cancel_transaction_workflow(
            &ctx,
            &CancelTransactionRequest {
                project_id: "demo".to_string(),
                transaction_id: Some(tx_id),
            },
        )
        .await
        .expect("rollback must restore discarded edits from snapshots");
        assert_eq!(
            fs::read_to_string(repo.join("README.md")).unwrap(),
            "# Precious ReadyToReview Edit\n"
        );

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn pull_from_server_restores_missing_local_tracking_ref_via_fetch_before_resolving_upstream()
    {
        let (dir, git, ctx, manager) = setup_repo_with_remote().await;
        let repo = ctx.handle.repo_path();

        // Push a new commit to the bare remote via a peer clone.
        let peer = dir.path().join("peer-pruned");
        let bare = dir.path().join("remote.git");
        run_git(
            &git,
            dir.path(),
            "clone",
            &[&bare.to_string_lossy(), &peer.to_string_lossy()],
        )
        .await;
        run_git(&git, &peer, "config", &["--local", "user.name", "Peer"]).await;
        run_git(&git, &peer, "config", &["--local", "user.email", "peer@example.com"]).await;
        fs::write(peer.join("restored.txt"), "restored via fetch\n").expect("write");
        run_git(&git, &peer, "add", &["restored.txt"]).await;
        run_git(&git, &peer, "commit", &["-m", "Recreated remote commit"]).await;
        run_git(&git, &peer, "push", &["origin", "main"]).await;

        // Delete the local remote-tracking ref while branch.main.remote & branch.main.merge stay configured!
        run_git(&git, repo, "update-ref", &["-d", "refs/remotes/origin/main"]).await;

        let pulled = pull_from_server(
            &ctx,
            &PullFromServerRequest {
                project_id: "demo".to_string(),
                operation_id: Some("pull-pruned-ref".to_string()),
                fetch_first: true,
                auto_finalize: true,
                allow_while_editor_running: true,
            },
            None,
            None,
        )
        .await
        .expect("pull should fetch to restore missing local tracking ref instead of failing no_upstream");

        assert!(!pulled.up_to_date);
        assert!(pulled.finalized);
        assert!(repo.join("restored.txt").exists());

        manager.shutdown_all().await;
    }

    #[test]
    fn operation_cancel_registry_phase_exit_is_atomic_against_concurrent_cancel() {
        let registry = Arc::new(OperationCancelRegistry::new());
        for i in 0..200 {
            let op_id = format!("race-op-{i}");
            let guard = registry.register(&op_id);
            let reg_cancel = Arc::clone(&registry);
            let op_cancel = op_id.clone();

            let barrier = Arc::new(std::sync::Barrier::new(2));
            let b_cancel = Arc::clone(&barrier);

            let t1 = std::thread::spawn(move || {
                b_cancel.wait();
                reg_cancel.cancel(&op_cancel)
            });

            barrier.wait();
            let exited_as_cancelled = guard.finish_cancellable_phase();
            let stop_returned_true = t1.join().expect("cancel thread");

            // Invariant: if Stop returned true, the operation MUST observe cancellation before mutating.
            if stop_returned_true {
                assert!(
                    exited_as_cancelled,
                    "iteration {i}: Stop reported cancelled=true yet finish_cancellable_phase observed uncancelled!"
                );
            }
        }
    }

    #[test]
    fn normalize_safe_directory_preserves_windows_unc_and_drive_letter_roots() {
        assert_eq!(
            strip_windows_extended_prefix(r"\\?\UNC\fileserver\repos\StarlightGame\"),
            "//fileserver/repos/StarlightGame"
        );
        assert_eq!(
            strip_windows_extended_prefix("//?/UNC/fileserver/repos/StarlightGame"),
            "//fileserver/repos/StarlightGame"
        );
        assert_eq!(
            strip_windows_extended_prefix(r"\\fileserver\repos\StarlightGame\"),
            "//fileserver/repos/StarlightGame"
        );
        assert_eq!(
            strip_windows_extended_prefix(r"\\?\C:\Projects\StarlightGame\"),
            "C:/Projects/StarlightGame"
        );
        assert_eq!(
            strip_windows_extended_prefix("//?/E:/Projects/Demo"),
            "E:/Projects/Demo"
        );
        // Unicode paths where byte offset 8 falls inside a multi-byte UTF-8 character MUST NOT panic.
        assert_eq!(
            strip_windows_extended_prefix(r"\\?\D:\Проекты\Game\"),
            "D:/Проекты/Game"
        );
        assert_eq!(
            strip_windows_extended_prefix("//?/D:/Проекты/Game"),
            "D:/Проекты/Game"
        );
        assert_eq!(strip_windows_extended_prefix(r"\\?\C:\П"), "C:/П");
        assert_eq!(
            strip_windows_extended_prefix(r"\\?\UNC\fileserver\Проекты\Game\"),
            "//fileserver/Проекты/Game"
        );
    }

    #[tokio::test]
    async fn inspect_recovery_state_uses_private_index_copy_and_succeeds_while_live_index_is_locked()
    {
        let (dir, git, ctx, manager) = setup_repo_with_remote().await;
        let repo = ctx.handle.repo_path();
        let git_dir = ctx.handle.git_dir();

        // Push an incoming commit from a peer so pull creates a READY_TO_REVIEW transaction with local changes.
        let peer = dir.path().join("peer-lock");
        let bare = dir.path().join("remote.git");
        run_git(
            &git,
            dir.path(),
            "clone",
            &[&bare.to_string_lossy(), &peer.to_string_lossy()],
        )
        .await;
        run_git(&git, &peer, "config", &["--local", "user.name", "Peer"]).await;
        run_git(&git, &peer, "config", &["--local", "user.email", "peer@example.com"]).await;
        fs::write(peer.join("incoming.txt"), "incoming\n").expect("write incoming");
        run_git(&git, &peer, "add", &["incoming.txt"]).await;
        run_git(&git, &peer, "commit", &["-m", "Incoming"]).await;
        run_git(&git, &peer, "push", &["origin", "main"]).await;

        fs::write(repo.join("README.md"), "# Local Dirty Change\n").expect("dirty");
        let pulled = pull_from_server(
            &ctx,
            &PullFromServerRequest {
                project_id: "demo".to_string(),
                operation_id: Some("pull-readonly-inspect".to_string()),
                fetch_first: true,
                auto_finalize: false,
                allow_while_editor_running: true,
            },
            None,
            None,
        )
        .await
        .expect("pull pauses in READY_TO_REVIEW");
        assert_eq!(
            pulled.step.as_ref().unwrap().journal.state,
            TransactionState::ReadyToReview
        );

        let live_index = git_dir.join("index");
        let live_index_lock = git_dir.join("index.lock");
        let index_bytes_before = fs::read(&live_index).expect("read live index");

        // Simulate a concurrent holder of `.git/index.lock`!
        fs::write(&live_index_lock, b"external lock sentinel").expect("create index.lock");

        let inspected = inspect_recovery_state(&git, repo, None)
            .await
            .expect("read-only inspection must succeed via private index copy even when index.lock exists");
        assert!(matches!(
            inspected,
            RecoveryState::TransactionRecoveryRequired {
                interrupted_state: TransactionState::ReadyToReview,
                can_mark_resolved: true,
                ..
            }
        ));
        assert_eq!(
            fs::read(&live_index).expect("read live index after"),
            index_bytes_before,
            "read-only inspection must never rewrite live .git/index"
        );
        assert_eq!(
            fs::read(&live_index_lock).expect("lock file untouched"),
            b"external lock sentinel",
            "read-only inspection must never touch .git/index.lock"
        );

        // Remove sentinel, discard re-applied edits externally, re-lock, and re-inspect:
        // must still succeed without touching index.lock and report can_mark_resolved == false.
        fs::remove_file(&live_index_lock).expect("remove lock");
        run_git(&git, repo, "reset", &["--hard", "HEAD"]).await;
        fs::write(&live_index_lock, b"external lock sentinel 2").expect("recreate index.lock");

        let inspected_after_reset = inspect_recovery_state(&git, repo, None)
            .await
            .expect("inspection after reset must also succeed while locked");
        assert!(matches!(
            inspected_after_reset,
            RecoveryState::TransactionRecoveryRequired {
                interrupted_state: TransactionState::ReadyToReview,
                can_mark_resolved: false,
                ..
            }
        ));
        assert_eq!(
            fs::read(&live_index_lock).expect("lock file 2 untouched"),
            b"external lock sentinel 2"
        );
        fs::remove_file(&live_index_lock).expect("cleanup lock");

        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn resolve_tracking_config_and_pull_preserve_cancellation_error() {
        let (_dir, git, ctx, manager) = setup_repo_with_remote().await;
        let repo = ctx.handle.repo_path();

        // 1. Direct unit check: cancelled token during tracking config resolution MUST return Cancelled, never pull.no_upstream.
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let err = resolve_branch_tracking_config(&git, repo, "main", Some(cancelled))
            .await
            .err()
            .expect("cancelled tracking config read must fail with Cancelled");
        assert_eq!(err.category, ErrorCategory::Cancelled);
        assert_ne!(err.stage, "pull.no_upstream");

        // 2. Unconfigured branch with active token still accurately reports pull.no_upstream.
        let missing_err = resolve_branch_tracking_config(&git, repo, "nonexistent-branch", None)
            .await
            .err()
            .expect("branch without tracking config must report pull.no_upstream");
        assert_eq!(missing_err.category, ErrorCategory::InvalidInput);
        assert_eq!(missing_err.stage, "pull.no_upstream");

        // 3. End-to-end pull_from_server cancelled right when pull.prepare runs (before tracking config read):
        //    Stop returns true, Pull returns Cancelled (never pull.no_upstream), and drawer receives Cancelled terminal event.
        let registry = Arc::new(OperationCancelRegistry::new());
        let reg_for_sink = Arc::clone(&registry);
        let events_log: Arc<std::sync::Mutex<Vec<OperationProgressEvent>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let events_for_sink = Arc::clone(&events_log);
        let stop_accepted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_for_sink = Arc::clone(&stop_accepted);

        let sink: OperationProgressSink = Arc::new(move |ev: OperationProgressEvent| {
            if ev.stage == "pull.prepare" && ev.status == OperationStatus::Running {
                let cancelled_now = reg_for_sink.cancel(&ev.operation_id);
                stop_for_sink.store(cancelled_now, std::sync::atomic::Ordering::SeqCst);
            }
            events_for_sink.lock().unwrap().push(ev);
        });

        let pull_err = pull_from_server(
            &ctx,
            &PullFromServerRequest {
                project_id: "demo".to_string(),
                operation_id: Some("pull-cancel-tracking".to_string()),
                fetch_first: true,
                auto_finalize: true,
                allow_while_editor_running: true,
            },
            Some(sink),
            Some(Arc::clone(&registry)),
        )
        .await
        .expect_err("cancelled pull during prepare/tracking config must return Cancelled");

        assert!(
            stop_accepted.load(std::sync::atomic::Ordering::SeqCst),
            "Stop during pull.prepare should succeed"
        );
        assert_eq!(pull_err.category, ErrorCategory::Cancelled);
        assert_ne!(pull_err.stage, "pull.no_upstream");

        {
            let recorded = events_log.lock().unwrap();
            let last = recorded.last().expect("terminal event emitted");
            assert_eq!(last.status, OperationStatus::Cancelled);
            assert_ne!(last.status, OperationStatus::Failed);
        }

        manager.shutdown_all().await;
    }
}
