//! Explicit conflict direction mapping and 3-Way Merge Tool verification
//! (`docs/SPECIFICATION.md` Section 4.3).
//!
//! Guarantees unambiguous **Keep Local** vs **Use Server** semantics across both
//! conflict phases:
//! - **Phase 1 (`MERGE_CONFLICTS`):** `HEAD` (stage 2 / `--ours`) is Local;
//!   `MERGE_HEAD` (stage 3 / `--theirs`) is Server.
//! - **Phase 2 (`LOCAL_CONFLICTS`):** `HEAD` (stage 2 / `--ours`) is Server;
//!   `worktreeCommit` (stage 3 / `--theirs`) is Local.
//!
//! All mutating conflict operations acquire the per-worktree lock and validate the
//! on-disk active journal ID and state before mutating anything.
//!
//! For external 3-Way Merge Tools, `$LOCAL` is always the user's version, `$REMOTE`
//! is always the server's version, `$BASE` is the common ancestor (stage 1), and
//! `$MERGED` is the absolute working-tree output path. Both exit code AND actual
//! content/type/existence change + absence of conflict markers (respecting per-path
//! `conflict-marker-size`) are verified before staging a file as resolved.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use clap::Parser;
use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::process::Command;

use crate::cli::{Cli, Command as CliCommand, MergeProxyArgs};
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::{CancellationToken, GitCommand, GitRunner};
use crate::merge_proxy::{run_merge_proxy_with_options, MergeProxyExitCode, MergeProxyOptions};
use crate::platform::process_tree::{configure_command, ProcessTreeGuard};
use crate::tx::journal::{
    gitquay_dir, next_sequence, read_journal, write_journal_atomic, ResolvedConflictChoice,
    TransactionJournal, TransactionState,
};
use crate::tx::preflight::resolve_git_dirs;
use crate::tx::snapshot::worktree_lock;

/// Git's default conflict marker width (`<<<<<<<`, `=======`, `>>>>>>>`, `|||||||`).
pub const DEFAULT_CONFLICT_MARKER_SIZE: usize = 7;

/// Conflict phase determining how Git's stage 2 (`--ours`) and stage 3 (`--theirs`)
/// map to user-facing **Local** vs **Server** versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ConflictPhase {
    /// Phase 1: unpushed local commits (`--ours` / stage 2) vs incoming remote (`--theirs` / stage 3).
    MergeConflicts,
    /// Phase 2: updated server HEAD (`--ours` / stage 2) vs local dirty worktree (`--theirs` / stage 3).
    LocalConflicts,
}

impl ConflictPhase {
    /// Derives the active [`ConflictPhase`] from a [`TransactionState`], if it is a conflict state.
    pub fn from_tx_state(state: TransactionState) -> Option<Self> {
        match state {
            TransactionState::MergeConflicts => Some(Self::MergeConflicts),
            TransactionState::LocalConflicts => Some(Self::LocalConflicts),
            _ => None,
        }
    }
}

/// User-facing conflict resolution direction (consistent across Phase 1 and Phase 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ConflictResolution {
    /// Keep the user's local version (stage 2 in Phase 1, stage 3 in Phase 2).
    KeepLocal,
    /// Use the incoming server/target version (stage 3 in Phase 1, stage 2 in Phase 2).
    UseServer,
}

/// Classification of an unmerged file expressed in user-facing Local vs Server terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ConflictKind {
    BothModified,
    BothAdded,
    DeletedByLocal,
    DeletedByServer,
    BothDeleted,
}

/// Metadata describing a single unmerged file in the active transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ConflictEntry {
    pub path: String,
    pub phase: ConflictPhase,
    pub kind: ConflictKind,
    pub has_base: bool,
    pub has_local: bool,
    pub has_server: bool,
}

/// Raw Git index stage OIDs for an unmerged path (`git ls-files -u -z`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UnmergedStages {
    pub base_oid: Option<String>,
    pub ours_oid: Option<String>,
    pub theirs_oid: Option<String>,
    pub has_symlink_mode: bool,
}

impl UnmergedStages {
    /// Returns `(local_oid, server_oid)` mapped according to `phase`.
    pub(crate) fn local_and_server_oids(&self, phase: ConflictPhase) -> (Option<&str>, Option<&str>) {
        match phase {
            ConflictPhase::MergeConflicts => (self.ours_oid.as_deref(), self.theirs_oid.as_deref()),
            ConflictPhase::LocalConflicts => (self.theirs_oid.as_deref(), self.ours_oid.as_deref()),
        }
    }

    fn classify(&self, phase: ConflictPhase) -> ConflictKind {
        let (local, server) = self.local_and_server_oids(phase);
        match (self.base_oid.is_some(), local.is_some(), server.is_some()) {
            (true, true, true) => ConflictKind::BothModified,
            (false, true, true) => ConflictKind::BothAdded,
            (_, false, true) => ConflictKind::DeletedByLocal,
            (_, true, false) => ConflictKind::DeletedByServer,
            (_, false, false) => ConflictKind::BothDeleted,
        }
    }
}

/// Configuration describing an external 3-Way Merge Tool executable and argument template,
/// or explicitly selecting GitQuay's built-in in-process `merge-proxy` route.
///
/// Argument strings may contain `$BASE`, `$LOCAL`, `$REMOTE`, and `$MERGED` placeholders,
/// which are substituted with the corresponding absolute file paths. The same four variables
/// are also exported in the child process environment (`BASE`, `LOCAL`, `REMOTE`, `MERGED`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MergeToolConfig {
    pub executable: String,
    pub args: Vec<String>,
    /// Explicitly selects GitQuay's built-in in-process `merge-proxy` implementation so the
    /// transaction owns editor process-tree cancellation and staging cleanup directly (resolving
    /// relative path arguments against the repository root).
    ///
    /// Defaults to `false`, meaning `executable` is always spawned as an external process — even
    /// if its filename happens to be `gitquay` or `gitquay.exe`.
    #[serde(default)]
    pub builtin_merge_proxy: bool,
}

