//! Guaranteed atomic rollback, crash recovery, and external Git state abort
//! (`docs/SPECIFICATION.md` Section 4.4).
//!
//! **Cancel** and **Crash Recovery** share the exact same internal [`rollback_transaction`] code path:
//! 1. Refuse destructive rollback if the transaction already committed to `FINALIZING`.
//! 2. If `journal.state == ROLLING_BACK && journal.cleanup_only`, all Git restorations completed
//!    before the prior interruption; skip destructive Git commands and only finish idempotent
//!    ref + journal cleanup.
//! 3. Otherwise verify Git operation ownership (`MERGE_HEAD`/`CHERRY_PICK_HEAD` belong to this
//!    transaction, no external `REBASE_HEAD`), verify branch attachment (so an unrelated branch
//!    is never moved to `originalHead`), and verify all required snapshot objects exist in Git's
//!    ODB BEFORE executing any destructive abort or reset.
//! 4. Persist `ROLLING_BACK` (`cleanup_only = false`) in `.git/gitquay/transaction.json`.
//! 5. Abort `MERGE_HEAD` and/or `CHERRY_PICK_HEAD` if present.
//! 6. For `SwitchBranch`, restore `HEAD` branch attachment BEFORE `git reset --hard <originalHead>`.
//! 7. If `hasLocalChanges`: `read-tree --reset -u <worktreeCommit>`, `reset --mixed <originalHead>`,
//!    `read-tree <indexTree>`.
//! 8. Persist `ROLLING_BACK` with `cleanup_only = true` BEFORE unpinning any refs.
//! 9. Delete `refs/gitquay/tx/<id>/*` and `.git/gitquay/transaction.json`.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::{CancellationToken, GitCommand, GitRunner};
use crate::tx::journal::{
    delete_journal, delete_raw_worktree_dir, raw_worktree_dir, read_journal, sha256_hex, sync_dir,
    validate_safe_path_component, write_journal_atomic, TransactionJournal, TransactionOperation,
    TransactionState,
};
use crate::tx::preflight::{
    detect_external_git_state, detect_non_gitquay_git_state, resolve_git_dirs, ExternalGitState,
    ExternalGitStateKind, GitDirs,
};
use crate::tx::snapshot::{cleanup_tx_refs, worktree_lock};

/// Startup / inspection recovery state for a repository (`docs/SPECIFICATION.md` §4.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RecoveryState {
    /// Repository has no active GitQuay transaction journal and no external Git state.
    Clean,
    /// An unfinished `.git/gitquay/transaction.json` exists (`RECOVERY_REQUIRED`).
    ///
    /// Offers **Rollback to Pre-Operation State**, **Resume Conflict Resolution**, or
    /// **Mark as Manually Resolved**.
    #[serde(rename_all = "camelCase")]
    TransactionRecoveryRequired {
        /// Journal presented in [`TransactionState::RecoveryRequired`] state for UI display.
        journal: Box<TransactionJournal>,
        /// The last persisted [`TransactionState`] before the interruption.
        interrupted_state: TransactionState,
        /// Repository-relative paths currently unmerged in the index.
        unmerged_files: Vec<String>,
        /// Whether rolling back to the exact pre-operation state is safe and permitted.
        can_rollback: bool,
        /// Whether resuming conflict resolution, review, or terminal cleanup is possible.
        can_resume: bool,
        /// Whether marking the transaction as manually resolved is safe (only in clean
        /// `READY_TO_REVIEW` or terminal `FINALIZING` cleanup, never mid-merge/mid-apply
        /// where user worktree edits exist only in snapshot refs).
        can_mark_resolved: bool,
    },
    /// An external interrupted Git operation (`MERGE_HEAD`, `REBASE_HEAD`, `CHERRY_PICK_HEAD`)
    /// exists without a GitQuay transaction journal.
    #[serde(rename_all = "camelCase")]
    ExternalGitState { state: ExternalGitState },
}

