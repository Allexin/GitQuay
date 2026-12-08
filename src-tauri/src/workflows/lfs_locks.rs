//! Standard Git LFS Locks workflows (`docs/SPECIFICATION.md` §§2.1, 3.2, 5, 6, 8).
//!
//! Uses standard `git lfs` commands exclusively (no custom forks):
//! - List locks: `git lfs locks --json` (with optional `--verify`, `--local`, `--cached`, `--remote`).
//! - Lock files: `git lfs lock --json [--remote=<name>] -- <path>`.
//! - Unlock files: `git lfs unlock --json [--remote=<name>] [--force] -- <path>` or `--id=<id>`.
//! - Optional auto-unlock helper hooked into Commit and Safe Revert workflows, governed by
//!   `gitquay.json` (`lfsLocks.enabled`, `unlockOnCommit`, `unlockOnRevert`), `AppSettings`
//!   (`lfsAutoUnlockOnCommit`, `lfsAutoUnlockOnRevert`), and per-request overrides.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::config::{load_repo_config, AppSettings, LfsLocksConfig};
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::parsers::{parse_lfs_locks_json, LfsLock};
use crate::git::{CancellationToken, GitCommand, GitRunner};
use crate::project::{
    validate_remote_name, BackgroundOperation, MutationContentionPolicy, MutationOperation,
};
use crate::workflows::commit_revert::{validate_repo_relative_path, WorkflowContext};

// ---------------------------------------------------------------------------
// Public DTOs (tauri-specta typed IPC contracts)
// ---------------------------------------------------------------------------

/// Effective Git LFS locking policy resolved from `gitquay.json` / `dgs.json` and `AppSettings`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveLfsLockPolicy {
    pub enabled: bool,
    pub auto_unlock_on_commit: bool,
    pub auto_unlock_on_revert: bool,
}

/// Normalized LFS lock entry returned to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LfsLockItem {
    pub id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub locked_at: String,
    /// `Some(true)` / `Some(false)` when queried with `--verify` or `--local`; `None` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_mine: Option<bool>,
}

/// Per-target failure entry when locking or unlocking multiple files partially succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LfsLockFailure {
    pub target: String,
    pub error: AppError,
}

/// Request payload for listing active Git LFS locks ([`list_lfs_locks`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ListLfsLocksRequest {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// When `true`, runs `git lfs locks --verify --json` to identify which locks belong to us.
    #[serde(default)]
    pub verify: bool,
    /// When `true`, runs `git lfs locks --local --json` (local cache of our own locks only).
    #[serde(default)]
    pub local_only: bool,
    /// When `true`, runs `git lfs locks --cached --json` (last known cached locks offline).
    #[serde(default)]
    pub cached_only: bool,
}

/// Response payload returned by [`list_lfs_locks`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LfsLocksResponse {
    pub project_id: String,
    pub locks: Vec<LfsLockItem>,
    pub total_count: u32,
    pub verified: bool,
    pub policy: EffectiveLfsLockPolicy,
}

/// Request payload for locking one or more repository files via standard `git lfs lock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LfsLockFilesRequest {
    pub project_id: String,
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
}

/// Outcome returned by [`lock_lfs_files`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LfsLockFilesResult {
    pub project_id: String,
    pub locked: Vec<LfsLockItem>,
    #[serde(default)]
    pub failed: Vec<LfsLockFailure>,
}

/// Request payload for unlocking repository files or lock IDs via standard `git lfs unlock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LfsUnlockFilesRequest {
    pub project_id: String,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub ids: Vec<String>,
    /// Passes `--force` to `git lfs unlock` (overrides dirty status or another owner's lock).
    #[serde(default)]
    pub force: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
}

/// Outcome returned by [`unlock_lfs_files`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LfsUnlockFilesResult {
    pub project_id: String,
    pub unlocked_paths: Vec<String>,
    pub unlocked_ids: Vec<String>,
    pub forced: bool,
    #[serde(default)]
    pub failed: Vec<LfsLockFailure>,
}

// ---------------------------------------------------------------------------
// Policy Resolution
// ---------------------------------------------------------------------------