/// Verification outcome after an external 3-Way Merge Tool exits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MergeToolVerificationStatus {
    /// Exit code was 0, the file content/type/existence changed, and no conflict markers remain.
    Resolved,
    /// Merge tool exited with a non-zero exit code.
    NonZeroExit,
    /// Merge tool exited 0, but the target file content, type, and existence did not change.
    Unmodified,
    /// Merge tool exited 0 and modified the file, but Git conflict markers still remain.
    ConflictMarkersRemain,
}

/// Result returned from invoking an external 3-Way Merge Tool on a conflicted file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MergeToolResult {
    pub path: String,
    pub resolved: bool,
    pub status: MergeToolVerificationStatus,
    pub exit_code: i32,
    pub message: String,
}

/// Lists all currently unmerged files along with their Local/Server conflict metadata.
pub async fn list_conflicts(
    runner: &GitRunner,
    repo_path: &Path,
    phase: ConflictPhase,
    cancel: Option<CancellationToken>,
) -> Result<Vec<ConflictEntry>, AppError> {
    let stages_map = read_unmerged_stages(runner, repo_path, cancel).await?;
    let mut entries = Vec::with_capacity(stages_map.len());
    for (path, stages) in stages_map {
        let (local, server) = stages.local_and_server_oids(phase);
        entries.push(ConflictEntry {
            path,
            phase,
            kind: stages.classify(phase),
            has_base: stages.base_oid.is_some(),
            has_local: local.is_some(),
            has_server: server.is_some(),
        });
    }
    Ok(entries)
}

/// Resolves a single conflicted file using explicit **Keep Local** or **Use Server** direction
/// mapping appropriate for the active transaction's current conflict phase (`MERGE_CONFLICTS`
/// or `LOCAL_CONFLICTS`).
///
/// Acquires the per-worktree mutation lock and validates the caller-supplied `journal` ID and
/// state against the active on-disk `.git/gitquay/transaction.json` before mutating anything.
pub async fn resolve_conflict(
    runner: &GitRunner,
    repo_path: &Path,
    journal: &TransactionJournal,
    file_path: &str,
    resolution: ConflictResolution,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    let git_dirs = resolve_git_dirs(runner, repo_path, cancel.clone()).await?;
    let lock = worktree_lock(&git_dirs.git_dir);
    let _guard = lock.lock().await;

    let (mut active, phase) = validate_active_conflict_journal(&git_dirs.git_dir, journal, file_path)?;
    resolve_conflict_locked(runner, repo_path, phase, file_path, resolution, cancel.clone()).await?;
    let choice = match resolution {
        ConflictResolution::KeepLocal => ResolvedConflictChoice::KeepLocal,
        ConflictResolution::UseServer => ResolvedConflictChoice::UseServer,
    };
    record_conflict_resolution(
        runner,
        repo_path,
        &git_dirs.git_dir,
        &mut active,
        file_path,
        choice,
        cancel,
    )
    .await?;
    Ok(())
}

/// Resolves multiple conflicted files in sequence under a single per-worktree lock acquisition
/// using the same direction (`KeepLocal` or `UseServer`).
pub async fn resolve_conflicts_bulk(
    runner: &GitRunner,
    repo_path: &Path,
    journal: &TransactionJournal,
    file_paths: &[String],
    resolution: ConflictResolution,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    let git_dirs = resolve_git_dirs(runner, repo_path, cancel.clone()).await?;
    let lock = worktree_lock(&git_dirs.git_dir);
    let _guard = lock.lock().await;

    let (mut active, phase) = validate_active_conflict_journal(&git_dirs.git_dir, journal, "<bulk>")?;
    let choice = match resolution {
        ConflictResolution::KeepLocal => ResolvedConflictChoice::KeepLocal,
        ConflictResolution::UseServer => ResolvedConflictChoice::UseServer,
    };
    for path in file_paths {
        resolve_conflict_locked(runner, repo_path, phase, path, resolution, cancel.clone()).await?;
        record_conflict_resolution(
            runner,
            repo_path,
            &git_dirs.git_dir,
            &mut active,
            path,
            choice,
            cancel.clone(),
        )
        .await?;
    }
    Ok(())
}