/// Inspects `repo_path` on startup or before opening a project to determine whether
/// GitQuay transaction recovery (`RECOVERY_REQUIRED`) or external Git state abort is needed.
pub async fn inspect_recovery_state(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<RecoveryState, AppError> {
    let git_dirs = resolve_git_dirs(runner, repo_path, cancel.clone()).await?;

    if let Some(mut journal) = read_journal(&git_dirs.git_dir)? {
        let interrupted_state = journal.state;
        let unmerged_files = runner.unmerged_files(repo_path, cancel.clone()).await?;
        let has_external_git_state = detect_external_git_state(&git_dirs.git_dir)?.is_some();
        let can_rollback = interrupted_state != TransactionState::Finalizing;
        let can_resume = matches!(
            interrupted_state,
            TransactionState::MergeConflicts
                | TransactionState::LocalConflicts
                | TransactionState::ReadyToReview
        ) || (matches!(
            interrupted_state,
            TransactionState::Finalizing | TransactionState::RollingBack
        ) && journal.cleanup_only)
            || (matches!(
                interrupted_state,
                TransactionState::MergingRemote | TransactionState::ApplyingLocal
            ) && !unmerged_files.is_empty());
        let ready_integrity_ok = if interrupted_state == TransactionState::ReadyToReview
            && unmerged_files.is_empty()
            && !has_external_git_state
        {
            verify_ready_to_review_integrity_readonly(
                runner,
                repo_path,
                &git_dirs.git_dir,
                &journal,
                cancel,
            )
            .await
            .is_ok()
        } else {
            false
        };
        let can_mark_resolved =
            ready_integrity_ok || (interrupted_state == TransactionState::Finalizing && journal.cleanup_only);

        journal.state = TransactionState::RecoveryRequired;

        return Ok(RecoveryState::TransactionRecoveryRequired {
            journal: Box::new(journal),
            interrupted_state,
            unmerged_files,
            can_rollback,
            can_resume,
            can_mark_resolved,
        });
    }

    if let Some(state) = detect_external_git_state(&git_dirs.git_dir)? {
        return Ok(RecoveryState::ExternalGitState { state });
    }

    Ok(RecoveryState::Clean)
}

/// Internal shared atomic rollback code path used identically by **Cancel**, internal
/// fatal-error rollback, and **Crash Recovery** ("Rollback to Pre-Operation State").
///
/// Kept `pub(crate)` so external callers cannot bypass `worktree_lock(&git_dirs.git_dir)`.
pub(crate) async fn rollback_transaction(
    runner: &GitRunner,
    repo_path: &Path,
    git_dirs: &GitDirs,
    journal: &mut TransactionJournal,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    // 1. Once a transaction has committed to FINALIZING, destructive rollback is forbidden
    //    (refs may already be unpinned and the decision to apply is durable).
    if journal.state == TransactionState::Finalizing {
        return Err(AppError::transaction_failed(
            "tx.rollback.already_finalizing",
            format!(
                "Cannot roll back transaction '{}': finalization already started and is durable. Resume finalization cleanup instead.",
                journal.id
            ),
            TechnicalDetails::default(),
        ));
    }

    // 2. If a prior rollback already finished all Git restorations and only crashed during
    //    unpinning/journal deletion, NEVER run destructive resets again (especially since
    //    unpinned snapshot objects may have been pruned). Just finish idempotent cleanup.
    if journal.state == TransactionState::RollingBack && journal.cleanup_only {
        cleanup_tx_refs(runner, repo_path, journal, cancel).await?;
        delete_raw_worktree_dir(&git_dirs.git_dir, &journal.id)?;
        delete_journal(&git_dirs.git_dir)?;
        return Ok(());
    }

    // 3. Verify Git operation ownership and branch attachment BEFORE aborting or resetting
    //    so rollback can never abort a foreign Git operation or move an unrelated branch.
    let verified_head = verify_rollback_ownership_and_branch(
        runner,
        repo_path,
        &git_dirs.git_dir,
        journal,
        cancel.clone(),
    )
    .await?;

    // 4. Verify all required snapshot objects and raw backup integrity BEFORE any destructive reset.
    verify_rollback_snapshots_exist(runner, repo_path, &git_dirs.git_dir, journal, cancel.clone())
        .await?;

    // 5. Persist `ROLLING_BACK` state AND the verified HEAD atomically before mutating Git state
    //    so a retry interrupted before `reset --hard` still recognizes the verified HEAD.
    let head_changed = verified_head
        .as_deref()
        .is_some_and(|h| journal.expected_head.as_deref() != Some(h));
    if journal.state != TransactionState::RollingBack || journal.cleanup_only || head_changed {
        journal.state = TransactionState::RollingBack;
        journal.cleanup_only = false;
        if let Some(h) = verified_head {
            journal.expected_head = Some(h);
        }
        write_journal_atomic(&git_dirs.git_dir, journal)?;
    }

    #[cfg(test)]
    if let Some(err) = take_before_rollback_reset_fault(&git_dirs.git_dir) {
        return Err(err);
    }

    // 6. Abort in-progress merge if `.git/MERGE_HEAD` exists.
    if git_dirs.git_dir.join("MERGE_HEAD").exists() {
        runner
            .run(
                GitCommand::new("merge")
                    .cwd(repo_path)
                    .arg("--abort")
                    .stage("tx.rollback.merge_abort")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await?;
    }

    // 7. Abort in-progress cherry-pick if `.git/CHERRY_PICK_HEAD` exists.
    if git_dirs.git_dir.join("CHERRY_PICK_HEAD").exists() {
        runner
            .run(
                GitCommand::new("cherry-pick")
                    .cwd(repo_path)
                    .arg("--abort")
                    .stage("tx.rollback.cherry_pick_abort")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await?;
    }

    // Remove any leftover `MERGE_MSG` / `SQUASH_MSG` (e.g. written by `cherry-pick --no-commit`).
    remove_file_if_exists(&git_dirs.git_dir.join("MERGE_MSG"), "tx.rollback.cleanup")?;
    remove_file_if_exists(&git_dirs.git_dir.join("SQUASH_MSG"), "tx.rollback.cleanup")?;

    // 8. For SwitchBranch, re-attach HEAD to `original_branch` (or detach at `original_head`)
    //    BEFORE `git reset --hard` so the target branch ref is never moved to `original_head`.
    if journal.operation == TransactionOperation::SwitchBranch {
        match &journal.original_branch {
            Some(branch) => {
                runner
                    .run(
                        GitCommand::new("checkout")
                            .cwd(repo_path)
                            .args(["--force", branch.as_str()])
                            .stage("tx.rollback.restore_branch")
                            .maybe_cancel_token(cancel.clone()),
                    )
                    .await?;
            }
            None => {
                runner
                    .run(
                        GitCommand::new("checkout")
                            .cwd(repo_path)
                            .args(["--force", "--detach", journal.original_head.as_str()])
                            .stage("tx.rollback.restore_head")
                            .maybe_cancel_token(cancel.clone()),
                    )
                    .await?;
            }
        }
    }

    // 9. Hard-reset HEAD, index, and tracked worktree files to `originalHead`.
    runner
        .run(
            GitCommand::new("reset")
                .cwd(repo_path)
                .args(["--hard", journal.original_head.as_str()])
                .stage("tx.rollback.reset_hard")
                .maybe_cancel_token(cancel.clone()),
        )
        .await?;

    #[cfg(test)]
    if let Some(err) = take_after_rollback_reset_fault(&git_dirs.git_dir) {
        return Err(err);
    }

    // 10. If local changes were snapshotted, restore worktree + colliding untracked files
    //     and exact pre-operation staged vs unstaged `indexTree` byte-for-byte.
    if journal.has_local_changes {
        let worktree_commit = journal
            .snapshots
            .worktree_commit
            .as_deref()
            .ok_or_else(|| {
                AppError::transaction_failed(
                    "tx.rollback.missing_snapshot",
                    format!(
                        "Transaction '{}' has hasLocalChanges=true but no worktreeCommit in journal.",
                        journal.id
                    ),
                    TechnicalDetails::default(),
                )
            })?;

        // 10a. Restore worktree (modified, deleted, and colliding untracked/ignored files).
        runner
            .run(
                GitCommand::new("read-tree")
                    .cwd(repo_path)
                    .args(["--reset", "-u", worktree_commit])
                    .stage("tx.rollback.restore_worktree")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await?;

        // 10b. Reset index to `originalHead` without touching the restored worktree files.
        runner
            .run(
                GitCommand::new("reset")
                    .cwd(repo_path)
                    .args(["--mixed", journal.original_head.as_str()])
                    .stage("tx.rollback.reset_mixed")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await?;

        // 10c. Restore exact pre-operation staged vs unstaged split from `indexTree`.
        runner
            .run(
                GitCommand::new("read-tree")
                    .cwd(repo_path)
                    .arg(&journal.snapshots.index_tree)
                    .stage("tx.rollback.restore_index")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await?;
    }

    // 10d. Restore exact raw unfiltered worktree bytes for both dirty regular files AND
    //      Git-clean tracked files rewritten by the target under EOL/checkout conversion
    //      (e.g. `text eol=crlf`, `core.autocrlf`), syncing restored files and directories.
    restore_raw_worktree_files(repo_path, &git_dirs.git_dir, journal)?;

    // 10e. If SwitchBranch created a brand-new local tracking branch inside this transaction,
    //      remove that branch and its `[branch "<name>"]` tracking config after HEAD has been
    //      re-attached to `original_branch`, provided its OID still matches `target_commit`.
    if journal.operation == TransactionOperation::SwitchBranch
        && journal.create_tracking_from_ref.is_some()
    {
        let created_branch = journal
            .target_ref
            .strip_prefix("refs/heads/")
            .unwrap_or(&journal.target_ref);
        if journal.original_branch.as_deref() != Some(created_branch) {
            let full_ref = format!("refs/heads/{created_branch}");
            let current_oid = match runner
                .run(
                    GitCommand::new("rev-parse")
                        .cwd(repo_path)
                        .args(["--verify", "--quiet", &full_ref])
                        .stage("tx.rollback.check_tracking_branch")
                        .maybe_cancel_token(cancel.clone()),
                )
                .await
            {
                Ok(out) => Some(out.stdout_str().trim().to_string()),
                Err(err) if err.technical.exit_code == Some(1) => None,
                Err(err) => return Err(err),
            };
            if current_oid.as_deref() == Some(journal.target_commit.as_str()) {
                runner
                    .run(
                        GitCommand::new("branch")
                            .cwd(repo_path)
                            .args(["-D", "--", created_branch])
                            .stage("tx.rollback.delete_tracking_branch")
                            .maybe_cancel_token(cancel.clone()),
                    )
                    .await?;
            }
        }
    }

    // Flush live `.git/index` and `<git_dir>` before persisting `cleanup_only = true` so a
    // power loss cannot preserve the cleanup-only checkpoint while losing restored state.
    sync_file_if_exists(&git_dirs.git_dir.join("index"), "tx.rollback.sync_index")?;
    sync_dir(&git_dirs.git_dir)?;

    // 11. Persist cleanup-only checkpoint BEFORE unpinning any refs so a crash between
    //     ref deletion and journal deletion can never re-run destructive resets.
    journal.state = TransactionState::RollingBack;
    journal.cleanup_only = true;
    write_journal_atomic(&git_dirs.git_dir, journal)?;

    // 12. Delete private `refs/gitquay/tx/<id>/*` refs, raw backup dir, and `.git/gitquay/transaction.json`.
    cleanup_tx_refs(runner, repo_path, journal, cancel).await?;
    delete_raw_worktree_dir(&git_dirs.git_dir, &journal.id)?;
    delete_journal(&git_dirs.git_dir)?;

    Ok(())
}

/// Verifies that any in-progress Git state markers (`MERGE_HEAD`, `CHERRY_PICK_HEAD`, rebase)
/// and the currently attached branch match this transaction before rollback aborts or resets.
async fn verify_rollback_ownership_and_branch(
    runner: &GitRunner,
    repo_path: &Path,
    git_dir: &Path,
    journal: &TransactionJournal,
    cancel: Option<CancellationToken>,
) -> Result<Option<String>, AppError> {
    // GitQuay never initiates a rebase, revert, bisect, or multi-commit sequencer operation;
    // any such marker is foreign and must never be overwritten or deleted by rollback.
    if let Some(ext) = detect_non_gitquay_git_state(git_dir)? {
        return Err(AppError::transaction_failed(
            "tx.rollback.foreign_git_state",
            format!(
                "Cannot roll back transaction '{}': an external Git {} ({}) is in progress.",
                journal.id,
                ext.kind.display_name(),
                ext.marker_path
            ),
            TechnicalDetails::new().with_file_path(ext.marker_path),
        ));
    }

    // If MERGE_HEAD exists, it must belong to this transaction (Pull/Integrate merging `target_commit`).
    let merge_head_path = git_dir.join("MERGE_HEAD");
    if merge_head_path.exists() {
        if journal.operation == TransactionOperation::SwitchBranch {
            return Err(AppError::transaction_failed(
                "tx.rollback.foreign_git_state",
                format!(
                    "Cannot roll back SwitchBranch transaction '{}': an unexpected MERGE_HEAD is present.",
                    journal.id
                ),
                TechnicalDetails::new().with_file_path(merge_head_path.display().to_string()),
            ));
        }
        let oid = read_first_line_trimmed(&merge_head_path, "tx.rollback.verify_ownership")?;
        if oid != journal.target_commit {
            return Err(AppError::transaction_failed(
                "tx.rollback.foreign_git_state",
                format!(
                    "Cannot roll back transaction '{}': MERGE_HEAD ('{oid}') does not match expected target commit '{}'.",
                    journal.id, journal.target_commit
                ),
                TechnicalDetails::new().with_file_path(merge_head_path.display().to_string()),
            ));
        }
    }

    // If CHERRY_PICK_HEAD exists, it must match this transaction's `worktree_commit`.
    let cp_head_path = git_dir.join("CHERRY_PICK_HEAD");
    if cp_head_path.exists() {
        let oid = read_first_line_trimmed(&cp_head_path, "tx.rollback.verify_ownership")?;
        if journal.snapshots.worktree_commit.as_deref() != Some(oid.as_str()) {
            return Err(AppError::transaction_failed(
                "tx.rollback.foreign_git_state",
                format!(
                    "Cannot roll back transaction '{}': CHERRY_PICK_HEAD ('{oid}') does not match this transaction's worktree snapshot.",
                    journal.id
                ),
                TechnicalDetails::new().with_file_path(cp_head_path.display().to_string()),
            ));
        }
    }

    // Verify currently attached branch so `git reset --hard <originalHead>` can NEVER move an
    // unrelated branch to `originalHead`.
    let current_branch = read_current_branch(runner, repo_path, cancel.clone()).await?;
    let branch_is_expected = match journal.operation {
        TransactionOperation::Pull | TransactionOperation::Integrate => {
            current_branch == journal.original_branch
        }
        TransactionOperation::SwitchBranch => {
            let expected_target_branch = journal
                .target_ref
                .strip_prefix("refs/heads/")
                .unwrap_or(&journal.target_ref);
            current_branch == journal.original_branch
                || current_branch.as_deref() == Some(expected_target_branch)
                || current_branch.is_none()
        }
    };

    if !branch_is_expected {
        return Err(AppError::transaction_failed(
            "tx.rollback.branch_changed",
            format!(
                "Cannot roll back transaction '{}': repository is currently on branch {:?}, expected {:?}. Switch back to the original branch before rolling back so {:?} is not overwritten.",
                journal.id, current_branch, journal.original_branch, current_branch
            ),
            TechnicalDetails::default(),
        ));
    }

    // Verify HEAD still belongs to this transaction phase so a commit created independently
    // by the user after GitQuay stopped is NEVER rewound by rollback.
    if journal.operation == TransactionOperation::SwitchBranch
        && current_branch != journal.original_branch
    {
        // For SwitchBranch when HEAD already switched away from `original_branch`, rollback
        // will switch back to `original_branch` without mutating the target branch. Verify
        // that `original_branch` (if any) still points to `original_head`.
        if let Some(ref orig_branch) = journal.original_branch {
            let orig_ref = format!("refs/heads/{orig_branch}");
            let orig_oid = runner
                .run(
                    GitCommand::new("rev-parse")
                        .cwd(repo_path)
                        .args(["--verify", &orig_ref])
                        .stage("tx.rollback.head")
                        .maybe_cancel_token(cancel),
                )
                .await?
                .stdout_str()
                .trim()
                .to_string();
            if orig_oid != journal.original_head {
                return Err(AppError::transaction_failed(
                    "tx.rollback.head_moved",
                    format!(
                        "Cannot roll back SwitchBranch transaction '{}': original branch '{orig_branch}' moved from '{}' to '{orig_oid}'.",
                        journal.id, journal.original_head
                    ),
                    TechnicalDetails::default(),
                ));
            }
        }
        return Ok(None);
    }

    let current_head = read_head_oid(runner, repo_path, cancel.clone()).await?;
    let head_is_expected = match journal.state {
        TransactionState::MergingRemote | TransactionState::MergeConflicts => {
            current_head == journal.original_head
                || current_head == journal.target_commit
                || is_merge_commit_of(
                    runner,
                    repo_path,
                    &current_head,
                    &journal.original_head,
                    &journal.target_commit,
                    cancel,
                )
                .await?
        }
        TransactionState::RollingBack => {
            current_head == journal.original_head
                || journal.expected_head.as_deref() == Some(current_head.as_str())
                || is_merge_commit_of(
                    runner,
                    repo_path,
                    &current_head,
                    &journal.original_head,
                    &journal.target_commit,
                    cancel,
                )
                .await?
        }
        _ => {
            let expected = journal
                .expected_head
                .as_deref()
                .unwrap_or(journal.original_head.as_str());
            current_head == expected
        }
    };

    if !head_is_expected {
        return Err(AppError::transaction_failed(
            "tx.rollback.head_moved",
            format!(
                "Cannot roll back transaction '{}': HEAD ('{current_head}') moved independently from expected commit '{}'. Refusing to rewind external commits.",
                journal.id,
                journal
                    .expected_head
                    .as_deref()
                    .unwrap_or(journal.original_head.as_str())
            ),
            TechnicalDetails::default(),
        ));
    }

    Ok(Some(current_head))
}

async fn read_head_oid(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<String, AppError> {
    let out = runner
        .run(
            GitCommand::new("rev-parse")
                .cwd(repo_path)
                .args(["--verify", "HEAD^{commit}"])
                .stage("tx.rollback.head")
                .maybe_cancel_token(cancel),
        )
        .await?;
    Ok(out.stdout_str().trim().to_string())
}

async fn is_merge_commit_of(
    runner: &GitRunner,
    repo_path: &Path,
    commit: &str,
    parent1: &str,
    parent2: &str,
    cancel: Option<CancellationToken>,
) -> Result<bool, AppError> {
    let out = runner
        .run(
            GitCommand::new("rev-list")
                .cwd(repo_path)
                .args(["--parents", "-n", "1", commit])
                .stage("tx.rollback.head")
                .maybe_cancel_token(cancel),
        )
        .await?;
    let stdout = out.stdout_str();
    let parts: Vec<&str> = stdout.split_whitespace().collect();
    Ok(parts.len() == 3 && parts[0] == commit && parts[1] == parent1 && parts[2] == parent2)
}

/// Writes exact raw unfiltered bytes from `<git_dir>/gitquay/raw/<tx_id>/` onto regular files
/// in the working tree after `read-tree --reset -u`, guaranteeing byte-for-byte restoration even
/// under Git checkout/EOL conversion (`text eol=crlf`, `core.autocrlf`).
fn restore_raw_worktree_files(
    repo_path: &Path,
    git_dir: &Path,
    journal: &TransactionJournal,
) -> Result<(), AppError> {
    if journal.snapshots.raw_worktree_files.is_empty() {
        return Ok(());
    }
    let abs_repo_root = std::path::absolute(repo_path).map_err(|err| {
        AppError::io(
            "tx.rollback.restore_raw",
            format!("Failed to resolve repository root '{}': {err}", repo_path.display()),
            Some(repo_path.display().to_string()),
        )
    })?;
    let raw_dir = raw_worktree_dir(git_dir, &journal.id)?;

    let mut dirs_to_sync: BTreeSet<PathBuf> = BTreeSet::new();

    for (rel_path, backup) in &journal.snapshots.raw_worktree_files {
        validate_safe_path_component(
            &backup.file_key,
            "raw backup file key",
            "tx.rollback.restore_raw",
        )?;
        let target = validate_regular_worktree_target(&abs_repo_root, rel_path)?;
        let src = raw_dir.join(&backup.file_key);
        let raw_bytes = fs::read(&src).map_err(|err| {
            AppError::io(
                "tx.rollback.restore_raw",
                format!("Failed to read raw worktree backup '{}': {err}", src.display()),
                Some(src.display().to_string()),
            )
        })?;
        if raw_bytes.len() as u64 != backup.byte_len || sha256_hex(&raw_bytes) != backup.sha256 {
            return Err(AppError::transaction_failed(
                "tx.rollback.snapshot_corrupted",
                format!(
                    "Raw worktree backup '{}' for '{rel_path}' failed integrity verification (expected {} bytes / sha256 {}, got {} bytes).",
                    src.display(),
                    backup.byte_len,
                    backup.sha256,
                    raw_bytes.len()
                ),
                TechnicalDetails::new().with_file_path(src.display().to_string()),
            ));
        }
        let write_res: std::io::Result<()> = (|| {
            let mut f = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&target)?;
            f.write_all(&raw_bytes)?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            return Err(AppError::io(
                "tx.rollback.restore_raw",
                format!(
                    "Failed to restore and sync raw worktree bytes to '{}': {err}",
                    target.display()
                ),
                Some(target.display().to_string()),
            ));
        }
        // Collect the entire ancestor directory chain from `target.parent()` all the way up to
        // and including `abs_repo_root` so recreated nested subtrees (`a/b/file.bin`) persist
        // every directory entry before `cleanup_only = true` is committed.
        let mut cursor = target.parent();
        while let Some(dir) = cursor {
            dirs_to_sync.insert(dir.to_path_buf());
            if dir == abs_repo_root || !dir.starts_with(&abs_repo_root) {
                break;
            }
            cursor = dir.parent();
        }
    }

    // Sync deepest directories first, walking up to the worktree root.
    let mut ordered_dirs: Vec<PathBuf> = dirs_to_sync.into_iter().collect();
    ordered_dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for dir in ordered_dirs {
        sync_dir(&dir)?;
    }

    Ok(())
}

fn sync_file_if_exists(path: &Path, stage: &str) -> Result<(), AppError> {
    // Windows `FlushFileBuffers` (`sync_all`) requires write access on the handle.
    match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file.sync_all().map_err(|err| {
            AppError::io(
                stage,
                format!("Failed to sync restored file '{}': {err}", path.display()),
                Some(path.display().to_string()),
            )
        }),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AppError::io(
            stage,
            format!("Failed to open '{}' for sync: {err}", path.display()),
            Some(path.display().to_string()),
        )),
    }
}

fn validate_regular_worktree_target(abs_repo_root: &Path, rel_path: &str) -> Result<PathBuf, AppError> {
    let mut current = PathBuf::from(abs_repo_root);
    let mut parts = Vec::new();
    for comp in Path::new(rel_path).components() {
        match comp {
            Component::Normal(p) => parts.push(p),
            _ => {
                return Err(AppError::transaction_failed(
                    "tx.rollback.restore_raw",
                    format!("Refusing to restore raw bytes to unsafe path '{rel_path}'."),
                    TechnicalDetails::new().with_file_path(rel_path),
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(AppError::transaction_failed(
            "tx.rollback.restore_raw",
            "Refusing to restore raw bytes to empty path.",
            TechnicalDetails::default(),
        ));
    }
    for dir_part in &parts[..parts.len() - 1] {
        current.push(dir_part);
        if let Ok(meta) = fs::symlink_metadata(&current) {
            if crate::platform::fs_ops::is_symlink_or_junction(&meta) {
                return Err(AppError::transaction_failed(
                    "tx.rollback.restore_raw",
                    format!(
                        "Refusing to traverse symlink ancestor '{}' while restoring '{rel_path}'.",
                        current.display()
                    ),
                    TechnicalDetails::new().with_file_path(current.display().to_string()),
                ));
            }
        }
    }
    current.push(parts[parts.len() - 1]);
    if let Ok(meta) = fs::symlink_metadata(&current) {
        if crate::platform::fs_ops::is_symlink_or_junction(&meta) || meta.file_type().is_dir()
        {
            return Err(AppError::transaction_failed(
                "tx.rollback.restore_raw",
                format!(
                    "Refusing to overwrite non-regular entry '{}' while restoring raw bytes.",
                    current.display()
                ),
                TechnicalDetails::new().with_file_path(current.display().to_string()),
            ));
        }
    }
    Ok(current)
}

async fn read_current_branch(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<Option<String>, AppError> {
    match runner
        .run(
            GitCommand::new("symbolic-ref")
                .cwd(repo_path)
                .args(["--quiet", "--short", "HEAD"])
                .stage("tx.rollback.branch")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(out) => {
            let name = out.stdout_str().trim().to_string();
            Ok((!name.is_empty()).then_some(name))
        }
        Err(err) if err.technical.exit_code == Some(1) => Ok(None),
        Err(err) => Err(err),
    }
}

fn read_first_line_trimmed(path: &Path, stage: &str) -> Result<String, AppError> {
    let raw = fs::read_to_string(path).map_err(|err| {
        AppError::io(
            stage,
            format!("Failed to read '{}': {err}", path.display()),
            Some(path.display().to_string()),
        )
    })?;
    Ok(raw.lines().next().unwrap_or("").trim().to_string())
}

/// Verifies that every Git object required to complete a rollback exists in the repository's
/// object database before any destructive reset is executed.
async fn verify_rollback_snapshots_exist(
    runner: &GitRunner,
    repo_path: &Path,
    git_dir: &Path,
    journal: &TransactionJournal,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    ensure_git_object_exists(
        runner,
        repo_path,
        &format!("{}^{{commit}}", journal.original_head),
        "originalHead commit",
        &journal.id,
        cancel.clone(),
    )
    .await?;

    if journal.has_local_changes {
        let wt_commit = journal
            .snapshots
            .worktree_commit
            .as_deref()
            .ok_or_else(|| {
                AppError::transaction_failed(
                    "tx.rollback.missing_snapshot",
                    format!(
                        "Transaction '{}' has hasLocalChanges=true but no worktreeCommit in journal.",
                        journal.id
                    ),
                    TechnicalDetails::default(),
                )
            })?;

        ensure_git_object_exists(
            runner,
            repo_path,
            &format!("{wt_commit}^{{commit}}"),
            "worktreeCommit snapshot",
            &journal.id,
            cancel.clone(),
        )
        .await?;

        ensure_git_object_exists(
            runner,
            repo_path,
            &format!("{}^{{tree}}", journal.snapshots.index_tree),
            "indexTree snapshot",
            &journal.id,
            cancel,
        )
        .await?;
    }

    if !journal.snapshots.raw_worktree_files.is_empty() {
        let raw_dir = raw_worktree_dir(git_dir, &journal.id)?;
        for (rel_path, backup) in &journal.snapshots.raw_worktree_files {
            validate_safe_path_component(
                &backup.file_key,
                "raw backup file key",
                "tx.rollback.snapshot_corrupted",
            )?;
            let src = raw_dir.join(&backup.file_key);
            let bytes = fs::read(&src).map_err(|err| {
                AppError::transaction_failed(
                    "tx.rollback.snapshot_corrupted",
                    format!(
                        "Cannot safely roll back transaction '{}': raw worktree backup '{}' for '{rel_path}' could not be read: {err}",
                        journal.id,
                        src.display()
                    ),
                    TechnicalDetails::new().with_file_path(src.display().to_string()),
                )
            })?;
            if bytes.len() as u64 != backup.byte_len || sha256_hex(&bytes) != backup.sha256 {
                return Err(AppError::transaction_failed(
                    "tx.rollback.snapshot_corrupted",
                    format!(
                        "Cannot safely roll back transaction '{}': raw worktree backup '{}' for '{rel_path}' is truncated or corrupted (expected {} bytes / sha256 {}, got {} bytes).",
                        journal.id,
                        src.display(),
                        backup.byte_len,
                        backup.sha256,
                        bytes.len()
                    ),
                    TechnicalDetails::new().with_file_path(src.display().to_string()),
                ));
            }
        }
    }

    Ok(())
}

async fn ensure_git_object_exists(
    runner: &GitRunner,
    repo_path: &Path,
    spec: &str,
    label: &str,
    tx_id: &str,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    if let Err(err) = runner
        .run(
            GitCommand::new("cat-file")
                .cwd(repo_path)
                .args(["-e", spec])
                .stage("tx.rollback.verify_snapshot")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        return Err(AppError::transaction_failed(
            "tx.rollback.snapshot_missing",
            format!(
                "Cannot safely roll back transaction '{tx_id}': required {label} ({spec}) is missing or unreadable in the Git object database. Aborting rollback before mutating the working tree."
            ),
            (*err.technical).clone(),
        ));
    }
    Ok(())
}

/// Rolls back the currently active (or crashed) transaction persisted in
/// `.git/gitquay/transaction.json` using the shared [`rollback_transaction`] code path
/// under the per-worktree mutation lock.
///
/// When `expected_tx_id` is `Some(id)`, validates under the lock that the active journal's
/// ID matches `id` so a stale Cancel request can never roll back a replacement transaction.
pub async fn rollback_active_transaction(
    runner: &GitRunner,
    repo_path: &Path,
    expected_tx_id: Option<&str>,
    cancel: Option<CancellationToken>,
) -> Result<TransactionJournal, AppError> {
    let git_dirs = resolve_git_dirs(runner, repo_path, cancel.clone()).await?;
    let lock = worktree_lock(&git_dirs.git_dir);
    let _guard = lock.lock().await;

    let mut journal = read_journal(&git_dirs.git_dir)?.ok_or_else(|| {
        AppError::transaction_failed(
            "tx.rollback.no_journal",
            "No active GitQuay transaction journal was found to roll back.",
            TechnicalDetails::default(),
        )
    })?;

    if let Some(expected_id) = expected_tx_id {
        if journal.id != expected_id {
            return Err(AppError::transaction_failed(
                "tx.rollback.stale_transaction",
                format!(
                    "Cannot roll back stale transaction '{expected_id}': active transaction is '{}'.",
                    journal.id
                ),
                TechnicalDetails::default(),
            ));
        }
    }

    rollback_transaction(runner, repo_path, &git_dirs, &mut journal, cancel).await?;
    Ok(journal)
}

/// Verifies that `HEAD` and the live staging index tree still match the journal's
/// `expected_head` and `expected_review_index_tree` before committing to terminal cleanup
/// (`finalize_transaction` or `mark_transaction_manually_resolved`), preventing an external
/// `git reset --hard HEAD` from discarding snapshotted local edits.
///
/// Must be called under the per-worktree mutation lock because `git write-tree` operates
/// directly against the live index.
pub(crate) async fn verify_ready_to_review_integrity(
    runner: &GitRunner,
    repo_path: &Path,
    journal: &TransactionJournal,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    verify_ready_to_review_integrity_inner(runner, repo_path, None, journal, cancel).await
}

/// Read-only variant of [`verify_ready_to_review_integrity`] for background recovery inspection.
///
/// Copies `<git_dir>/index` into a private temporary directory and runs `git write-tree` with
/// `GIT_INDEX_FILE` + `GIT_OPTIONAL_LOCKS=0` so background inspection NEVER acquires
/// `.git/index.lock` or rewrites the live index cache.
async fn verify_ready_to_review_integrity_readonly(
    runner: &GitRunner,
    repo_path: &Path,
    git_dir: &Path,
    journal: &TransactionJournal,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    verify_ready_to_review_integrity_inner(runner, repo_path, Some(git_dir), journal, cancel).await
}

async fn verify_ready_to_review_integrity_inner(
    runner: &GitRunner,
    repo_path: &Path,
    readonly_git_dir: Option<&Path>,
    journal: &TransactionJournal,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    if let Some(ref expected_head) = journal.expected_head {
        let current_head = read_head_oid(runner, repo_path, cancel.clone()).await?;
        if &current_head != expected_head {
            return Err(AppError::new(
                ErrorCategory::TransactionFailed,
                "tx.engine.unexpected_git_state",
                "Repository HEAD Changed Externally",
                format!(
                    "Cannot finalize transaction '{}': expected HEAD '{expected_head}', found '{current_head}'.",
                    journal.id
                ),
                TechnicalDetails::default(),
                vec![RecoveryAction::RollbackTransaction],
                true,
            ));
        }
    }

    if journal.has_local_changes {
        if let Some(ref expected_tree) = journal.expected_review_index_tree {
            let current_tree = if let Some(git_dir) = readonly_git_dir {
                write_tree_from_private_index_copy(runner, repo_path, git_dir, cancel).await?
            } else {
                runner
                    .run(
                        GitCommand::new("write-tree")
                            .cwd(repo_path)
                            .stage("tx.engine.verify_review_tree")
                            .maybe_cancel_token(cancel),
                    )
                    .await?
                    .stdout_str()
                    .trim()
                    .to_string()
            };
            if &current_tree != expected_tree {
                return Err(AppError::new(
                    ErrorCategory::TransactionFailed,
                    "tx.engine.local_changes_discarded_externally",
                    "Re-Applied Local Changes Were Altered Externally",
                    format!(
                        "Cannot finalize transaction '{}': staging tree changed from '{}' to '{}' while in READY_TO_REVIEW (for example via 'git reset --hard HEAD'). Roll back to restore your snapshotted edits.",
                        journal.id, expected_tree, current_tree
                    ),
                    TechnicalDetails::default(),
                    vec![RecoveryAction::RollbackTransaction],
                    true,
                ));
            }
        }
    }

    Ok(())
}

/// Computes the current staging index tree OID using a private temporary copy of `<git_dir>/index`
/// so read-only background inspection never touches `.git/index` or takes `.git/index.lock`.
async fn write_tree_from_private_index_copy(
    runner: &GitRunner,
    repo_path: &Path,
    git_dir: &Path,
    cancel: Option<CancellationToken>,
) -> Result<String, AppError> {
    let tmp_dir = tempfile::Builder::new()
        .prefix("gitquay-inspect-index-")
        .tempdir()
        .map_err(|err| {
            AppError::io(
                "tx.recovery.inspect_review_tree",
                format!("Failed to create temporary directory for read-only index inspection: {err}"),
                None,
            )
        })?;
    let private_index = tmp_dir.path().join("index");
    let live_index = git_dir.join("index");
    match std::fs::copy(&live_index, &private_index) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(AppError::io(
                "tx.recovery.inspect_review_tree",
                format!(
                    "Failed to copy live index '{}' for read-only inspection: {err}",
                    live_index.display()
                ),
                Some(live_index.display().to_string()),
            ));
        }
    }

    let private_index_str = private_index
        .to_str()
        .ok_or_else(|| {
            AppError::invalid_input(
                "tx.recovery.inspect_review_tree",
                "Temporary inspection index path contains non-UTF-8 characters.",
            )
        })?
        .to_string();

    let out = runner
        .run(
            GitCommand::new("write-tree")
                .cwd(repo_path)
                .env("GIT_INDEX_FILE", &private_index_str)
                .env("GIT_OPTIONAL_LOCKS", "0")
                .stage("tx.recovery.inspect_review_tree")
                .maybe_cancel_token(cancel),
        )
        .await?;

    Ok(out.stdout_str().trim().to_string())
}

/// Crash-recovery option: **Mark as Manually Resolved**.
///
/// Serialized under the per-worktree mutation lock. Requires `expected_tx_id`, refuses to
/// overwrite a transaction already in `ROLLING_BACK` (preserving saved snapshots for rollback
/// retry), verifies that no unmerged files or in-progress Git merge/rebase/cherry-pick markers
/// remain, persists a durable `FINALIZING` (`cleanup_only = true`) checkpoint BEFORE unpinning
/// any refs, then cleans up `refs/gitquay/tx/<id>/*` and removes `.git/gitquay/transaction.json`.
pub async fn mark_transaction_manually_resolved(
    runner: &GitRunner,
    repo_path: &Path,
    expected_tx_id: &str,
    cancel: Option<CancellationToken>,
) -> Result<TransactionJournal, AppError> {
    let git_dirs = resolve_git_dirs(runner, repo_path, cancel.clone()).await?;
    let lock = worktree_lock(&git_dirs.git_dir);
    let _guard = lock.lock().await;

    let mut journal = read_journal(&git_dirs.git_dir)?.ok_or_else(|| {
        AppError::transaction_failed(
            "tx.recovery.no_journal",
            "No active GitQuay transaction journal was found.",
            TechnicalDetails::default(),
        )
    })?;

    if journal.id != expected_tx_id {
        return Err(AppError::transaction_failed(
            "tx.recovery.stale_transaction",
            format!(
                "Cannot mark stale transaction '{expected_tx_id}' as manually resolved: active transaction is '{}'.",
                journal.id
            ),
            TechnicalDetails::default(),
        ));
    }

    if journal.state == TransactionState::RollingBack {
        return Err(AppError::new(
            ErrorCategory::TransactionFailed,
            "tx.recovery.already_rolling_back",
            "Rollback In Progress",
            format!(
                "Cannot mark transaction '{}' as manually resolved because a rollback is already in progress. Retry Rollback to restore your saved snapshots.",
                journal.id
            ),
            TechnicalDetails::default(),
            vec![RecoveryAction::RollbackTransaction],
            true,
        ));
    }

    let already_finalizing_cleanup =
        journal.state == TransactionState::Finalizing && journal.cleanup_only;

    if !already_finalizing_cleanup {
        let unmerged = runner.unmerged_files(repo_path, cancel.clone()).await?;
        if !unmerged.is_empty() {
            return Err(AppError::transaction_failed(
                "tx.recovery.unresolved_conflicts",
                format!(
                    "Cannot mark transaction '{}' as manually resolved: {} file(s) are still unmerged ({}). Resolve them or roll back first.",
                    journal.id,
                    unmerged.len(),
                    unmerged.join(", ")
                ),
                TechnicalDetails::default(),
            ));
        }

        if let Some(ext) = detect_external_git_state(&git_dirs.git_dir)? {
            return Err(AppError::transaction_failed(
                "tx.recovery.git_state_active",
                format!(
                    "Cannot mark transaction '{}' as manually resolved while a Git {} is still in progress ({}). Finish or abort it first.",
                    journal.id,
                    ext.kind.display_name(),
                    ext.marker_path
                ),
                TechnicalDetails::new().with_file_path(ext.marker_path),
            ));
        }

        // Only allow manual completion once the transaction has reached `READY_TO_REVIEW`
        // (or already committed to `FINALIZING` with `cleanup_only = true` above).
        // Earlier states (`PREFLIGHT`, `SNAPSHOT_CREATED`, `MERGING_REMOTE`, `MERGE_CONFLICTS`,
        // `APPLYING_LOCAL`, `LOCAL_CONFLICTS`) may have cleaned the working tree so user edits
        // exist only inside `refs/gitquay/tx/*` snapshots; deleting the journal here would
        // permanently discard saved local edits.
        if journal.state != TransactionState::ReadyToReview {
            return Err(AppError::new(
                ErrorCategory::TransactionFailed,
                "tx.recovery.unsafe_state",
                "Cannot Mark Transaction as Manually Resolved",
                format!(
                    "Cannot mark transaction '{}' as manually resolved from state {:?}: local edits may still exist only in saved snapshots. Use Rollback to Pre-Operation State to restore your edits safely.",
                    journal.id, journal.state
                ),
                TechnicalDetails::default(),
                vec![RecoveryAction::RollbackTransaction],
                true,
            ));
        }

        // Reuse the exact finalization HEAD & index-tree integrity verification so an external
        // `git reset --hard HEAD` while in READY_TO_REVIEW cannot delete saved snapshots.
        verify_ready_to_review_integrity(runner, repo_path, &journal, cancel.clone()).await?;

        // Persist durable terminal cleanup decision BEFORE unpinning any snapshot refs.
        journal.state = TransactionState::Finalizing;
        journal.cleanup_only = true;
        write_journal_atomic(&git_dirs.git_dir, &journal)?;
    }

    cleanup_tx_refs(runner, repo_path, &journal, cancel).await?;
    delete_raw_worktree_dir(&git_dirs.git_dir, &journal.id)?;
    delete_journal(&git_dirs.git_dir)?;

    Ok(journal)
}

/// Aborts an external interrupted Git operation (`MERGE_HEAD`, `REBASE_HEAD`/`rebase-merge`/
/// `rebase-apply`, or `CHERRY_PICK_HEAD`) when NO GitQuay transaction journal is present.
///
/// Serialized under the per-worktree mutation lock. Returns `Ok(Some(aborted_state))` when
/// an external operation was aborted, or `Ok(None)` if no external Git state was in progress.
pub async fn abort_external_git_state(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<Option<ExternalGitState>, AppError> {
    let git_dirs = resolve_git_dirs(runner, repo_path, cancel.clone()).await?;
    let lock = worktree_lock(&git_dirs.git_dir);
    let _guard = lock.lock().await;

    if let Some(journal) = read_journal(&git_dirs.git_dir)? {
        return Err(AppError::new(
            ErrorCategory::TransactionFailed,
            "tx.external_abort.active_journal",
            "GitQuay Transaction Active",
            format!(
                "Cannot run external Git abort while GitQuay transaction '{}' is active. Use GitQuay Rollback or Recovery instead.",
                journal.id
            ),
            TechnicalDetails::default(),
            vec![RecoveryAction::RollbackTransaction],
            true,
        ));
    }

    let Some(ext) = detect_external_git_state(&git_dirs.git_dir)? else {
        return Ok(None);
    };

    let (subcommand, arg, stage) = match ext.kind {
        ExternalGitStateKind::Merge => ("merge", "--abort", "tx.external_abort.merge"),
        ExternalGitStateKind::Rebase => ("rebase", "--abort", "tx.external_abort.rebase"),
        ExternalGitStateKind::CherryPick => {
            ("cherry-pick", "--abort", "tx.external_abort.cherry_pick")
        }
        ExternalGitStateKind::Revert => ("revert", "--abort", "tx.external_abort.revert"),
        ExternalGitStateKind::Bisect => ("bisect", "reset", "tx.external_abort.bisect"),
        ExternalGitStateKind::Sequencer => {
            return Err(AppError::transaction_failed(
                "tx.external_abort.sequencer",
                format!(
                    "Cannot automatically abort generic Git sequencer state ({}). Finish or abort the active Git command in terminal.",
                    ext.marker_path
                ),
                TechnicalDetails::new().with_file_path(ext.marker_path),
            ));
        }
    };

    runner
        .run(
            GitCommand::new(subcommand)
                .cwd(repo_path)
                .arg(arg)
                .stage(stage)
                .maybe_cancel_token(cancel),
        )
        .await?;

    Ok(Some(ext))
}

#[cfg(test)]
static BEFORE_ROLLBACK_RESET_FAULTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, AppError>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
pub(crate) fn arm_before_rollback_reset_fault(git_dir: &Path, err: AppError) {
    let key = fs::canonicalize(git_dir)
        .or_else(|_| std::path::absolute(git_dir))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    BEFORE_ROLLBACK_RESET_FAULTS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key, err);
}

#[cfg(test)]
fn take_before_rollback_reset_fault(git_dir: &Path) -> Option<AppError> {
    let key = fs::canonicalize(git_dir)
        .or_else(|_| std::path::absolute(git_dir))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    BEFORE_ROLLBACK_RESET_FAULTS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&key)
}

#[cfg(test)]
static ROLLBACK_RESET_FAULTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, AppError>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
pub(crate) fn arm_after_rollback_reset_fault(git_dir: &Path, err: AppError) {
    let key = fs::canonicalize(git_dir)
        .or_else(|_| std::path::absolute(git_dir))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    ROLLBACK_RESET_FAULTS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key, err);
}

#[cfg(test)]
fn take_after_rollback_reset_fault(git_dir: &Path) -> Option<AppError> {
    let key = fs::canonicalize(git_dir)
        .or_else(|_| std::path::absolute(git_dir))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    ROLLBACK_RESET_FAULTS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&key)
}

fn remove_file_if_exists(path: &Path, stage: &str) -> Result<(), AppError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AppError::io(
            stage,
            format!("Failed to remove '{}': {err}", path.display()),
            Some(path.display().to_string()),
        )),
    }
}