/// Resolves the effective Git LFS locking policy combining repository config (`gitquay.json` /
/// `dgs.json`) and global [`AppSettings`].
///
/// Rules:
/// - If `repo_config` explicitly specifies `lfsLocks` with `enabled: false`, automatic unlocking
///   is disabled unless overridden per request.
/// - If `repo_config` specifies `lfsLocks` with `enabled: true`, `auto_unlock_on_commit` and
///   `auto_unlock_on_revert` are enabled when set in either repo config or `AppSettings`.
/// - If `repo_config` omits `lfsLocks`, global `AppSettings` preferences apply.
pub fn resolve_effective_lfs_policy(
    repo_lfs_config: Option<&LfsLocksConfig>,
    settings: &AppSettings,
) -> EffectiveLfsLockPolicy {
    match repo_lfs_config {
        Some(cfg) if !cfg.enabled => EffectiveLfsLockPolicy {
            enabled: false,
            auto_unlock_on_commit: false,
            auto_unlock_on_revert: false,
        },
        Some(cfg) => EffectiveLfsLockPolicy {
            enabled: true,
            auto_unlock_on_commit: cfg.unlock_on_commit || settings.lfs_auto_unlock_on_commit,
            auto_unlock_on_revert: cfg.unlock_on_revert || settings.lfs_auto_unlock_on_revert,
        },
        None => EffectiveLfsLockPolicy {
            enabled: settings.lfs_auto_unlock_on_commit || settings.lfs_auto_unlock_on_revert,
            auto_unlock_on_commit: settings.lfs_auto_unlock_on_commit,
            auto_unlock_on_revert: settings.lfs_auto_unlock_on_revert,
        },
    }
}

/// Computes whether auto-unlock should run after a commit, honoring an explicit request override.
pub fn should_auto_unlock_on_commit(
    request_override: Option<bool>,
    repo_lfs_config: Option<&LfsLocksConfig>,
    settings: &AppSettings,
) -> bool {
    match request_override {
        Some(explicit) => explicit,
        None => resolve_effective_lfs_policy(repo_lfs_config, settings).auto_unlock_on_commit,
    }
}

/// Computes whether auto-unlock should run after a revert, honoring an explicit request override.
pub fn should_auto_unlock_on_revert(
    request_override: Option<bool>,
    repo_lfs_config: Option<&LfsLocksConfig>,
    settings: &AppSettings,
) -> bool {
    match request_override {
        Some(explicit) => explicit,
        None => resolve_effective_lfs_policy(repo_lfs_config, settings).auto_unlock_on_revert,
    }
}

// ---------------------------------------------------------------------------
// 1. List Active LFS Locks (Background Read-Only Lane)
// ---------------------------------------------------------------------------

/// Lists active Git LFS locks via standard `git lfs locks --json` on the project's
/// Background Read-Only Lane (`BackgroundOperation::LfsLocks`).
pub async fn list_lfs_locks(
    ctx: &WorkflowContext,
    request: &ListLfsLocksRequest,
) -> Result<LfsLocksResponse, AppError> {
    if request.local_only && request.cached_only {
        return Err(AppError::invalid_input(
            "lfs.locks.validate",
            "Cannot combine 'localOnly' and 'cachedOnly' options.",
        ));
    }
    if request.verify && (request.local_only || request.cached_only) {
        return Err(AppError::invalid_input(
            "lfs.locks.validate",
            "Cannot combine 'verify' with 'localOnly' or 'cachedOnly'.",
        ));
    }

    let remote = normalize_optional_remote(request.remote.as_deref(), "lfs.locks.validate")?;
    let verify = request.verify;
    let local_only = request.local_only;
    let cached_only = request.cached_only;

    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let project_id = ctx.handle.project_id().to_string();
    let settings = ctx.project.settings.clone();

    ctx.handle
        .run_background(BackgroundOperation::LfsLocks, move |cancel| async move {
            let loaded_cfg = load_repo_config(&repo_path, &git_dir).ok();
            let repo_lfs = loaded_cfg.as_ref().and_then(|c| c.config.lfs_locks.as_ref());
            let policy = resolve_effective_lfs_policy(repo_lfs, &settings);
            let ssh_public_url = loaded_cfg
                .as_ref()
                .and_then(|c| c.config.ssh_public_url.clone());

            let locks = query_lfs_locks_internal(
                &git,
                &repo_path,
                remote.as_deref(),
                verify,
                local_only,
                cached_only,
                ssh_public_url,
                Some(cancel),
            )
            .await?;

            let total_count = u32::try_from(locks.len()).unwrap_or(u32::MAX);
            Ok(LfsLocksResponse {
                project_id,
                locks,
                total_count,
                verified: verify || local_only,
                policy,
            })
        })
        .await
}