async fn resolve_conflict_locked(
    runner: &GitRunner,
    repo_path: &Path,
    phase: ConflictPhase,
    file_path: &str,
    resolution: ConflictResolution,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    let stages_map = read_unmerged_stages(runner, repo_path, cancel.clone()).await?;
    let stages = stages_map.get(file_path).ok_or_else(|| {
        AppError::invalid_input(
            "tx.conflict.resolve",
            format!("File '{file_path}' is not currently unmerged."),
        )
        .with_technical(TechnicalDetails::new().with_file_path(file_path))
    })?;

    // Map user-facing direction to Git's `--ours` (stage 2) vs `--theirs` (stage 3).
    let (use_ours, chosen_exists) = match (phase, resolution) {
        (ConflictPhase::MergeConflicts, ConflictResolution::KeepLocal) => {
            (true, stages.ours_oid.is_some())
        }
        (ConflictPhase::MergeConflicts, ConflictResolution::UseServer) => {
            (false, stages.theirs_oid.is_some())
        }
        (ConflictPhase::LocalConflicts, ConflictResolution::KeepLocal) => {
            (false, stages.theirs_oid.is_some())
        }
        (ConflictPhase::LocalConflicts, ConflictResolution::UseServer) => {
            (true, stages.ours_oid.is_some())
        }
    };

    if chosen_exists {
        let side_flag = if use_ours { "--ours" } else { "--theirs" };
        runner
            .run(
                GitCommand::new("checkout")
                    .cwd(repo_path)
                    .literal_pathspecs()
                    .args([side_flag, "--", file_path])
                    .stage("tx.conflict.checkout")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await?;

        runner
            .run(
                GitCommand::new("add")
                    .cwd(repo_path)
                    .literal_pathspecs()
                    .args(["--", file_path])
                    .stage("tx.conflict.stage")
                    .maybe_cancel_token(cancel),
            )
            .await?;
    } else {
        // Chosen side deleted the file: remove it from both index and working tree.
        runner
            .run(
                GitCommand::new("rm")
                    .cwd(repo_path)
                    .literal_pathspecs()
                    .args(["-f", "--", file_path])
                    .stage("tx.conflict.remove")
                    .maybe_cancel_token(cancel),
            )
            .await?;
    }

    Ok(())
}

/// Validates under the per-worktree lock that `caller_journal` still matches the active
/// on-disk `.git/gitquay/transaction.json` (both `id` and conflict `state`).
fn validate_active_conflict_journal(
    git_dir: &Path,
    caller_journal: &TransactionJournal,
    file_path: &str,
) -> Result<(TransactionJournal, ConflictPhase), AppError> {
    let active = read_journal(git_dir)?.ok_or_else(|| {
        AppError::transaction_failed(
            "tx.conflict.stale_transaction",
            format!(
                "Cannot resolve '{file_path}': transaction '{}' is no longer active.",
                caller_journal.id
            ),
            TechnicalDetails::new().with_file_path(file_path),
        )
    })?;

    if active.id != caller_journal.id {
        return Err(AppError::transaction_failed(
            "tx.conflict.stale_transaction",
            format!(
                "Cannot resolve '{file_path}': stale transaction '{}' does not match active transaction '{}'.",
                caller_journal.id, active.id
            ),
            TechnicalDetails::new().with_file_path(file_path),
        ));
    }

    if active.state != caller_journal.state {
        return Err(AppError::transaction_failed(
            "tx.conflict.stale_state",
            format!(
                "Cannot resolve '{file_path}': transaction '{}' moved from {:?} to {:?}.",
                active.id, caller_journal.state, active.state
            ),
            TechnicalDetails::new().with_file_path(file_path),
        ));
    }

    let phase = ConflictPhase::from_tx_state(active.state).ok_or_else(|| {
        AppError::transaction_failed(
            "tx.conflict.resolve",
            format!(
                "Cannot resolve conflict for '{file_path}': transaction '{}' is in state {:?}, not a conflict state.",
                active.id, active.state
            ),
            TechnicalDetails::new().with_file_path(file_path),
        )
    })?;

    Ok((active, phase))
}

async fn record_conflict_resolution(
    runner: &GitRunner,
    repo_path: &Path,
    git_dir: &Path,
    active: &mut TransactionJournal,
    file_path: &str,
    choice: ResolvedConflictChoice,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    let mut dirty = active
        .resolved_conflicts
        .insert(file_path.to_string(), choice)
        != Some(choice);
    if !active.conflicted_paths.iter().any(|p| p == file_path) {
        active.conflicted_paths.push(file_path.to_string());
        dirty = true;
    }
    if active.state == TransactionState::LocalConflicts {
        let before_len = active.pending_local_conflicts.len();
        active.pending_local_conflicts.retain(|p| p != file_path);
        if active.pending_local_conflicts.len() != before_len {
            dirty = true;
            // When the last Phase 2 conflict is resolved, immediately snapshot the resolved
            // index tree so an external `git reset --hard HEAD` before Continue is detected.
            if active.pending_local_conflicts.is_empty() {
                let out = runner
                    .run(
                        GitCommand::new("write-tree")
                            .cwd(repo_path)
                            .stage("tx.conflict.write_tree")
                            .maybe_cancel_token(cancel),
                    )
                    .await?;
                active.expected_review_index_tree = Some(out.stdout_str().trim().to_string());
            }
        }
    }
    if dirty {
        write_journal_atomic(git_dir, active)?;
    }
    Ok(())
}

/// Content/type/existence snapshot of a target merged path taken right before and after
/// launching an external 3-Way Merge Tool. Timestamp-only touches are NOT treated as changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileSnapshot {
    Missing,
    File(Vec<u8>),
    Symlink(PathBuf),
    Directory,
}

impl FileSnapshot {
    /// Captures a content/type/existence snapshot of `path` using `symlink_metadata`.
    pub fn capture(path: &Path) -> Result<Self, AppError> {
        Self::capture_at_stage(path, "tx.merge_tool.snapshot")
    }

    /// Captures a content/type/existence snapshot of `path` attributing I/O errors to `stage`.
    pub fn capture_at_stage(path: &Path, stage: &str) -> Result<Self, AppError> {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                let ft = meta.file_type();
                if ft.is_symlink() {
                    let target = fs::read_link(path).map_err(|err| {
                        AppError::io(
                            stage,
                            format!(
                                "Failed to read symlink target '{}' around merge tool: {err}",
                                path.display()
                            ),
                            Some(path.display().to_string()),
                        )
                    })?;
                    Ok(Self::Symlink(target))
                } else if ft.is_dir() {
                    Ok(Self::Directory)
                } else {
                    let bytes = fs::read(path).map_err(|err| {
                        AppError::io(
                            stage,
                            format!(
                                "Failed to read '{}' around merge tool: {err}",
                                path.display()
                            ),
                            Some(path.display().to_string()),
                        )
                    })?;
                    Ok(Self::File(bytes))
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(Self::Missing),
            Err(err) => Err(AppError::io(
                stage,
                format!(
                    "Failed to inspect '{}' around merge tool: {err}",
                    path.display()
                ),
                Some(path.display().to_string()),
            )),
        }
    }

    /// Returns `true` if the path existed on disk when captured.
    pub fn existed(&self) -> bool {
        !matches!(self, Self::Missing)
    }

    /// Returns the raw file bytes when captured as a regular file.
    pub fn file_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::File(bytes) => Some(bytes.as_slice()),
            _ => None,
        }
    }
}

/// Verifies the outcome of an external 3-Way Merge Tool using exit code, actual
/// content/type/existence change (rejecting timestamp-only touches), and absence of Git
/// conflict markers of width `marker_size`.
pub fn verify_merge_tool_output(
    exit_code: i32,
    before: &FileSnapshot,
    after: &FileSnapshot,
    marker_size: usize,
) -> MergeToolVerificationStatus {
    // Verification 1: Exit code must be 0.
    if exit_code != 0 {
        return MergeToolVerificationStatus::NonZeroExit;
    }

    // Verification 2: File content, type, or existence must have changed (timestamp-only touches rejected).
    if before == after {
        return MergeToolVerificationStatus::Unmodified;
    }

    // Verification 3: If the file exists as a regular file, it must not contain unresolved
    // Git conflict markers matching the effective `conflict-marker-size`.
    if let Some(after_bytes) = after.file_bytes() {
        if has_conflict_markers_with_size(after_bytes, marker_size) {
            return MergeToolVerificationStatus::ConflictMarkersRemain;
        }
    }

    MergeToolVerificationStatus::Resolved
}

/// RAII cleanup guard for the temporary `$BASE`/`$LOCAL`/`$REMOTE` extraction directory.
struct MergeTmpDirGuard {
    dir: PathBuf,
}