// ---------------------------------------------------------------------------
// 2. Lock Selected Files (Exclusive Mutation Lane)
// ---------------------------------------------------------------------------

/// Locks one or more repository files via standard `git lfs lock --json` on the
/// project's Exclusive Mutation Lane (`MutationOperation::LfsLock`).
pub async fn lock_lfs_files(
    ctx: &WorkflowContext,
    request: &LfsLockFilesRequest,
) -> Result<LfsLockFilesResult, AppError> {
    if request.paths.is_empty() {
        return Err(AppError::invalid_input(
            "lfs.lock.validate",
            "Select at least one file to lock.",
        ));
    }

    let remote = normalize_optional_remote(request.remote.as_deref(), "lfs.lock.validate")?;
    let mut normalized_paths = Vec::with_capacity(request.paths.len());
    let mut seen = HashSet::new();
    for raw in &request.paths {
        let norm = validate_repo_relative_path(raw, "lfs.lock.validate")?;
        if seen.insert(norm.clone()) {
            normalized_paths.push(norm);
        }
    }

    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_mutation(
            MutationOperation::LfsLock,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git_dir = ctx.handle.git_dir();
                let git = ctx.handle.git_runner();
                let ssh_public_url = load_repo_config(repo_path, git_dir)
                    .ok()
                    .and_then(|c| c.config.ssh_public_url);

                let mut locked = Vec::new();
                let mut failed = Vec::new();

                for path in &normalized_paths {
                    let mut cmd = GitCommand::new("lfs")
                        .cwd(repo_path)
                        .args(["lock", "--json"])
                        .stage("lfs.lock")
                        .ssh_public_url(ssh_public_url.clone());
                    if let Some(ref r) = remote {
                        cmd = cmd.arg(format!("--remote={r}"));
                    }
                    cmd = cmd.args(["--", path]);

                    match git.run(cmd).await {
                        Ok(output) => {
                            let item = parse_single_lfs_lock_output(&output.stdout_str(), path);
                            locked.push(item);
                        }
                        Err(err) => {
                            failed.push(LfsLockFailure {
                                target: path.clone(),
                                error: enhance_lfs_error(err, "lfs.lock", Some(path)),
                            });
                        }
                    }
                }

                if locked.is_empty() && !failed.is_empty() {
                    return Err(failed.remove(0).error);
                }

                Ok(LfsLockFilesResult {
                    project_id,
                    locked,
                    failed,
                })
            },
        )
        .await
}

// ---------------------------------------------------------------------------
// 3. Unlock Selected Files / Lock IDs (Exclusive Mutation Lane)
// ---------------------------------------------------------------------------

/// Unlocks one or more repository files or lock IDs via standard `git lfs unlock` on the
/// project's Exclusive Mutation Lane (`MutationOperation::LfsLock`).
pub async fn unlock_lfs_files(
    ctx: &WorkflowContext,
    request: &LfsUnlockFilesRequest,
) -> Result<LfsUnlockFilesResult, AppError> {
    if request.paths.is_empty() && request.ids.is_empty() {
        return Err(AppError::invalid_input(
            "lfs.unlock.validate",
            "Specify at least one file path or lock ID to unlock.",
        ));
    }

    let remote = normalize_optional_remote(request.remote.as_deref(), "lfs.unlock.validate")?;
    let force = request.force;

    let mut normalized_paths = Vec::with_capacity(request.paths.len());
    let mut seen_paths = HashSet::new();
    for raw in &request.paths {
        let norm = validate_repo_relative_path(raw, "lfs.unlock.validate")?;
        if seen_paths.insert(norm.clone()) {
            normalized_paths.push(norm);
        }
    }

    let mut normalized_ids = Vec::with_capacity(request.ids.len());
    let mut seen_ids = HashSet::new();
    for raw_id in &request.ids {
        let trimmed = raw_id.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('-')
            || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(AppError::invalid_input(
                "lfs.unlock.validate",
                format!("Invalid Git LFS lock ID '{raw_id}'."),
            ));
        }
        if seen_ids.insert(trimmed.to_string()) {
            normalized_ids.push(trimmed.to_string());
        }
    }

    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_mutation(
            MutationOperation::LfsLock,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git_dir = ctx.handle.git_dir();
                let git = ctx.handle.git_runner();
                let ssh_public_url = load_repo_config(repo_path, git_dir)
                    .ok()
                    .and_then(|c| c.config.ssh_public_url);

                let mut unlocked_paths = Vec::new();
                let mut unlocked_ids = Vec::new();
                let mut failed = Vec::new();

                for path in &normalized_paths {
                    match run_single_lfs_unlock_path(
                        git,
                        repo_path,
                        path,
                        remote.as_deref(),
                        force,
                        ssh_public_url.clone(),
                        "lfs.unlock",
                    )
                    .await
                    {
                        Ok(()) => unlocked_paths.push(path.clone()),
                        Err(err) => failed.push(LfsLockFailure {
                            target: path.clone(),
                            error: err,
                        }),
                    }
                }

                for id in &normalized_ids {
                    let mut cmd = GitCommand::new("lfs")
                        .cwd(repo_path)
                        .args(["unlock", "--json"])
                        .stage("lfs.unlock")
                        .ssh_public_url(ssh_public_url.clone());
                    if let Some(ref r) = remote {
                        cmd = cmd.arg(format!("--remote={r}"));
                    }
                    if force {
                        cmd = cmd.arg("--force");
                    }
                    cmd = cmd.arg(format!("--id={id}"));

                    match git.run(cmd).await {
                        Ok(_) => unlocked_ids.push(id.clone()),
                        Err(err) => failed.push(LfsLockFailure {
                            target: id.clone(),
                            error: enhance_lfs_error(err, "lfs.unlock", None),
                        }),
                    }
                }

                if unlocked_paths.is_empty() && unlocked_ids.is_empty() && !failed.is_empty() {
                    return Err(failed.remove(0).error);
                }

                Ok(LfsUnlockFilesResult {
                    project_id,
                    unlocked_paths,
                    unlocked_ids,
                    forced: force,
                    failed,
                })
            },
        )
        .await
}

// ---------------------------------------------------------------------------
// 4. Auto-Unlock Hook for Commit & Safe Revert (already inside Mutation Lane)
// ---------------------------------------------------------------------------