impl Drop for MergeTmpDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Invokes an external 3-Way Merge Tool on a single conflicted file, consistently mapping:
/// - `$LOCAL` = user's version (stage 2 in Phase 1, stage 3 in Phase 2)
/// - `$REMOTE` = server's version (stage 3 in Phase 1, stage 2 in Phase 2)
/// - `$BASE` = common ancestor (stage 1)
/// - `$MERGED` = absolute working-tree output file
///
/// Acquires the per-worktree mutation lock, validates the active on-disk journal ID and
/// state, and verifies BOTH exit code (`== 0`) AND actual content/type/existence change +
/// absence of Git conflict markers (using the effective per-path `conflict-marker-size`)
/// before staging the file as resolved.
pub async fn invoke_merge_tool(
    runner: &GitRunner,
    repo_path: &Path,
    git_dir: &Path,
    journal: &TransactionJournal,
    file_path: &str,
    tool: &MergeToolConfig,
    cancel: Option<CancellationToken>,
) -> Result<MergeToolResult, AppError> {
    if !tool.builtin_merge_proxy && tool.executable.trim().is_empty() {
        return Err(AppError::invalid_input(
            "tx.merge_tool.config",
            "3-Way Merge Tool executable path must not be empty.",
        ));
    }

    let abs_repo_path = std::path::absolute(repo_path).map_err(|err| {
        AppError::io(
            "tx.merge_tool.prepare",
            format!(
                "Failed to resolve absolute repository path '{}': {err}",
                repo_path.display()
            ),
            Some(repo_path.display().to_string()),
        )
    })?;
    let abs_git_dir = std::path::absolute(git_dir).map_err(|err| {
        AppError::io(
            "tx.merge_tool.prepare",
            format!(
                "Failed to resolve absolute Git directory '{}': {err}",
                git_dir.display()
            ),
            Some(git_dir.display().to_string()),
        )
    })?;

    let lock = worktree_lock(&abs_git_dir);
    let _guard = lock.lock().await;

    let (mut active, phase) =
        validate_active_conflict_journal(&abs_git_dir, journal, file_path)?;

    let stages_map = read_unmerged_stages(runner, &abs_repo_path, cancel.clone()).await?;
    let stages = stages_map.get(file_path).ok_or_else(|| {
        AppError::invalid_input(
            "tx.merge_tool.invoke",
            format!("File '{file_path}' is not currently unmerged."),
        )
        .with_technical(TechnicalDetails::new().with_file_path(file_path))
    })?;

    // Reject symlink conflicts or symlink ancestors BEFORE launching an external merge tool
    // so a tool writing to `$MERGED` can never follow a symlink outside the worktree.
    let merged_path = validate_merge_tool_target_path(&abs_repo_path, file_path)?;
    let before = FileSnapshot::capture(&merged_path)?;
    if stages.has_symlink_mode || matches!(before, FileSnapshot::Symlink(_)) {
        return Err(AppError::invalid_input(
            "tx.merge_tool.symlink_unsupported",
            format!(
                "Cannot launch an external 3-Way Merge Tool for symlink path '{file_path}'. Resolve symlink conflicts with Keep Local or Use Server instead."
            ),
        )
        .with_technical(TechnicalDetails::new().with_file_path(file_path)));
    }

    let (local_oid, server_oid) = stages.local_and_server_oids(phase);
    let base_oid = stages.base_oid.as_deref();

    let marker_size =
        resolve_conflict_marker_size(runner, &abs_repo_path, file_path, cancel.clone()).await?;

    // Prepare isolated absolute temp directory under `<abs_git_dir>/gitquay/merge_tmp/<tx-id>-<seq>/`.
    let tmp_dir = gitquay_dir(&abs_git_dir)
        .join("merge_tmp")
        .join(format!("{}-{}", journal.id, next_sequence()));
    fs::create_dir_all(&tmp_dir).map_err(|err| {
        AppError::io(
            "tx.merge_tool.prepare",
            format!(
                "Failed to create temporary merge directory '{}': {err}",
                tmp_dir.display()
            ),
            Some(tmp_dir.display().to_string()),
        )
    })?;
    let _tmp_guard = MergeTmpDirGuard {
        dir: tmp_dir.clone(),
    };

    let filename_suffix = Path::new(file_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");

    let base_path = tmp_dir.join(format!("BASE.{filename_suffix}"));
    let local_path = tmp_dir.join(format!("LOCAL.{filename_suffix}"));
    let remote_path = tmp_dir.join(format!("REMOTE.{filename_suffix}"));

    write_blob_or_empty(
        runner,
        &abs_repo_path,
        file_path,
        "BASE",
        base_oid,
        &base_path,
        cancel.clone(),
    )
    .await?;
    write_blob_or_empty(
        runner,
        &abs_repo_path,
        file_path,
        "LOCAL",
        local_oid,
        &local_path,
        cancel.clone(),
    )
    .await?;
    write_blob_or_empty(
        runner,
        &abs_repo_path,
        file_path,
        "REMOTE",
        server_oid,
        &remote_path,
        cancel.clone(),
    )
    .await?;

    let base_str = base_path.display().to_string();
    let local_str = local_path.display().to_string();
    let remote_str = remote_path.display().to_string();
    let merged_str = merged_path.display().to_string();

    let substituted_args: Vec<String> = tool
        .args
        .iter()
        .map(|arg| {
            arg.replace("$BASE", &base_str)
                .replace("$LOCAL", &local_str)
                .replace("$REMOTE", &remote_str)
                .replace("$MERGED", &merged_str)
        })
        .collect();

    let exit_code = if tool.builtin_merge_proxy {
        // Built-in `merge-proxy` route was explicitly selected on `MergeToolConfig`: execute
        // in-process with `base_dir: Some(abs_repo_path)` (preserving repository-relative path
        // resolution matching external tool CWD) and direct ownership of cancellation/cleanup.
        let proxy_args = parse_builtin_merge_proxy_args(&substituted_args)?;
        let proxy_opts = MergeProxyOptions {
            conflict_marker_size: marker_size,
            temp_root: Some(tmp_dir.join("proxy")),
            base_dir: Some(abs_repo_path.clone()),
            cancel_token: cancel.clone(),
        };
        match run_merge_proxy_with_options(&proxy_args, proxy_opts).await {
            Ok(_) => 0,
            Err(err) => match err.exit_code {
                MergeProxyExitCode::Cancelled
                | MergeProxyExitCode::LaunchFailed
                | MergeProxyExitCode::OutputWriteFailed => return Err(err.error),
                MergeProxyExitCode::InvalidArguments
                | MergeProxyExitCode::EditorFailed
                | MergeProxyExitCode::MergeUnsaved
                | MergeProxyExitCode::ConflictMarkersRemain
                | MergeProxyExitCode::Success => err.exit_code.code(),
            },
        }
    } else {
        run_external_merge_process(
            &tool.executable,
            &substituted_args,
            &abs_repo_path,
            &base_str,
            &local_str,
            &remote_str,
            &merged_str,
            cancel.clone(),
        )
        .await?
    };

    let after = FileSnapshot::capture(&merged_path)?;

    match verify_merge_tool_output(exit_code, &before, &after, marker_size) {
        MergeToolVerificationStatus::NonZeroExit => {
            return Ok(MergeToolResult {
                path: file_path.to_string(),
                resolved: false,
                status: MergeToolVerificationStatus::NonZeroExit,
                exit_code,
                message: format!(
                    "Merge tool exited with non-zero status {exit_code}; '{file_path}' remains unresolved."
                ),
            });
        }
        MergeToolVerificationStatus::Unmodified => {
            return Ok(MergeToolResult {
                path: file_path.to_string(),
                resolved: false,
                status: MergeToolVerificationStatus::Unmodified,
                exit_code,
                message: format!(
                    "Merge tool exited cleanly, but '{file_path}' content/type/existence was not modified; file remains unresolved."
                ),
            });
        }
        MergeToolVerificationStatus::ConflictMarkersRemain => {
            return Ok(MergeToolResult {
                path: file_path.to_string(),
                resolved: false,
                status: MergeToolVerificationStatus::ConflictMarkersRemain,
                exit_code,
                message: format!(
                    "'{file_path}' still contains Git conflict markers (marker size {marker_size}) after merge tool exited; file remains unresolved."
                ),
            });
        }
        MergeToolVerificationStatus::Resolved => {}
    }

    // All verifications passed: stage the resolved file (or remove if deleted by the merge tool).
    if after.existed() {
        runner
            .run(
                GitCommand::new("add")
                    .cwd(&abs_repo_path)
                    .literal_pathspecs()
                    .args(["--", file_path])
                    .stage("tx.merge_tool.stage")
                    .maybe_cancel_token(cancel),
            )
            .await?;
    } else {
        runner
            .run(
                GitCommand::new("rm")
                    .cwd(&abs_repo_path)
                    .literal_pathspecs()
                    .args(["-f", "--", file_path])
                    .stage("tx.merge_tool.remove")
                    .maybe_cancel_token(cancel),
            )
            .await?;
    }

    record_conflict_resolution(
        runner,
        &abs_repo_path,
        &abs_git_dir,
        &mut active,
        file_path,
        ResolvedConflictChoice::ThreeWayMerge,
        None,
    )
    .await?;

    Ok(MergeToolResult {
        path: file_path.to_string(),
        resolved: true,
        status: MergeToolVerificationStatus::Resolved,
        exit_code,
        message: format!("'{file_path}' was resolved via external 3-Way Merge Tool and staged."),
    })
}

/// Checks whether text bytes contain unresolved Git conflict markers using the default
/// marker width (`7`). Binary files (containing NUL bytes) return `false`.
pub fn has_conflict_markers(bytes: &[u8]) -> bool {
    has_conflict_markers_with_size(bytes, DEFAULT_CONFLICT_MARKER_SIZE)
}

/// Checks whether text bytes contain unresolved Git conflict markers of width `marker_size`
/// (e.g. `conflict-marker-size` from `.gitattributes`). Binary files return `false`.
///
/// Matches marker byte runs directly without heap allocation so arbitrary widths (including
/// `usize::MAX`) can never panic or exhaust memory.
pub fn has_conflict_markers_with_size(bytes: &[u8], marker_size: usize) -> bool {
    if bytes.contains(&0) {
        return false;
    }
    let width = marker_size.max(1);
    let mut saw_open = false;

    for raw_line in bytes.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if starts_with_marker_run(line, b'<', width)
            || starts_with_marker_run(line, b'>', width)
            || starts_with_marker_run(line, b'|', width)
        {
            return true;
        }
        if saw_open && is_exact_marker_run(line, b'=', width) {
            return true;
        }
        if line.len() >= width && line[..width].iter().all(|&b| b == b'<') {
            saw_open = true;
        }
    }
    false
}