/// Best-effort auto-unlock helper invoked after Commit/Push or Safe Revert succeeds.
///
/// Queries currently active LFS locks owned by the user (preferring `--verify --json`, falling
/// back to plain `git lfs locks --json`), intersects them with `affected_paths`, and unlocks
/// only the locked paths. Any LFS communication or unlock failure is surfaced as a structured
/// warning rather than failing an already-completed commit or revert.
pub(crate) async fn auto_unlock_affected_paths_unlocked(
    git: &GitRunner,
    repo_path: &Path,
    git_dir: &Path,
    affected_paths: &[String],
    remote: Option<&str>,
    stage: &str,
) -> (Vec<String>, Vec<AppError>) {
    if affected_paths.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let ssh_public_url = load_repo_config(repo_path, git_dir)
        .ok()
        .and_then(|c| c.config.ssh_public_url);

    // Prefer `--verify --json` so we only attempt to unlock locks owned by us (`is_mine == Some(true)`).
    let active_locks = match query_lfs_locks_internal(
        git,
        repo_path,
        remote,
        true,
        false,
        false,
        ssh_public_url.clone(),
        None,
    )
    .await
    {
        Ok(locks) => locks,
        Err(_) => {
            match query_lfs_locks_internal(
                git,
                repo_path,
                remote,
                false,
                false,
                false,
                ssh_public_url.clone(),
                None,
            )
            .await
            {
                Ok(locks) => locks,
                Err(err) => {
                    return (Vec::new(), vec![enhance_lfs_error(err, stage, None)]);
                }
            }
        }
    };

    let own_locks_by_path: HashMap<String, String> = active_locks
        .into_iter()
        .filter(|lock| lock.is_mine != Some(false))
        .map(|lock| (normalize_lfs_lock_path(&lock.path), lock.id))
        .collect();

    if own_locks_by_path.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let mut unlocked = Vec::new();
    let mut warnings = Vec::new();
    let mut seen = HashSet::new();

    for raw in affected_paths {
        let norm = normalize_lfs_lock_path(raw);
        if !seen.insert(norm.clone()) {
            continue;
        }
        let Some(lock_id) = own_locks_by_path.get(&norm) else {
            continue;
        };

        // When a committed rename or deletion removed `norm` from the working tree, standard
        // `git lfs unlock <path>` rejects missing paths; unlock via `--id=<lock_id>` instead.
        let path_exists = repo_path.join(&norm).exists();
        let unlock_res = if path_exists {
            run_single_lfs_unlock_path(
                git,
                repo_path,
                &norm,
                remote,
                false,
                ssh_public_url.clone(),
                stage,
            )
            .await
        } else if !lock_id.is_empty() {
            run_single_lfs_unlock_id(
                git,
                repo_path,
                lock_id,
                remote,
                false,
                ssh_public_url.clone(),
                stage,
            )
            .await
        } else {
            run_single_lfs_unlock_path(
                git,
                repo_path,
                &norm,
                remote,
                false,
                ssh_public_url.clone(),
                stage,
            )
            .await
        };

        match unlock_res {
            Ok(()) => unlocked.push(norm),
            Err(err) => warnings.push(err),
        }
    }

    (unlocked, warnings)
}

// ---------------------------------------------------------------------------
// Internal helpers & parsers
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct VerifiedLfsLocksJson {
    #[serde(default)]
    ours: Option<Vec<LfsLock>>,
    #[serde(default)]
    theirs: Option<Vec<LfsLock>>,
}

/// Parses stdout from `git lfs locks --verify --json` (`{"ours": [...], "theirs": [...]}`).
pub(crate) fn parse_verified_lfs_locks_json(stdout: &str) -> Result<Vec<LfsLockItem>, AppError> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }

    let parsed: VerifiedLfsLocksJson = serde_json::from_str(trimmed).map_err(|err| {
        AppError::new(
            ErrorCategory::GitCommandFailed,
            "lfs.parse.verify",
            "Unexpected Git LFS Output",
            format!("Failed to parse 'git lfs locks --verify --json' output: {err}"),
            TechnicalDetails::default(),
            vec![RecoveryAction::CopyDiagnosticBundle],
            false,
        )
    })?;

    let mut items = Vec::new();
    for lock in parsed.ours.unwrap_or_default() {
        items.push(lock_to_item(lock, Some(true)));
    }
    for lock in parsed.theirs.unwrap_or_default() {
        items.push(lock_to_item(lock, Some(false)));
    }
    Ok(items)
}

fn lock_to_item(lock: LfsLock, is_mine: Option<bool>) -> LfsLockItem {
    LfsLockItem {
        id: lock.id,
        path: normalize_lfs_lock_path(&lock.path),
        owner: lock.owner.map(|o| o.name),
        locked_at: lock.locked_at,
        is_mine,
    }
}

fn parse_single_lfs_lock_output(stdout: &str, fallback_path: &str) -> LfsLockItem {
    let trimmed = stdout.trim();
    if let Ok(lock) = serde_json::from_str::<LfsLock>(trimmed) {
        return lock_to_item(lock, Some(true));
    }
    if let Ok(mut list) = parse_lfs_locks_json(trimmed) {
        if let Some(lock) = list.pop() {
            return lock_to_item(lock, Some(true));
        }
    }
    LfsLockItem {
        id: String::new(),
        path: normalize_lfs_lock_path(fallback_path),
        owner: None,
        locked_at: String::new(),
        is_mine: Some(true),
    }
}

#[allow(clippy::too_many_arguments)]
async fn query_lfs_locks_internal(
    git: &GitRunner,
    repo_path: &Path,
    remote: Option<&str>,
    verify: bool,
    local_only: bool,
    cached_only: bool,
    ssh_public_url: Option<String>,
    cancel: Option<CancellationToken>,
) -> Result<Vec<LfsLockItem>, AppError> {
    let mut cmd = GitCommand::new("lfs")
        .cwd(repo_path)
        .args(["locks", "--json"])
        .stage("lfs.locks")
        .ssh_public_url(ssh_public_url)
        .maybe_cancel_token(cancel);

    if let Some(r) = remote {
        cmd = cmd.arg(format!("--remote={r}"));
    }
    if verify {
        cmd = cmd.arg("--verify");
    }
    if local_only {
        cmd = cmd.arg("--local");
    }
    if cached_only {
        cmd = cmd.arg("--cached");
    }

    let output = git
        .run(cmd)
        .await
        .map_err(|err| enhance_lfs_error(err, "lfs.locks", None))?;
    let stdout = output.stdout_str();

    if verify {
        parse_verified_lfs_locks_json(&stdout)
    } else {
        let is_mine = local_only.then_some(true);
        let parsed = parse_lfs_locks_json(&stdout)?;
        Ok(parsed
            .into_iter()
            .map(|lock| lock_to_item(lock, is_mine))
            .collect())
    }
}

async fn run_single_lfs_unlock_path(
    git: &GitRunner,
    repo_path: &Path,
    path: &str,
    remote: Option<&str>,
    force: bool,
    ssh_public_url: Option<String>,
    stage: &str,
) -> Result<(), AppError> {
    let mut cmd = GitCommand::new("lfs")
        .cwd(repo_path)
        .args(["unlock", "--json"])
        .stage(stage)
        .ssh_public_url(ssh_public_url);
    if let Some(r) = remote {
        cmd = cmd.arg(format!("--remote={r}"));
    }
    if force {
        cmd = cmd.arg("--force");
    }
    cmd = cmd.args(["--", path]);

    git.run(cmd)
        .await
        .map(|_| ())
        .map_err(|err| enhance_lfs_error(err, stage, Some(path)))
}

async fn run_single_lfs_unlock_id(
    git: &GitRunner,
    repo_path: &Path,
    id: &str,
    remote: Option<&str>,
    force: bool,
    ssh_public_url: Option<String>,
    stage: &str,
) -> Result<(), AppError> {
    let mut cmd = GitCommand::new("lfs")
        .cwd(repo_path)
        .args(["unlock", "--json"])
        .stage(stage)
        .ssh_public_url(ssh_public_url);
    if let Some(r) = remote {
        cmd = cmd.arg(format!("--remote={r}"));
    }
    if force {
        cmd = cmd.arg("--force");
    }
    cmd = cmd.arg(format!("--id={id}"));

    git.run(cmd)
        .await
        .map(|_| ())
        .map_err(|err| enhance_lfs_error(err, stage, None))
}

fn normalize_optional_remote(raw: Option<&str>, stage: &str) -> Result<Option<String>, AppError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    validate_remote_name(trimmed, stage)?;
    Ok(Some(trimmed.to_string()))
}

fn normalize_lfs_lock_path(raw: &str) -> String {
    let replaced = raw.replace('\\', "/");
    replaced
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string()
}