fn starts_with_marker_run(line: &[u8], ch: u8, width: usize) -> bool {
    line.len() >= width
        && line[..width].iter().all(|&b| b == ch)
        && (line.len() == width || line[width] == b' ')
}

fn is_exact_marker_run(line: &[u8], ch: u8, width: usize) -> bool {
    line.len() == width && line.iter().all(|&b| b == ch)
}

/// Resolves the effective `conflict-marker-size` Git attribute for `file_path`, defaulting to `7`.
///
/// Matches Git's own `int` attribute bounds (`1..=i32::MAX`); invalid, non-positive, or
/// overflowing values safely fall back to [`DEFAULT_CONFLICT_MARKER_SIZE`].
async fn resolve_conflict_marker_size(
    runner: &GitRunner,
    repo_path: &Path,
    file_path: &str,
    cancel: Option<CancellationToken>,
) -> Result<usize, AppError> {
    let output = runner
        .run(
            GitCommand::new("check-attr")
                .cwd(repo_path)
                .literal_pathspecs()
                .args(["-z", "conflict-marker-size", "--", file_path])
                .stage("tx.merge_tool.check_attr")
                .maybe_cancel_token(cancel),
        )
        .await?;

    let parts: Vec<&[u8]> = output.stdout.split(|&b| b == 0).collect();
    if parts.len() >= 3 {
        if let Ok(val) = std::str::from_utf8(parts[2]) {
            if let Ok(parsed) = val.trim().parse::<u32>() {
                if (1..=(i32::MAX as u32)).contains(&parsed) {
                    return Ok(parsed as usize);
                }
            }
        }
    }

    Ok(DEFAULT_CONFLICT_MARKER_SIZE)
}

/// Parses `git ls-files -u -z` to obtain Stage 1 (base), Stage 2 (ours), and Stage 3 (theirs)
/// blob OIDs for every unmerged path in the index.
pub(crate) async fn read_unmerged_stages(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<BTreeMap<String, UnmergedStages>, AppError> {
    let output = runner
        .run(
            GitCommand::new("ls-files")
                .cwd(repo_path)
                .args(["-u", "-z"])
                .stage("tx.conflict.list")
                .maybe_cancel_token(cancel),
        )
        .await?;

    parse_ls_files_unmerged_z(&output.stdout)
}

/// Parses raw NUL-delimited stdout from `git ls-files -u -z`.
///
/// Each record has the form `<mode> <oid> <stage>\t<path>\0`.
pub(crate) fn parse_ls_files_unmerged_z(
    bytes: &[u8],
) -> Result<BTreeMap<String, UnmergedStages>, AppError> {
    let mut map: BTreeMap<String, UnmergedStages> = BTreeMap::new();

    for record in bytes.split(|&b| b == 0) {
        if record.is_empty() {
            continue;
        }
        let Some(tab_pos) = record.iter().position(|&b| b == b'\t') else {
            return Err(AppError::internal(
                "tx.conflict.parse",
                "Unexpected 'git ls-files -u -z' record missing tab separator.",
            ));
        };
        let meta = std::str::from_utf8(&record[..tab_pos]).map_err(|err| {
            AppError::internal(
                "tx.conflict.parse",
                format!("Invalid UTF-8 in 'git ls-files -u -z' metadata: {err}"),
            )
        })?;
        let path = std::str::from_utf8(&record[tab_pos + 1..]).map_err(|err| {
            AppError::new(
                ErrorCategory::InvalidInput,
                "tx.conflict.parse",
                "Unsupported Non-UTF-8 Path",
                format!(
                    "Git reported an unmerged path containing non-UTF-8 bytes (offset {}).",
                    err.valid_up_to()
                ),
                TechnicalDetails::default(),
                vec![RecoveryAction::CopyDiagnosticBundle],
                false,
            )
        })?;

        let parts: Vec<&str> = meta.split_whitespace().collect();
        if parts.len() != 3 {
            return Err(AppError::internal(
                "tx.conflict.parse",
                format!("Malformed 'git ls-files -u -z' metadata '{meta}'."),
            ));
        }
        let mode = parts[0];
        let oid = parts[1].to_string();
        let stage = parts[2];

        let entry = map.entry(path.to_string()).or_default();
        if mode == "120000" {
            entry.has_symlink_mode = true;
        }
        match stage {
            "1" => entry.base_oid = Some(oid),
            "2" => entry.ours_oid = Some(oid),
            "3" => entry.theirs_oid = Some(oid),
            _ => {}
        }
    }

    Ok(map)
}

fn validate_merge_tool_target_path(
    abs_repo_path: &Path,
    file_path: &str,
) -> Result<PathBuf, AppError> {
    let mut current = PathBuf::from(abs_repo_path);
    let mut parts = Vec::new();
    for comp in Path::new(file_path).components() {
        match comp {
            Component::Normal(p) => parts.push(p),
            _ => {
                return Err(AppError::invalid_input(
                    "tx.merge_tool.unsafe_path",
                    format!("Refusing to invoke merge tool on unsafe path '{file_path}'."),
                )
                .with_technical(TechnicalDetails::new().with_file_path(file_path)));
            }
        }
    }
    if parts.is_empty() {
        return Err(AppError::invalid_input(
            "tx.merge_tool.unsafe_path",
            "Merge tool target path must not be empty.",
        ));
    }
    for dir_part in &parts[..parts.len() - 1] {
        current.push(dir_part);
        if let Ok(meta) = fs::symlink_metadata(&current) {
            if crate::platform::fs_ops::is_symlink_or_junction(&meta) {
                return Err(AppError::invalid_input(
                    "tx.merge_tool.symlink_unsupported",
                    format!(
                        "Cannot launch 3-Way Merge Tool for '{file_path}': ancestor '{}' is a symlink.",
                        current.display()
                    ),
                )
                .with_technical(TechnicalDetails::new().with_file_path(file_path)));
            }
        }
    }
    current.push(parts[parts.len() - 1]);
    Ok(current)
}

/// Materializes a Git blob through configured filters (including Git LFS smudge) for
/// `file_path` using `git cat-file --filters --path=<file_path> <oid>`, surfacing a
/// structured error if filter execution fails or an unsmudged LFS pointer remains.
pub(crate) async fn materialize_blob_filtered(
    runner: &GitRunner,
    repo_path: &Path,
    file_path: &str,
    stage_label: &str,
    blob_oid: &str,
    error_stage: &str,
    cancel: Option<CancellationToken>,
) -> Result<Vec<u8>, AppError> {
    let path_flag = format!("--path={file_path}");
    let output = runner
        .run(
            GitCommand::new("cat-file")
                .cwd(repo_path)
                .args(["--filters", &path_flag, blob_oid])
                .stage(error_stage)
                .maybe_cancel_token(cancel),
        )
        .await
        .map_err(|err| {
            if err.category == ErrorCategory::Cancelled {
                return err;
            }
            AppError::new(
                err.category,
                error_stage,
                "Failed to Materialize File Revision",
                format!(
                    "Could not materialize {stage_label} revision of '{file_path}' through Git filters (for example, Git LFS may be missing or the LFS object may not be downloaded locally)."
                ),
                (*err.technical).with_file_path(file_path),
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

    if crate::workflows::commit_revert::is_git_lfs_pointer(&output.stdout) {
        return Err(AppError::new(
            ErrorCategory::Platform,
            format!("{error_stage}.lfs_unavailable"),
            "Git LFS Asset Content Unavailable",
            format!(
                "The {stage_label} revision of '{file_path}' is an unsmudged Git LFS pointer. Ensure Git LFS is installed, configured, and the LFS object is available locally before merging or diffing."
            ),
            TechnicalDetails::new().with_file_path(file_path),
            vec![
                RecoveryAction::Retry,
                RecoveryAction::OpenSettings {
                    section: Some("git".to_string()),
                },
            ],
            true,
        ));
    }

    Ok(output.stdout)
}

async fn write_blob_or_empty(
    runner: &GitRunner,
    repo_path: &Path,
    file_path: &str,
    stage_label: &str,
    oid: Option<&str>,
    dest: &Path,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    let content = match oid {
        Some(blob_oid) => {
            materialize_blob_filtered(
                runner,
                repo_path,
                file_path,
                stage_label,
                blob_oid,
                "tx.merge_tool.extract_blob",
                cancel,
            )
            .await?
        }
        None => Vec::new(),
    };

    fs::write(dest, content).map_err(|err| {
        AppError::io(
            "tx.merge_tool.prepare",
            format!("Failed to write merge input '{}': {err}", dest.display()),
            Some(dest.display().to_string()),
        )
    })
}

/// Parses the substituted argument vector for an explicitly selected built-in `merge-proxy`
/// [`MergeToolConfig`].
fn parse_builtin_merge_proxy_args(args: &[String]) -> Result<MergeProxyArgs, AppError> {
    let argv = std::iter::once("gitquay").chain(args.iter().map(String::as_str));
    match Cli::try_parse_from(argv) {
        Ok(Cli {
            command: Some(CliCommand::MergeProxy(proxy_args)),
        }) => Ok(proxy_args),
        Ok(_) => Err(AppError::invalid_input(
            "tx.merge_tool.config",
            "Built-in merge-proxy tool configuration must specify the 'merge-proxy' subcommand.",
        )),
        Err(err) => Err(AppError::invalid_input(
            "tx.merge_tool.config",
            format!("Invalid built-in merge-proxy arguments: {err}"),
        )),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_external_merge_process(
    executable: &str,
    args: &[String],
    repo_path: &Path,
    base_str: &str,
    local_str: &str,
    remote_str: &str,
    merged_str: &str,
    cancel: Option<CancellationToken>,
) -> Result<i32, AppError> {
    let mut cmd = Command::new(executable);
    cmd.args(args)
        .current_dir(repo_path)
        .env("BASE", base_str)
        .env("LOCAL", local_str)
        .env("REMOTE", remote_str)
        .env("MERGED", merged_str)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    configure_command(&mut cmd, true);

    let mut child = cmd.spawn().map_err(|err| {
        AppError::io(
            "tx.merge_tool.spawn",
            format!("Failed to launch 3-Way Merge Tool '{executable}': {err}"),
            Some(executable.to_string()),
        )
    })?;

    let mut guard = ProcessTreeGuard::attach_and_resume(&mut child).map_err(|err| {
        let _ = child.start_kill();
        AppError::platform(
            "tx.merge_tool.spawn",
            format!("Failed to attach process-tree guard to merge tool '{executable}': {err}"),
        )
    })?;

    let status = if let Some(ref token) = cancel {
        tokio::select! {
            biased;
            _ = token.cancelled() => {
                guard.terminate(&mut child).await;
                return Err(AppError::new(
                    ErrorCategory::Cancelled,
                    "tx.merge_tool.invoke",
                    "Merge Tool Cancelled",
                    "External 3-Way Merge Tool was cancelled.",
                    TechnicalDetails::new().with_command(executable),
                    Vec::new(),
                    true,
                ));
            }
            res = child.wait() => res.map_err(|err| {
                AppError::io(
                    "tx.merge_tool.wait",
                    format!("Failed waiting for 3-Way Merge Tool '{executable}': {err}"),
                    Some(executable.to_string()),
                )
            })?
        }
    } else {
        child.wait().await.map_err(|err| {
            AppError::io(
                "tx.merge_tool.wait",
                format!("Failed waiting for 3-Way Merge Tool '{executable}': {err}"),
                Some(executable.to_string()),
            )
        })?
    };

    guard.disarm();
    Ok(status.code().unwrap_or(-1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_marker_detection_catches_standard_diff3_and_custom_size_markers() {
        assert!(has_conflict_markers(
            b"line1\n<<<<<<< HEAD\nlocal\n=======\nserver\n>>>>>>> origin/main\n"
        ));
        assert!(has_conflict_markers(
            b"<<<<<<< ours\nlocal\n||||||| base\norig\n=======\nserver\n>>>>>>> theirs\n"
        ));
        assert!(has_conflict_markers(b"<<<<<<< HEAD\npartial\n"));
        assert!(has_conflict_markers(b"partial\n>>>>>>> branch\n"));
        // Custom conflict-marker-size = 10.
        assert!(has_conflict_markers_with_size(
            b"<<<<<<<<<< HEAD\nlocal\n==========\nserver\n>>>>>>>>>> server\n",
            10
        ));
        // Plain markdown heading underline must not false-positive.
        assert!(!has_conflict_markers(b"Heading\n=======\nBody text\n"));
        // Binary files with NUL bytes must not false-positive.
        assert!(!has_conflict_markers(b"\x00<<<<<<< \x00=======\x00>>>>>>> "));
        // Clean resolved text.
        assert!(!has_conflict_markers(b"clean resolved content\n"));
    }

    #[test]
    fn parses_ls_files_unmerged_z_stages_correctly() {
        let raw = b"100644 1111111111111111111111111111111111111111 1\tsrc/a.txt\0\
                    100644 2222222222222222222222222222222222222222 2\tsrc/a.txt\0\
                    100644 3333333333333333333333333333333333333333 3\tsrc/a.txt\0\
                    100644 4444444444444444444444444444444444444444 1\tdel.txt\0\
                    100644 5555555555555555555555555555555555555555 2\tdel.txt\0";

        let parsed = parse_ls_files_unmerged_z(raw).expect("parse should succeed");
        assert_eq!(parsed.len(), 2);

        let a = &parsed["src/a.txt"];
        assert_eq!(a.classify(ConflictPhase::MergeConflicts), ConflictKind::BothModified);
        assert_eq!(a.classify(ConflictPhase::LocalConflicts), ConflictKind::BothModified);

        // `del.txt` has base (1) and ours (2), missing theirs (3):
        // - In Phase 1 (MERGE_CONFLICTS): ours=Local, theirs=Server -> DeletedByServer
        // - In Phase 2 (LOCAL_CONFLICTS): ours=Server, theirs=Local -> DeletedByLocal
        let del = &parsed["del.txt"];
        assert_eq!(
            del.classify(ConflictPhase::MergeConflicts),
            ConflictKind::DeletedByServer
        );
        assert_eq!(
            del.classify(ConflictPhase::LocalConflicts),
            ConflictKind::DeletedByLocal
        );
    }
}