fn enhance_lfs_error(err: AppError, stage: &str, path: Option<&str>) -> AppError {
    if matches!(
        err.category,
        ErrorCategory::Cancelled
            | ErrorCategory::GitAuthSsh
            | ErrorCategory::GitAuthHttps
            | ErrorCategory::Network
    ) {
        return err;
    }

    let stderr_lower = err
        .technical
        .stderr_tail
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();

    if stderr_lower.contains("'lfs' is not a git command")
        || stderr_lower.contains("git-lfs: not found")
        || stderr_lower.contains("git-lfs is not installed")
    {
        let mut tech = *err.technical;
        if let Some(p) = path {
            tech = tech.with_file_path(p);
        }
        return AppError::new(
            ErrorCategory::Platform,
            stage,
            "Git LFS Is Not Installed",
            "Standard Git LFS ('git-lfs') is required for LFS file locking. Install Git LFS and retry.",
            tech,
            vec![
                RecoveryAction::OpenSettings {
                    section: Some("git".to_string()),
                },
                RecoveryAction::Retry,
            ],
            true,
        );
    }

    if stderr_lower.contains("lock already created") || stderr_lower.contains("already locked") {
        let mut tech = *err.technical;
        if let Some(p) = path {
            tech = tech.with_file_path(p);
        }
        let msg = match path {
            Some(p) => format!("File '{p}' is already locked on the Git LFS server."),
            None => "The selected file is already locked on the Git LFS server.".to_string(),
        };
        return AppError::new(
            ErrorCategory::GitCommandFailed,
            stage,
            "File Already Locked",
            msg,
            tech,
            vec![RecoveryAction::Retry],
            true,
        );
    }

    if stderr_lower.contains("uncommitted changes") || stderr_lower.contains("cannot unlock file with uncommitted") {
        let mut tech = *err.technical;
        if let Some(p) = path {
            tech = tech.with_file_path(p);
        }
        let msg = match path {
            Some(p) => format!(
                "Cannot unlock '{p}' because it has uncommitted local changes. Commit, revert, or retry with Force Unlock."
            ),
            None => {
                "Cannot unlock a file with uncommitted local changes. Commit, revert, or retry with Force Unlock."
                    .to_string()
            }
        };
        return AppError::new(
            ErrorCategory::InvalidInput,
            stage,
            "File Has Uncommitted Changes",
            msg,
            tech,
            vec![RecoveryAction::Retry],
            true,
        );
    }

    err
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn resolves_effective_lfs_policy_from_repo_config_and_settings() {
        let mut settings = AppSettings::default();
        assert_eq!(
            resolve_effective_lfs_policy(None, &settings),
            EffectiveLfsLockPolicy {
                enabled: false,
                auto_unlock_on_commit: false,
                auto_unlock_on_revert: false,
            }
        );

        settings.lfs_auto_unlock_on_commit = true;
        assert!(should_auto_unlock_on_commit(None, None, &settings));
        assert!(!should_auto_unlock_on_revert(None, None, &settings));

        // Repo explicitly disables LFS locks -> suppresses settings default unless overridden per request.
        let disabled_repo = LfsLocksConfig {
            enabled: false,
            unlock_on_commit: true,
            unlock_on_revert: true,
        };
        assert!(!should_auto_unlock_on_commit(
            None,
            Some(&disabled_repo),
            &settings
        ));
        assert!(should_auto_unlock_on_commit(
            Some(true),
            Some(&disabled_repo),
            &settings
        ));

        // Repo enables unlockOnCommit & unlockOnRevert -> active even if global settings are false.
        let default_settings = AppSettings::default();
        let enabled_repo = LfsLocksConfig {
            enabled: true,
            unlock_on_commit: true,
            unlock_on_revert: true,
        };
        assert!(should_auto_unlock_on_commit(
            None,
            Some(&enabled_repo),
            &default_settings
        ));
        assert!(should_auto_unlock_on_revert(
            None,
            Some(&enabled_repo),
            &default_settings
        ));
        assert!(!should_auto_unlock_on_commit(
            Some(false),
            Some(&enabled_repo),
            &default_settings
        ));
    }

    #[test]
    fn parses_verified_lfs_locks_json_ours_and_theirs() {
        let raw = r#"{
            "ours": [
                {"id": "10", "path": "Content/Hero.uasset", "owner": {"name": "Alice"}, "locked_at": "2026-12-08T10:00:00Z"}
            ],
            "theirs": [
                {"id": "11", "path": "Content/Map.umap", "owner": {"name": "Bob"}, "locked_at": "2026-12-08T11:00:00Z"}
            ]
        }"#;
        let items = parse_verified_lfs_locks_json(raw).expect("verified locks should parse");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "10");
        assert_eq!(items[0].path, "Content/Hero.uasset");
        assert_eq!(items[0].owner.as_deref(), Some("Alice"));
        assert_eq!(items[0].is_mine, Some(true));

        assert_eq!(items[1].id, "11");
        assert_eq!(items[1].path, "Content/Map.umap");
        assert_eq!(items[1].owner.as_deref(), Some("Bob"));
        assert_eq!(items[1].is_mine, Some(false));
    }
}
