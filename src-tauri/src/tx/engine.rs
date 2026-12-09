//! Zero-Stash Pull / Integrate / Switch Branch Execution State Machine
//! (`docs/SPECIFICATION.md` Section 4.2).
//!
//! State progression:
//! `PREFLIGHT -> SNAPSHOT_CREATED -> MERGING_REMOTE -> [MERGE_CONFLICTS] -> APPLYING_LOCAL -> [LOCAL_CONFLICTS] -> READY_TO_REVIEW -> FINALIZING -> [*]`
//!
//! All mutating entry points acquire the per-worktree lock (`worktree_lock`) so concurrent
//! Apply / Cancel / Resolve calls cannot race. Cancel from any review/conflict state or any
//! fatal error transitions through `ROLLING_BACK` using the exact same [`rollback_transaction`]
//! code path as crash recovery.

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::{CancellationToken, DiffEntry, GitCommand, GitRunner};
use crate::tx::conflict::{list_conflicts, ConflictEntry, ConflictPhase};
use crate::tx::journal::{
    delete_journal, delete_raw_worktree_dir, read_journal, write_journal_atomic,
    ResolvedConflictChoice, TransactionJournal, TransactionOperation, TransactionState,
};
use crate::tx::preflight::{
    detect_non_gitquay_git_state, resolve_git_dirs, GitDirs, PreflightOptions,
};
use crate::tx::recovery::{
    rollback_active_transaction, rollback_transaction, verify_ready_to_review_integrity,
};
use crate::tx::snapshot::{
    begin_transaction_locked, cleanup_tx_refs, worktree_lock, SnapshotRequest,
    SNAPSHOT_COMMIT_MESSAGE,
};

/// Boxed future returned by [`AfterUpdateHook::on_after_update`].
pub type AfterUpdateFuture<'a> = Pin<Box<dyn Future<Output = Result<(), AppError>> + Send + 'a>>;

/// Optional post-finalization hook invoked after `refs/gitquay/tx/*` and
/// `.git/gitquay/transaction.json` are deleted.
///
/// Phase 3 will wire this directly to `EngineAdapter::on_after_update()`.
pub trait AfterUpdateHook: Send + Sync {
    fn on_after_update<'a>(
        &'a self,
        repo_path: &'a Path,
        changed_files: &'a [DiffEntry],
    ) -> AfterUpdateFuture<'a>;
}

/// Snapshot of the active transaction returned after starting, advancing, or resuming a step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransactionStepResult {
    pub journal: TransactionJournal,
    /// Currently unmerged files (non-empty when `journal.state` is `MERGE_CONFLICTS` or `LOCAL_CONFLICTS`).
    pub conflicts: Vec<ConflictEntry>,
}

/// Result returned when a transaction completes `FINALIZING` (user clicked **Apply**).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FinalizedTransaction {
    pub journal: TransactionJournal,
    /// Files changed between `originalHead` and the final `HEAD`.
    pub changed_files: Vec<DiffEntry>,
    /// Non-fatal structured warning if the post-update hook (e.g. `.sln` regeneration) failed
    /// after the Git transaction was already applied and its journal/refs were removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_update_warning: Option<AppError>,
}

/// Starts and executes a Zero-Stash Pull, Integrate, or Switch Branch transaction:
///
/// 1. Pre-flight + immutable snapshot + atomic journal creation (`PREFLIGHT -> SNAPSHOT_CREATED`).
/// 2. Rejects staged-only content that would be lost on Apply BEFORE mutating the working tree.
/// 3. Safely removes snapshotted colliding untracked files (with symlink/traversal guards),
///    resets working tree to `originalHead`, and performs target merge/switch (`MERGING_REMOTE`).
/// 4. Stops in `MERGE_CONFLICTS` if Phase 1 merge has unmerged paths; otherwise re-applies
///    local changes via `git cherry-pick --no-commit <worktreeCommit>` (`APPLYING_LOCAL`).
/// 5. Stops in `LOCAL_CONFLICTS` if Phase 2 has unmerged paths, or `READY_TO_REVIEW` when clean.
///
/// Serialized under the per-worktree mutation lock.
pub async fn execute_transaction(
    runner: &GitRunner,
    repo_path: &Path,
    request: &SnapshotRequest,
    preflight_options: PreflightOptions<'_>,
) -> Result<TransactionStepResult, AppError> {
    execute_transaction_with_tracking(runner, repo_path, request, None, preflight_options).await
}

/// Executes a Zero-Stash transaction with an optional `create_tracking_from_ref` (for
/// `SwitchBranch` targeting a remote-only branch so creating the local tracking branch and
/// upstream config happens atomically inside the transaction and is removed on rollback/recovery).
pub async fn execute_transaction_with_tracking(
    runner: &GitRunner,
    repo_path: &Path,
    request: &SnapshotRequest,
    create_tracking_from_ref: Option<&str>,
    preflight_options: PreflightOptions<'_>,
) -> Result<TransactionStepResult, AppError> {
    let cancel = preflight_options.cancel.clone();
    let git_dirs = resolve_git_dirs(runner, repo_path, cancel.clone()).await?;
    let lock = worktree_lock(&git_dirs.git_dir);
    let _guard = lock.lock().await;

    let started = begin_transaction_locked(
        runner,
        repo_path,
        git_dirs,
        request,
        create_tracking_from_ref,
        preflight_options,
    )
    .await?;
    let git_dirs = started.git_dirs;
    let mut journal = started.journal;

    // Guard against silently discarding staged-only content (e.g. staged version B then edited
    // worktree back to HEAD version A, or staged-added file deleted from worktree) BEFORE
    // touching the working tree.
    if journal.has_local_changes {
        if let Some(ref wt_commit) = journal.snapshots.worktree_commit {
            let staged_only = find_staged_only_paths(
                runner,
                repo_path,
                &journal.original_head,
                &journal.snapshots.index_tree,
                wt_commit,
                cancel.clone(),
            )
            .await;

            match staged_only {
                Ok(paths) if !paths.is_empty() => {
                    let cleanup_res = abort_before_worktree_mutation(
                        runner,
                        repo_path,
                        &git_dirs,
                        &mut journal,
                    )
                    .await;
                    let mut err = AppError::transaction_failed(
                        "tx.engine.staged_only_changes",
                        format!(
                            "Cannot start transaction: {} file(s) have staged changes that are reverted or deleted in the working tree ({}) and would be lost on Apply. Commit or unstage them first.",
                            paths.len(),
                            paths.join(", ")
                        ),
                        TechnicalDetails::default(),
                    );
                    if let Err(clean_err) = cleanup_res {
                        err = append_error_note(
                            err,
                            format!("Additionally failed to clean up unpublished snapshot: {clean_err}"),
                        );
                    }
                    return Err(err);
                }
                Err(mut probe_err) => {
                    if let Err(clean_err) = abort_before_worktree_mutation(
                        runner,
                        repo_path,
                        &git_dirs,
                        &mut journal,
                    )
                    .await
                    {
                        probe_err = append_error_note(
                            probe_err,
                            format!(
                                "Additionally failed to clean up unpublished snapshot: {clean_err}"
                            ),
                        );
                    }
                    return Err(probe_err);
                }
                Ok(_) => {}
            }
        }
    }

    // Transition: SNAPSHOT_CREATED -> MERGING_REMOTE.
    transition_state(&git_dirs.git_dir, &mut journal, TransactionState::MergingRemote)?;

    if let Err(err) =
        clean_worktree_to_original_head(runner, repo_path, &journal, cancel.clone()).await
    {
        return Err(rollback_on_fatal(runner, repo_path, &git_dirs, &mut journal, err).await);
    }

    match journal.operation {
        TransactionOperation::Pull | TransactionOperation::Integrate => {
            let merge_msg = format!("Merge '{}'", journal.target_ref);
            // Explicitly enforce `--commit --no-squash` and disable `merge.autoStash` /
            // `rebase.autoStash` so repo-local `branch.<name>.mergeOptions` (e.g. `--no-commit`,
            // `--squash`) can never bypass the Phase 1 merge commit or trigger git stash.
            let merge_res = runner
                .run(
                    GitCommand::new("merge")
                        .cwd(repo_path)
                        .config("merge.autoStash", "false")
                        .config("rebase.autoStash", "false")
                        .args([
                            "--commit",
                            "--no-squash",
                            "--no-autostash",
                            "--no-edit",
                            "-m",
                            &merge_msg,
                            &journal.target_commit,
                        ])
                        .stage("tx.engine.merge")
                        .maybe_cancel_token(cancel.clone()),
                )
                .await;

            match merge_res {
                Ok(_) => {
                    if let Err(verify_err) = verify_phase1_merge_completed(
                        runner,
                        repo_path,
                        &git_dirs.git_dir,
                        &journal,
                        cancel.clone(),
                    )
                    .await
                    {
                        return Err(rollback_on_fatal(
                            runner,
                            repo_path,
                            &git_dirs,
                            &mut journal,
                            verify_err,
                        )
                        .await);
                    }
                }
                Err(merge_err) => {
                    let merge_head_exists = git_dirs.git_dir.join("MERGE_HEAD").exists();
                    let unmerged = match runner.unmerged_files(repo_path, cancel.clone()).await {
                        Ok(list) => list,
                        Err(probe_err) => {
                            // Do NOT run destructive rollback when we cannot determine Git state;
                            // preserve the journal for recovery and surface both errors.
                            return Err(preserve_journal_on_probe_failure(
                                merge_err,
                                probe_err,
                                "tx.engine.merge_probe",
                            ));
                        }
                    };

                    if merge_head_exists && !unmerged.is_empty() {
                        let conflicts = list_conflicts(
                            runner,
                            repo_path,
                            ConflictPhase::MergeConflicts,
                            cancel,
                        )
                        .await?;
                        record_entered_conflicts(&mut journal, &conflicts);
                        transition_state(
                            &git_dirs.git_dir,
                            &mut journal,
                            TransactionState::MergeConflicts,
                        )?;
                        return Ok(TransactionStepResult { journal, conflicts });
                    }

                    return Err(
                        rollback_on_fatal(runner, repo_path, &git_dirs, &mut journal, merge_err)
                            .await,
                    );
                }
            }
        }
        TransactionOperation::SwitchBranch => {
            if let Err(switch_err) =
                perform_switch_branch(runner, repo_path, &git_dirs, &mut journal, cancel.clone())
                    .await
            {
                return Err(
                    rollback_on_fatal(runner, repo_path, &git_dirs, &mut journal, switch_err).await,
                );
            }
        }
    }

    apply_local_phase(runner, repo_path, &git_dirs, &mut journal, cancel).await
}

/// Advances a transaction from `MERGE_CONFLICTS` once all Phase 1 conflicts are resolved:
/// commits the Phase 1 merge (`git commit --no-edit`) — or verifies an externally completed
/// merge integrated both `originalHead` and `targetCommit` — and transitions into `APPLYING_LOCAL`.
pub async fn continue_after_merge_conflicts(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<TransactionStepResult, AppError> {
    let git_dirs = resolve_git_dirs(runner, repo_path, cancel.clone()).await?;
    let lock = worktree_lock(&git_dirs.git_dir);
    let _guard = lock.lock().await;

    continue_after_merge_conflicts_locked(runner, repo_path, &git_dirs, cancel).await
}

async fn continue_after_merge_conflicts_locked(
    runner: &GitRunner,
    repo_path: &Path,
    git_dirs: &GitDirs,
    cancel: Option<CancellationToken>,
) -> Result<TransactionStepResult, AppError> {
    let mut journal = require_active_journal(&git_dirs.git_dir, "tx.engine.continue_merge")?;

    if journal.state != TransactionState::MergeConflicts {
        return Err(AppError::transaction_failed(
            "tx.engine.continue_merge",
            format!(
                "Cannot complete Phase 1 merge: transaction '{}' is in state {:?}, expected MERGE_CONFLICTS.",
                journal.id, journal.state
            ),
            TechnicalDetails::default(),
        ));
    }

    let unmerged = runner.unmerged_files(repo_path, cancel.clone()).await?;
    if !unmerged.is_empty() {
        return Err(AppError::transaction_failed(
            "tx.engine.unresolved_conflicts",
            format!(
                "Cannot complete Phase 1 merge: {} file(s) still have unresolved conflicts ({}).",
                unmerged.len(),
                unmerged.join(", ")
            ),
            TechnicalDetails::default(),
        ));
    }

    let merge_head_path = git_dirs.git_dir.join("MERGE_HEAD");
    if merge_head_path.exists() {
        // Verify HEAD and MERGE_HEAD still match this transaction before committing.
        let current_head = rev_parse_head(runner, repo_path, cancel.clone()).await?;
        if current_head != journal.original_head {
            return Err(AppError::new(
                ErrorCategory::TransactionFailed,
                "tx.engine.unexpected_git_state",
                "Repository HEAD Changed Externally",
                format!(
                    "Expected HEAD at '{}' while completing Phase 1 merge, but found '{}'. Roll back to recover safely.",
                    journal.original_head, current_head
                ),
                TechnicalDetails::default(),
                vec![RecoveryAction::RollbackTransaction],
                true,
            ));
        }
        let merge_head_oid = fs::read_to_string(&merge_head_path)
            .map_err(|err| {
                AppError::io(
                    "tx.engine.continue_merge",
                    format!("Failed to read MERGE_HEAD '{}': {err}", merge_head_path.display()),
                    Some(merge_head_path.display().to_string()),
                )
            })?
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if merge_head_oid != journal.target_commit {
            return Err(AppError::new(
                ErrorCategory::TransactionFailed,
                "tx.engine.unexpected_git_state",
                "Unexpected MERGE_HEAD",
                format!(
                    "Expected MERGE_HEAD '{}' for transaction '{}', but found '{}'. Roll back to recover safely.",
                    journal.target_commit, journal.id, merge_head_oid
                ),
                TechnicalDetails::new().with_file_path(merge_head_path.display().to_string()),
                vec![RecoveryAction::RollbackTransaction],
                true,
            ));
        }

        runner
            .run(
                GitCommand::new("commit")
                    .cwd(repo_path)
                    .arg("--no-edit")
                    .stage("tx.engine.commit_merge")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await?;
    } else {
        // `MERGE_HEAD` is absent: verify the user actually committed the merge (integrating both
        // `originalHead` and `targetCommit`) rather than aborting it externally via `git merge --abort`.
        let orig_is_ancestor =
            is_commit_ancestor(runner, repo_path, &journal.original_head, "HEAD", cancel.clone())
                .await?;
        let target_is_ancestor =
            is_commit_ancestor(runner, repo_path, &journal.target_commit, "HEAD", cancel.clone())
                .await?;
        let current_head = rev_parse_head(runner, repo_path, cancel.clone()).await?;
        let target_was_already_merged = is_commit_ancestor(
            runner,
            repo_path,
            &journal.target_commit,
            &journal.original_head,
            cancel.clone(),
        )
        .await?;

        let merge_verified = orig_is_ancestor
            && target_is_ancestor
            && (target_was_already_merged || current_head != journal.original_head);

        if !merge_verified {
            return Err(AppError::new(
                ErrorCategory::TransactionFailed,
                "tx.engine.merge_aborted_externally",
                "Phase 1 Merge Was Aborted or Altered Externally",
                format!(
                    "MERGE_HEAD is no longer present for transaction '{}', and HEAD ('{}') does not integrate target commit '{}'. Roll back to restore the pre-operation state.",
                    journal.id, current_head, journal.target_commit
                ),
                TechnicalDetails::default(),
                vec![RecoveryAction::RollbackTransaction],
                true,
            ));
        }
    }

    record_manual_resolutions_for_unresolved_choices(&mut journal);
    apply_local_phase(runner, repo_path, git_dirs, &mut journal, cancel).await
}

/// Advances a transaction from `LOCAL_CONFLICTS` to `READY_TO_REVIEW` once all Phase 2
/// conflicts have been resolved.
pub async fn continue_after_local_conflicts(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<TransactionStepResult, AppError> {
    let git_dirs = resolve_git_dirs(runner, repo_path, cancel.clone()).await?;
    let lock = worktree_lock(&git_dirs.git_dir);
    let _guard = lock.lock().await;

    continue_after_local_conflicts_locked(runner, repo_path, &git_dirs, cancel).await
}

async fn continue_after_local_conflicts_locked(
    runner: &GitRunner,
    repo_path: &Path,
    git_dirs: &GitDirs,
    cancel: Option<CancellationToken>,
) -> Result<TransactionStepResult, AppError> {
    let mut journal = require_active_journal(&git_dirs.git_dir, "tx.engine.continue_local")?;

    if journal.state != TransactionState::LocalConflicts {
        return Err(AppError::transaction_failed(
            "tx.engine.continue_local",
            format!(
                "Cannot complete Phase 2 conflict resolution: transaction '{}' is in state {:?}, expected LOCAL_CONFLICTS.",
                journal.id, journal.state
            ),
            TechnicalDetails::default(),
        ));
    }

    let unmerged = runner.unmerged_files(repo_path, cancel.clone()).await?;
    if !unmerged.is_empty() {
        return Err(AppError::transaction_failed(
            "tx.engine.unresolved_conflicts",
            format!(
                "Cannot finish Phase 2: {} file(s) still have unresolved conflicts ({}).",
                unmerged.len(),
                unmerged.join(", ")
            ),
            TechnicalDetails::default(),
        ));
    }

    // Verify HEAD still matches the expected post-Phase-1 commit.
    let current_head = rev_parse_head(runner, repo_path, cancel.clone()).await?;
    if let Some(ref expected) = journal.expected_head {
        if &current_head != expected {
            return Err(AppError::new(
                ErrorCategory::TransactionFailed,
                "tx.engine.unexpected_git_state",
                "Repository HEAD Changed Externally",
                format!(
                    "Cannot finish Phase 2 for transaction '{}': expected HEAD '{expected}', found '{current_head}'. Roll back to recover safely.",
                    journal.id
                ),
                TechnicalDetails::default(),
                vec![RecoveryAction::RollbackTransaction],
                true,
            ));
        }
    } else if !is_commit_ancestor(runner, repo_path, &journal.target_commit, "HEAD", cancel.clone())
        .await?
    {
        return Err(AppError::new(
            ErrorCategory::TransactionFailed,
            "tx.engine.unexpected_git_state",
            "Repository HEAD Changed Externally",
            format!(
                "Cannot finish Phase 2 for transaction '{}': HEAD no longer integrates target commit '{}'. Roll back to recover safely.",
                journal.id, journal.target_commit
            ),
            TechnicalDetails::default(),
            vec![RecoveryAction::RollbackTransaction],
            true,
        ));
    }

    // If conflicts disappeared without being resolved through GitQuay (e.g. external
    // `git reset --hard HEAD` or `git cherry-pick --abort`), require that Phase 2's Git
    // sequencer markers (`CHERRY_PICK_HEAD` or `MERGE_MSG`) are still present. A hard reset
    // deletes those markers even if an unrelated file is subsequently edited.
    if !journal.pending_local_conflicts.is_empty() {
        let has_cp_markers = git_dirs.git_dir.join("CHERRY_PICK_HEAD").exists()
            || git_dirs.git_dir.join("MERGE_MSG").exists();
        if !has_cp_markers {
            return Err(AppError::new(
                ErrorCategory::TransactionFailed,
                "tx.engine.local_changes_discarded_externally",
                "Local Conflict Resolution Was Discarded Externally",
                format!(
                    "Phase 2 conflicts for transaction '{}' ({}) were cleared outside GitQuay (for example via 'git reset --hard HEAD' or 'git cherry-pick --abort'). Roll back to restore your snapshotted local edits.",
                    journal.id,
                    journal.pending_local_conflicts.join(", ")
                ),
                TechnicalDetails::default(),
                vec![RecoveryAction::RollbackTransaction],
                true,
            ));
        }
    }

    // If the last Phase 2 conflict was resolved through GitQuay, verify that the index tree
    // still matches the resolved tree persisted at that moment (catching an external
    // `git reset --hard HEAD` between resolving the last conflict and calling Continue).
    if let Some(ref expected_tree) = journal.expected_review_index_tree {
        let current_tree = write_live_index_tree(runner, repo_path, cancel.clone()).await?;
        if &current_tree != expected_tree {
            return Err(AppError::new(
                ErrorCategory::TransactionFailed,
                "tx.engine.local_changes_discarded_externally",
                "Resolved Phase 2 Changes Were Altered Externally",
                format!(
                    "Cannot advance transaction '{}' to READY_TO_REVIEW: index tree changed from '{}' to '{}' after conflicts were resolved (for example via 'git reset --hard HEAD'). Roll back to restore your snapshotted edits.",
                    journal.id, expected_tree, current_tree
                ),
                TechnicalDetails::default(),
                vec![RecoveryAction::RollbackTransaction],
                true,
            ));
        }
    }

    // Persist verified Phase 2 resolution (`READY_TO_REVIEW`) BEFORE removing Phase 2 Git
    // markers (`CHERRY_PICK_HEAD` / `MERGE_MSG`), recording `pending_phase2_marker_cleanup`
    // only when GitQuay's own markers actually exist so a later Resume on a clean review
    // transaction can never delete an unrelated external cherry-pick started by the user.
    record_manual_resolutions_for_unresolved_choices(&mut journal);
    journal.pending_local_conflicts.clear();
    journal.expected_head = Some(current_head);
    if journal.has_local_changes && journal.expected_review_index_tree.is_none() {
        journal.expected_review_index_tree =
            Some(write_live_index_tree(runner, repo_path, cancel).await?);
    }
    journal.pending_phase2_marker_cleanup = git_dirs.git_dir.join("CHERRY_PICK_HEAD").exists()
        || git_dirs.git_dir.join("MERGE_MSG").exists();
    transition_state(
        &git_dirs.git_dir,
        &mut journal,
        TransactionState::ReadyToReview,
    )?;

    #[cfg(test)]
    if let Some(err) = take_before_cleanup_cp_markers_fault(&git_dirs.git_dir) {
        return Err(err);
    }

    cleanup_owned_phase2_markers(&git_dirs.git_dir, &mut journal)?;

    Ok(TransactionStepResult {
        journal,
        conflicts: Vec::new(),
    })
}

/// Finalizes a transaction in `READY_TO_REVIEW` (user clicks **Apply**), or retries terminal
/// cleanup if a previous finalization was interrupted after persisting `cleanup_only = true`:
///
/// Validates `expected_tx_id` under the per-worktree lock so a stale Apply request can never
/// finalize a replacement transaction.
pub async fn finalize_transaction(
    runner: &GitRunner,
    repo_path: &Path,
    expected_tx_id: &str,
    after_update_hook: Option<&dyn AfterUpdateHook>,
    cancel: Option<CancellationToken>,
) -> Result<FinalizedTransaction, AppError> {
    let git_dirs = resolve_git_dirs(runner, repo_path, cancel.clone()).await?;
    let lock = worktree_lock(&git_dirs.git_dir);
    let _guard = lock.lock().await;

    let mut journal = require_active_journal(&git_dirs.git_dir, "tx.engine.finalize")?;

    if journal.id != expected_tx_id {
        return Err(AppError::transaction_failed(
            "tx.engine.stale_transaction",
            format!(
                "Cannot finalize stale transaction '{expected_tx_id}': active transaction is '{}'.",
                journal.id
            ),
            TechnicalDetails::default(),
        ));
    }

    let is_retryable_cleanup =
        journal.state == TransactionState::Finalizing && journal.cleanup_only;

    if !is_retryable_cleanup && journal.state != TransactionState::ReadyToReview {
        return Err(AppError::transaction_failed(
            "tx.engine.finalize",
            format!(
                "Cannot finalize transaction '{}': expected state READY_TO_REVIEW, found {:?}.",
                journal.id, journal.state
            ),
            TechnicalDetails::default(),
        ));
    }

    if !is_retryable_cleanup {
        let unmerged = runner.unmerged_files(repo_path, cancel.clone()).await?;
        if !unmerged.is_empty() {
            return Err(AppError::transaction_failed(
                "tx.engine.finalize",
                format!(
                    "Cannot finalize transaction '{}': {} file(s) are still unmerged.",
                    journal.id,
                    unmerged.len()
                ),
                TechnicalDetails::default(),
            ));
        }

        // Verify HEAD and re-applied Phase 2 index tree before committing to FINALIZING
        // so an external `git reset --hard HEAD` cannot silently finalize discarded edits.
        verify_ready_to_review_integrity(runner, repo_path, &journal, cancel.clone()).await?;

        // Retry idempotent Phase 2 marker cleanup ONLY when GitQuay recorded that its own
        // Phase 2 markers were still pending removal (never touches external cherry-picks).
        cleanup_owned_phase2_markers(&git_dirs.git_dir, &mut journal)?;

        // Persist cleanup-only checkpoint BEFORE unpinning any refs so an interruption
        // between ref deletion and journal deletion can be cleanly retried.
        journal.state = TransactionState::Finalizing;
        journal.cleanup_only = true;
        write_journal_atomic(&git_dirs.git_dir, &journal)?;
    }

    let changed_files = runner
        .diff_name_status(repo_path, &journal.original_head, "HEAD", cancel.clone())
        .await?;

    cleanup_tx_refs(runner, repo_path, &journal, cancel).await?;
    delete_raw_worktree_dir(&git_dirs.git_dir, &journal.id)?;
    delete_journal(&git_dirs.git_dir)?;

    let after_update_warning = match after_update_hook {
        Some(hook) => hook.on_after_update(repo_path, &changed_files).await.err(),
        None => None,
    };

    Ok(FinalizedTransaction {
        journal,
        changed_files,
        after_update_warning,
    })
}

/// Cancels an active transaction from `MERGE_CONFLICTS`, `LOCAL_CONFLICTS`, or
/// `READY_TO_REVIEW`, delegating directly to the shared atomic rollback code path and
/// validating `expected_tx_id` under the per-worktree lock.
pub async fn cancel_transaction(
    runner: &GitRunner,
    repo_path: &Path,
    expected_tx_id: &str,
    cancel: Option<CancellationToken>,
) -> Result<TransactionJournal, AppError> {
    rollback_active_transaction(runner, repo_path, Some(expected_tx_id), cancel).await
}

/// Crash-recovery option: **Resume Conflict Resolution**, review, or interrupted terminal
/// cleanup (`FINALIZING` / `ROLLING_BACK` with `cleanup_only = true`) from a persisted
/// `.git/gitquay/transaction.json`.
pub async fn resume_transaction(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<TransactionStepResult, AppError> {
    let git_dirs = resolve_git_dirs(runner, repo_path, cancel.clone()).await?;
    let lock = worktree_lock(&git_dirs.git_dir);
    let _guard = lock.lock().await;

    let mut journal = require_active_journal(&git_dirs.git_dir, "tx.recovery.resume")?;

    match journal.state {
        TransactionState::MergeConflicts => {
            let unmerged = runner.unmerged_files(repo_path, cancel.clone()).await?;
            if !unmerged.is_empty() {
                let conflicts = list_conflicts(
                    runner,
                    repo_path,
                    ConflictPhase::MergeConflicts,
                    cancel,
                )
                .await?;
                return Ok(TransactionStepResult { journal, conflicts });
            }
            continue_after_merge_conflicts_locked(runner, repo_path, &git_dirs, cancel).await
        }
        TransactionState::LocalConflicts => {
            let unmerged = runner.unmerged_files(repo_path, cancel.clone()).await?;
            if !unmerged.is_empty() {
                let conflicts = list_conflicts(
                    runner,
                    repo_path,
                    ConflictPhase::LocalConflicts,
                    cancel,
                )
                .await?;
                return Ok(TransactionStepResult { journal, conflicts });
            }
            continue_after_local_conflicts_locked(runner, repo_path, &git_dirs, cancel).await
        }
        TransactionState::ReadyToReview => {
            // Retry idempotent Phase 2 marker cleanup ONLY when GitQuay recorded that its own
            // Phase 2 markers were still pending removal (preserves external cherry-picks).
            cleanup_owned_phase2_markers(&git_dirs.git_dir, &mut journal)?;
            Ok(TransactionStepResult {
                journal,
                conflicts: Vec::new(),
            })
        }
        TransactionState::Finalizing | TransactionState::RollingBack if journal.cleanup_only => {
            // Terminal Git mutations already completed; finish idempotent ref + journal cleanup.
            cleanup_tx_refs(runner, repo_path, &journal, cancel).await?;
            delete_raw_worktree_dir(&git_dirs.git_dir, &journal.id)?;
            delete_journal(&git_dirs.git_dir)?;
            Ok(TransactionStepResult {
                journal,
                conflicts: Vec::new(),
            })
        }
        TransactionState::MergingRemote => {
            let merge_head_exists = git_dirs.git_dir.join("MERGE_HEAD").exists();
            let unmerged = runner.unmerged_files(repo_path, cancel.clone()).await?;
            if merge_head_exists && !unmerged.is_empty() {
                let conflicts = list_conflicts(
                    runner,
                    repo_path,
                    ConflictPhase::MergeConflicts,
                    cancel,
                )
                .await?;
                record_entered_conflicts(&mut journal, &conflicts);
                transition_state(
                    &git_dirs.git_dir,
                    &mut journal,
                    TransactionState::MergeConflicts,
                )?;
                return Ok(TransactionStepResult { journal, conflicts });
            }
            Err(unresumable_state_error(&journal))
        }
        TransactionState::ApplyingLocal => {
            let unmerged = runner.unmerged_files(repo_path, cancel.clone()).await?;
            if !unmerged.is_empty() {
                let conflicts = list_conflicts(
                    runner,
                    repo_path,
                    ConflictPhase::LocalConflicts,
                    cancel,
                )
                .await?;
                journal.pending_local_conflicts =
                    conflicts.iter().map(|c| c.path.clone()).collect();
                record_entered_conflicts(&mut journal, &conflicts);
                transition_state(
                    &git_dirs.git_dir,
                    &mut journal,
                    TransactionState::LocalConflicts,
                )?;
                return Ok(TransactionStepResult { journal, conflicts });
            }
            Err(unresumable_state_error(&journal))
        }
        _ => Err(unresumable_state_error(&journal)),
    }
}

async fn apply_local_phase(
    runner: &GitRunner,
    repo_path: &Path,
    git_dirs: &GitDirs,
    journal: &mut TransactionJournal,
    cancel: Option<CancellationToken>,
) -> Result<TransactionStepResult, AppError> {
    // Record the post-Phase-1 HEAD commit OID so rollback and finalization can detect
    // any independent commits or resets made after this point.
    let phase2_head = rev_parse_head(runner, repo_path, cancel.clone()).await?;
    journal.expected_head = Some(phase2_head);
    transition_state(&git_dirs.git_dir, journal, TransactionState::ApplyingLocal)?;

    if !journal.has_local_changes {
        transition_state(&git_dirs.git_dir, journal, TransactionState::ReadyToReview)?;
        return Ok(TransactionStepResult {
            journal: journal.clone(),
            conflicts: Vec::new(),
        });
    }

    let worktree_commit = journal
        .snapshots
        .worktree_commit
        .clone()
        .ok_or_else(|| {
            AppError::transaction_failed(
                "tx.engine.apply_local",
                format!(
                    "Transaction '{}' has hasLocalChanges=true but no worktreeCommit recorded.",
                    journal.id
                ),
                TechnicalDetails::default(),
            )
        })?;

    let cp_res = runner
        .run(
            GitCommand::new("cherry-pick")
                .cwd(repo_path)
                .args(["--no-commit", &worktree_commit])
                .stage("tx.engine.apply_local")
                .maybe_cancel_token(cancel.clone()),
        )
        .await;

    match cp_res {
        Ok(_) => {
            journal.pending_phase2_marker_cleanup = git_dirs
                .git_dir
                .join("CHERRY_PICK_HEAD")
                .exists()
                || git_dirs.git_dir.join("MERGE_MSG").exists();
            journal.expected_review_index_tree =
                Some(write_live_index_tree(runner, repo_path, cancel).await?);
            transition_state(&git_dirs.git_dir, journal, TransactionState::ReadyToReview)?;
            cleanup_owned_phase2_markers(&git_dirs.git_dir, journal)?;
            Ok(TransactionStepResult {
                journal: journal.clone(),
                conflicts: Vec::new(),
            })
        }
        Err(cp_err) => {
            let unmerged = match runner.unmerged_files(repo_path, cancel.clone()).await {
                Ok(list) => list,
                Err(probe_err) => {
                    return Err(preserve_journal_on_probe_failure(
                        cp_err,
                        probe_err,
                        "tx.engine.apply_local_probe",
                    ));
                }
            };

            if !unmerged.is_empty() {
                let conflicts = list_conflicts(
                    runner,
                    repo_path,
                    ConflictPhase::LocalConflicts,
                    cancel,
                )
                .await?;
                journal.pending_local_conflicts =
                    conflicts.iter().map(|c| c.path.clone()).collect();
                record_entered_conflicts(journal, &conflicts);
                transition_state(&git_dirs.git_dir, journal, TransactionState::LocalConflicts)?;
                return Ok(TransactionStepResult {
                    journal: journal.clone(),
                    conflicts,
                });
            }

            Err(rollback_on_fatal(runner, repo_path, git_dirs, journal, cp_err).await)
        }
    }
}

fn record_entered_conflicts(journal: &mut TransactionJournal, conflicts: &[ConflictEntry]) {
    for conflict in conflicts {
        if !journal.conflicted_paths.iter().any(|p| p == &conflict.path) {
            journal.conflicted_paths.push(conflict.path.clone());
        }
        // Clear any earlier-phase resolution if the same file conflicts again in a later phase.
        journal.resolved_conflicts.remove(&conflict.path);
    }
}

fn record_manual_resolutions_for_unresolved_choices(journal: &mut TransactionJournal) {
    let mut paths: Vec<String> = journal.conflicted_paths.clone();
    for path in &journal.pending_local_conflicts {
        if !paths.iter().any(|p| p == path) {
            paths.push(path.clone());
        }
    }
    for path in paths {
        journal
            .resolved_conflicts
            .entry(path)
            .or_insert(ResolvedConflictChoice::Manual);
    }
}

#[cfg(test)]
type BeforeSwitchHook = Box<dyn FnOnce() + Send>;

#[cfg(test)]
static BEFORE_SWITCH_HOOKS: std::sync::LazyLock<
    std::sync::Mutex<HashMap<PathBuf, BeforeSwitchHook>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

#[cfg(test)]
pub(crate) fn set_before_switch_hook(git_dir: &Path, hook: impl FnOnce() + Send + 'static) {
    let key = fs::canonicalize(git_dir)
        .or_else(|_| std::path::absolute(git_dir))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    BEFORE_SWITCH_HOOKS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key, Box::new(hook));
}

#[cfg(test)]
fn run_before_switch_hook(git_dir: &Path) {
    let key = fs::canonicalize(git_dir)
        .or_else(|_| std::path::absolute(git_dir))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    let hook = BEFORE_SWITCH_HOOKS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&key);
    if let Some(cb) = hook {
        cb();
    }
}

async fn perform_switch_branch(
    runner: &GitRunner,
    repo_path: &Path,
    git_dirs: &GitDirs,
    journal: &mut TransactionJournal,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    let short_branch = journal
        .target_ref
        .strip_prefix("refs/heads/")
        .unwrap_or(&journal.target_ref)
        .to_string();
    let full_local_ref = format!("refs/heads/{short_branch}");

    // Distinguish exact "ref missing" (exit code 1) from any real Git error.
    let local_branch_oid = match runner
        .run(
            GitCommand::new("rev-parse")
                .cwd(repo_path)
                .args(["--verify", "--quiet", &full_local_ref])
                .stage("tx.engine.switch_probe")
                .maybe_cancel_token(cancel.clone()),
        )
        .await
    {
        Ok(out) => Some(out.stdout_str().trim().to_string()),
        Err(err) if err.technical.exit_code == Some(1) => None,
        Err(err) => return Err(err),
    };

    if let Some(remote_ref) = journal.create_tracking_from_ref.clone() {
        // Creating a brand-new local tracking branch inside the transaction: refuse if a local
        // branch appeared concurrently (and clear `create_tracking_from_ref` first so rollback
        // will never delete a branch that was created externally).
        if local_branch_oid.is_some() {
            journal.create_tracking_from_ref = None;
            write_journal_atomic(&git_dirs.git_dir, journal)?;
            return Err(AppError::transaction_failed(
                "tx.engine.branch_exists",
                format!(
                    "Cannot create tracking branch '{short_branch}' because local branch '{short_branch}' already exists."
                ),
                TechnicalDetails::default(),
            ));
        }

        let remote_oid = match runner
            .run(
                GitCommand::new("rev-parse")
                    .cwd(repo_path)
                    .args(["--verify", "--quiet", &remote_ref])
                    .stage("tx.engine.switch_probe")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await
        {
            Ok(out) => Some(out.stdout_str().trim().to_string()),
            Err(err) if err.technical.exit_code == Some(1) => None,
            Err(err) => return Err(err),
        };
        if remote_oid.as_deref() != Some(journal.target_commit.as_str()) {
            journal.create_tracking_from_ref = None;
            write_journal_atomic(&git_dirs.git_dir, journal)?;
            return Err(AppError::transaction_failed(
                "tx.engine.target_moved",
                format!(
                    "Remote tracking ref '{remote_ref}' moved (expected snapshotted commit '{}'). Retry the operation.",
                    journal.target_commit
                ),
                TechnicalDetails::default(),
            ));
        }

        #[cfg(test)]
        run_before_switch_hook(&git_dirs.git_dir);

        // Create the new local branch from the PINNED `journal.target_commit` OID (NOT from
        // `remote_ref`) so a concurrent background fetch advancing `remote_ref` between the
        // pre-check and `git switch` can never check out an unsnapshotted commit or strand
        // a branch at a different OID from `journal.target_commit`.
        runner
            .run(
                GitCommand::new("switch")
                    .cwd(repo_path)
                    .args([
                        "--no-overwrite-ignore",
                        "--no-track",
                        "-c",
                        &short_branch,
                        &journal.target_commit,
                    ])
                    .stage("tx.engine.switch")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await?;

        // Configure upstream tracking to `remote_ref` inside the transaction. Because the branch
        // is already pinned at `journal.target_commit`, any failure here (e.g. if `remote_ref`
        // was concurrently deleted) triggers rollback which deletes both the branch and config.
        let upstream_spec = format!("--set-upstream-to={remote_ref}");
        runner
            .run(
                GitCommand::new("branch")
                    .cwd(repo_path)
                    .args([upstream_spec.as_str(), short_branch.as_str()])
                    .stage("tx.engine.set_upstream")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await?;

        let actual_head = rev_parse_head(runner, repo_path, cancel.clone()).await?;
        let actual_branch = read_symbolic_branch(runner, repo_path, cancel).await?;
        if actual_head != journal.target_commit
            || actual_branch.as_deref() != Some(short_branch.as_str())
        {
            return Err(AppError::transaction_failed(
                "tx.engine.target_moved",
                format!(
                    "New tracking branch '{short_branch}' moved concurrently during switch (expected commit '{}', checked out {:?} at '{actual_head}'). Rolling back safely.",
                    journal.target_commit, actual_branch
                ),
                TechnicalDetails::default(),
            ));
        }

        return Ok(());
    }

    if let Some(ref branch_oid) = local_branch_oid {
        // Verify the named local branch still points to the snapshotted `target_commit`.
        if branch_oid != &journal.target_commit {
            return Err(AppError::transaction_failed(
                "tx.engine.target_moved",
                format!(
                    "Target branch '{short_branch}' moved to '{branch_oid}' (expected snapshotted commit '{}'). Retry the operation.",
                    journal.target_commit
                ),
                TechnicalDetails::default(),
            ));
        }

        #[cfg(test)]
        run_before_switch_hook(&git_dirs.git_dir);

        runner
            .run(
                GitCommand::new("switch")
                    .cwd(repo_path)
                    .args(["--no-overwrite-ignore", &short_branch])
                    .stage("tx.engine.switch")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await?;

        // Re-verify checked-out branch AND HEAD OID after switch in case an external Git
        // process moved the branch between the pre-switch probe and `git switch`.
        let actual_head = rev_parse_head(runner, repo_path, cancel.clone()).await?;
        let actual_branch = read_symbolic_branch(runner, repo_path, cancel).await?;
        if actual_head != journal.target_commit
            || actual_branch.as_deref() != Some(short_branch.as_str())
        {
            return Err(AppError::transaction_failed(
                "tx.engine.target_moved",
                format!(
                    "Target branch '{short_branch}' moved concurrently during switch (expected commit '{}', checked out {:?} at '{actual_head}'). Rolling back safely.",
                    journal.target_commit, actual_branch
                ),
                TechnicalDetails::default(),
            ));
        }
    } else {
        #[cfg(test)]
        run_before_switch_hook(&git_dirs.git_dir);

        runner
            .run(
                GitCommand::new("switch")
                    .cwd(repo_path)
                    .args(["--no-overwrite-ignore", "--detach", &journal.target_commit])
                    .stage("tx.engine.switch")
                    .maybe_cancel_token(cancel.clone()),
            )
            .await?;

        let actual_head = rev_parse_head(runner, repo_path, cancel).await?;
        if actual_head != journal.target_commit {
            return Err(AppError::transaction_failed(
                "tx.engine.target_moved",
                format!(
                    "Detached switch landed on '{actual_head}' instead of snapshotted commit '{}'. Rolling back safely.",
                    journal.target_commit
                ),
                TechnicalDetails::default(),
            ));
        }
    }

    let _ = git_dirs;
    Ok(())
}

async fn read_symbolic_branch(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<Option<String>, AppError> {
    match runner
        .run(
            GitCommand::new("symbolic-ref")
                .cwd(repo_path)
                .args(["--quiet", "--short", "HEAD"])
                .stage("tx.engine.branch")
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

/// Safely removes snapshotted `untracked_colliding` worktree entries BEFORE `git reset --hard`,
/// while they still refer to the original worktree paths (preventing symlink-following,
/// file/directory replacement conflicts, and case-insensitive deletion of newly restored tracked
/// files), then resets tracked files to `originalHead`.
async fn clean_worktree_to_original_head(
    runner: &GitRunner,
    repo_path: &Path,
    journal: &TransactionJournal,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    if !journal.has_local_changes {
        return Ok(());
    }

    if !journal.snapshots.untracked_colliding.is_empty() {
        let abs_repo_root = std::path::absolute(repo_path).map_err(|err| {
            AppError::io(
                "tx.engine.clean_untracked",
                format!(
                    "Failed to resolve repository root '{}': {err}",
                    repo_path.display()
                ),
                Some(repo_path.display().to_string()),
            )
        })?;

        for rel_path in &journal.snapshots.untracked_colliding {
            remove_colliding_worktree_entry(&abs_repo_root, rel_path)?;
        }
    }

    runner
        .run(
            GitCommand::new("reset")
                .cwd(repo_path)
                .args(["--hard", journal.original_head.as_str()])
                .stage("tx.engine.clean_worktree")
                .maybe_cancel_token(cancel),
        )
        .await?;

    Ok(())
}

/// Removes a single snapshotted colliding path relative to `abs_repo_root` without ever
/// traversing `..`, absolute components, or symlinks in any parent directory.
pub(crate) fn remove_colliding_worktree_entry(
    abs_repo_root: &Path,
    rel_path: &str,
) -> Result<(), AppError> {
    let rel = Path::new(rel_path);
    let mut components = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => components.push(part),
            _ => {
                return Err(AppError::transaction_failed(
                    "tx.engine.unsafe_path",
                    format!("Refusing to remove unsafe colliding path '{rel_path}' outside worktree."),
                    TechnicalDetails::new().with_file_path(rel_path),
                ));
            }
        }
    }
    if components.is_empty() {
        return Ok(());
    }

    // Walk every strict ancestor directory and refuse to traverse symlinks or Windows junctions.
    let mut current = PathBuf::from(abs_repo_root);
    for dir_part in &components[..components.len() - 1] {
        current.push(dir_part);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if crate::platform::fs_ops::is_symlink_or_junction(&meta) {
                    return Err(AppError::transaction_failed(
                        "tx.engine.unsafe_path",
                        format!(
                            "Refusing to traverse symlink ancestor '{}' while cleaning colliding path '{rel_path}'.",
                            current.display()
                        ),
                        TechnicalDetails::new().with_file_path(current.display().to_string()),
                    ));
                }
                if !meta.file_type().is_dir() {
                    // Ancestor is already a regular file; child cannot exist beneath it.
                    return Ok(());
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(err) => {
                return Err(AppError::io(
                    "tx.engine.clean_untracked",
                    format!(
                        "Failed to inspect ancestor directory '{}': {err}",
                        current.display()
                    ),
                    Some(current.display().to_string()),
                ));
            }
        }
    }

    current.push(components[components.len() - 1]);
    match fs::symlink_metadata(&current) {
        Ok(meta) => {
            if crate::platform::fs_ops::is_symlink_dir(&meta) {
                // Windows directory symlink or NTFS junction: `remove_dir` deletes ONLY the
                // reparse point itself without following or touching its target directory.
                if let Err(err) = fs::remove_dir(&current) {
                    if err.kind() != ErrorKind::NotFound {
                        return Err(AppError::io(
                            "tx.engine.clean_untracked",
                            format!(
                                "Failed to remove colliding directory symlink '{}' after snapshot: {err}",
                                current.display()
                            ),
                            Some(current.display().to_string()),
                        ));
                    }
                }
            } else if meta.file_type().is_dir() {
                if let Err(err) = fs::remove_dir(&current) {
                    if err.kind() != ErrorKind::NotFound && err.kind() != ErrorKind::DirectoryNotEmpty
                    {
                        return Err(AppError::io(
                            "tx.engine.clean_untracked",
                            format!(
                                "Failed to remove colliding directory '{}': {err}",
                                current.display()
                            ),
                            Some(current.display().to_string()),
                        ));
                    }
                }
            } else {
                // Regular file or file symlink itself (never follows symlink target).
                fs::remove_file(&current).map_err(|err| {
                    AppError::io(
                        "tx.engine.clean_untracked",
                        format!(
                            "Failed to remove colliding untracked file '{}' after snapshot: {err}",
                            current.display()
                        ),
                        Some(current.display().to_string()),
                    )
                })?;
            }
            prune_empty_parent_dirs(&current, abs_repo_root);
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(AppError::io(
                "tx.engine.clean_untracked",
                format!(
                    "Failed to inspect colliding untracked file '{}': {err}",
                    current.display()
                ),
                Some(current.display().to_string()),
            ));
        }
    }

    Ok(())
}

fn prune_empty_parent_dirs(file_path: &Path, repo_root: &Path) {
    let mut current = file_path.parent();
    while let Some(dir) = current {
        if dir == repo_root || !dir.starts_with(repo_root) {
            break;
        }
        match fs::symlink_metadata(dir) {
            Ok(meta)
                if !crate::platform::fs_ops::is_symlink_or_junction(&meta)
                    && meta.file_type().is_dir() =>
            {
                if fs::remove_dir(dir).is_err() {
                    break;
                }
            }
            _ => break,
        }
        current = dir.parent();
    }
}

/// Identifies paths whose staged content (`indexTree != originalHead`) would be silently
/// discarded by Phase 2 (`cherry-pick --no-commit <worktreeCommit>`) + Apply:
/// - Staged modification reverted back to HEAD in worktree (`HEAD=A, index=B, wt=A`)
/// - Staged new file deleted from worktree (`HEAD=None, index=B, wt=None`)
/// - Staged `git rm --cached` with unchanged file still on disk (`HEAD=A, index=None, wt=A`)
/// - Staged modification/addition of a tracked file whose working copy was deleted (`HEAD=A, index=B, wt=DELETED`)
async fn find_staged_only_paths(
    runner: &GitRunner,
    repo_path: &Path,
    original_head: &str,
    index_tree: &str,
    worktree_commit: &str,
    cancel: Option<CancellationToken>,
) -> Result<Vec<String>, AppError> {
    let staged_out = runner
        .run(
            GitCommand::new("diff-tree")
                .cwd(repo_path)
                .args(["-r", "--raw", "-z", original_head, index_tree])
                .stage("tx.engine.check_staged_only")
                .maybe_cancel_token(cancel.clone()),
        )
        .await?;

    let staged_statuses = parse_diff_tree_raw_z(&staged_out.stdout)?;
    if staged_statuses.is_empty() {
        return Ok(Vec::new());
    }

    let wt_out = runner
        .run(
            GitCommand::new("diff-tree")
                .cwd(repo_path)
                .args(["-r", "--raw", "-z", original_head, worktree_commit])
                .stage("tx.engine.check_staged_only")
                .maybe_cancel_token(cancel),
        )
        .await?;

    let wt_statuses = parse_diff_tree_raw_z(&wt_out.stdout)?;

    let mut lost: Vec<String> = staged_statuses
        .into_iter()
        .filter_map(|(path, staged_status)| match wt_statuses.get(&path).copied() {
            // Worktree matches HEAD: `worktreeCommit` has no diff for this path.
            None => Some(path),
            // Staged content exists (`M`/`A`/`T`), but worktree deleted the file (`D`):
            // Phase 2 would replay the deletion and Apply would drop the staged content.
            Some('D') if staged_status != 'D' => Some(path),
            _ => None,
        })
        .collect();
    lost.sort();
    Ok(lost)
}

/// Parses `git diff-tree -r --raw -z <A> <B>` into `path -> status_char` (`A`, `M`, `D`, `T`, ...).
fn parse_diff_tree_raw_z(bytes: &[u8]) -> Result<HashMap<String, char>, AppError> {
    let mut map = HashMap::new();
    let mut tokens = bytes.split(|&b| b == 0).filter(|t| !t.is_empty());
    while let Some(meta_bytes) = tokens.next() {
        let meta = std::str::from_utf8(meta_bytes).map_err(|err| {
            AppError::internal(
                "tx.engine.check_staged_only",
                format!("Invalid UTF-8 in diff-tree --raw metadata: {err}"),
            )
        })?;
        let status_char = meta
            .split_whitespace()
            .last()
            .and_then(|s| s.chars().next())
            .ok_or_else(|| {
                AppError::internal(
                    "tx.engine.check_staged_only",
                    format!("Malformed diff-tree --raw entry '{meta}'."),
                )
            })?;
        let path_bytes = tokens.next().ok_or_else(|| {
            AppError::internal(
                "tx.engine.check_staged_only",
                "Truncated diff-tree --raw -z output: missing path token.",
            )
        })?;
        let path = String::from_utf8_lossy(path_bytes).into_owned();
        map.insert(path, status_char);
    }
    Ok(map)
}

async fn abort_before_worktree_mutation(
    runner: &GitRunner,
    repo_path: &Path,
    git_dirs: &GitDirs,
    journal: &mut TransactionJournal,
) -> Result<(), AppError> {
    // Persist cleanup-only checkpoint BEFORE unpinning any refs so an interruption
    // between ref deletion and journal deletion can never trigger destructive rollback.
    journal.state = TransactionState::RollingBack;
    journal.cleanup_only = true;
    write_journal_atomic(&git_dirs.git_dir, journal)?;
    cleanup_tx_refs(runner, repo_path, journal, None).await?;
    delete_raw_worktree_dir(&git_dirs.git_dir, &journal.id)?;
    delete_journal(&git_dirs.git_dir)?;
    Ok(())
}

async fn verify_phase1_merge_completed(
    runner: &GitRunner,
    repo_path: &Path,
    git_dir: &Path,
    journal: &TransactionJournal,
    cancel: Option<CancellationToken>,
) -> Result<(), AppError> {
    if git_dir.join("MERGE_HEAD").exists() || git_dir.join("SQUASH_MSG").exists() {
        return Err(AppError::transaction_failed(
            "tx.engine.merge_verification",
            "Git merge exited 0 but left an uncommitted MERGE_HEAD or SQUASH_MSG state.",
            TechnicalDetails::default(),
        ));
    }

    if !is_commit_ancestor(runner, repo_path, &journal.target_commit, "HEAD", cancel).await? {
        return Err(AppError::transaction_failed(
            "tx.engine.merge_verification",
            format!(
                "Git merge exited 0, but target commit '{}' is not an ancestor of HEAD.",
                journal.target_commit
            ),
            TechnicalDetails::default(),
        ));
    }

    Ok(())
}

async fn write_live_index_tree(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<String, AppError> {
    let out = runner
        .run(
            GitCommand::new("write-tree")
                .cwd(repo_path)
                .stage("tx.engine.write_tree")
                .maybe_cancel_token(cancel),
        )
        .await?;
    Ok(out.stdout_str().trim().to_string())
}

async fn rev_parse_head(
    runner: &GitRunner,
    repo_path: &Path,
    cancel: Option<CancellationToken>,
) -> Result<String, AppError> {
    let out = runner
        .run(
            GitCommand::new("rev-parse")
                .cwd(repo_path)
                .args(["--verify", "HEAD^{commit}"])
                .stage("tx.engine.head")
                .maybe_cancel_token(cancel),
        )
        .await?;
    Ok(out.stdout_str().trim().to_string())
}

async fn is_commit_ancestor(
    runner: &GitRunner,
    repo_path: &Path,
    ancestor: &str,
    descendant: &str,
    cancel: Option<CancellationToken>,
) -> Result<bool, AppError> {
    match runner
        .run(
            GitCommand::new("merge-base")
                .cwd(repo_path)
                .args(["--is-ancestor", ancestor, descendant])
                .stage("tx.engine.is_ancestor")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(_) => Ok(true),
        Err(err) if err.technical.exit_code == Some(1) => Ok(false),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
static BEFORE_CLEANUP_CP_MARKERS_FAULTS: std::sync::LazyLock<
    std::sync::Mutex<HashMap<PathBuf, AppError>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

#[cfg(test)]
pub(crate) fn arm_before_cleanup_cp_markers_fault(git_dir: &Path, err: AppError) {
    let key = fs::canonicalize(git_dir)
        .or_else(|_| std::path::absolute(git_dir))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    BEFORE_CLEANUP_CP_MARKERS_FAULTS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key, err);
}

#[cfg(test)]
fn take_before_cleanup_cp_markers_fault(git_dir: &Path) -> Option<AppError> {
    let key = fs::canonicalize(git_dir)
        .or_else(|_| std::path::absolute(git_dir))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    BEFORE_CLEANUP_CP_MARKERS_FAULTS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&key)
}

/// Removes GitQuay's own Phase 2 cherry-pick markers (`CHERRY_PICK_HEAD` and `MERGE_MSG`)
/// ONLY when `journal.pending_phase2_marker_cleanup` is `true`, no foreign in-progress Git
/// state exists (`MERGE_HEAD`, `REBASE_HEAD`, `REVERT_HEAD`, `rebase-merge`, `rebase-apply`),
/// `CHERRY_PICK_HEAD` (if present) matches `journal.snapshots.worktree_commit`, AND `MERGE_MSG`
/// (if present) provably belongs to GitQuay's snapshot commit (`SNAPSHOT_COMMIT_MESSAGE`).
///
/// Clears `pending_phase2_marker_cleanup` durably once cleanup succeeds so later Resume/Finalize
/// calls never touch external Git operations.
fn cleanup_owned_phase2_markers(
    git_dir: &Path,
    journal: &mut TransactionJournal,
) -> Result<(), AppError> {
    if !journal.pending_phase2_marker_cleanup {
        return Ok(());
    }

    // 1. Never remove any markers if a foreign in-progress Git operation is active.
    let merge_head_path = git_dir.join("MERGE_HEAD");
    if merge_head_path.exists() {
        return Err(AppError::transaction_failed(
            "tx.engine.foreign_git_state",
            format!(
                "Refusing to remove Phase 2 markers for transaction '{}': foreign Git state '{}' is active.",
                journal.id,
                merge_head_path.display()
            ),
            TechnicalDetails::new().with_file_path(merge_head_path.display().to_string()),
        ));
    }
    if let Some(ext) = detect_non_gitquay_git_state(git_dir)? {
        return Err(AppError::transaction_failed(
            "tx.engine.foreign_git_state",
            format!(
                "Refusing to remove Phase 2 markers for transaction '{}': foreign Git {} ({}) is active.",
                journal.id,
                ext.kind.display_name(),
                ext.marker_path
            ),
            TechnicalDetails::new().with_file_path(ext.marker_path),
        ));
    }

    // 2. If `CHERRY_PICK_HEAD` exists, verify it matches this transaction's `worktree_commit`.
    let cp_head_path = git_dir.join("CHERRY_PICK_HEAD");
    if cp_head_path.exists() {
        let oid = fs::read_to_string(&cp_head_path)
            .map_err(|err| {
                AppError::io(
                    "tx.engine.cleanup_markers",
                    format!(
                        "Failed to inspect CHERRY_PICK_HEAD '{}': {err}",
                        cp_head_path.display()
                    ),
                    Some(cp_head_path.display().to_string()),
                )
            })?
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if journal.snapshots.worktree_commit.as_deref() != Some(oid.as_str()) {
            return Err(AppError::transaction_failed(
                "tx.engine.foreign_cherry_pick_state",
                format!(
                    "Refusing to delete external CHERRY_PICK_HEAD ('{oid}') that does not belong to transaction '{}'.",
                    journal.id
                ),
                TechnicalDetails::new().with_file_path(cp_head_path.display().to_string()),
            ));
        }
    }

    // 3. Independently verify `MERGE_MSG` ownership before deleting it: only delete when its
    //    content provably matches GitQuay's ephemeral Phase 2 snapshot commit message.
    let merge_msg_path = git_dir.join("MERGE_MSG");
    if merge_msg_path.exists() {
        let msg_content = fs::read_to_string(&merge_msg_path).map_err(|err| {
            AppError::io(
                "tx.engine.cleanup_markers",
                format!(
                    "Failed to inspect MERGE_MSG '{}': {err}",
                    merge_msg_path.display()
                ),
                Some(merge_msg_path.display().to_string()),
            )
        })?;
        let first_line = msg_content
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim();
        if first_line != SNAPSHOT_COMMIT_MESSAGE {
            return Err(AppError::transaction_failed(
                "tx.engine.foreign_git_state",
                format!(
                    "Refusing to delete MERGE_MSG '{}' for transaction '{}': its content does not match GitQuay's Phase 2 snapshot message.",
                    merge_msg_path.display(),
                    journal.id
                ),
                TechnicalDetails::new().with_file_path(merge_msg_path.display().to_string()),
            ));
        }
    }

    for path in [&cp_head_path, &merge_msg_path] {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                return Err(AppError::io(
                    "tx.engine.cleanup_markers",
                    format!("Failed to remove '{}': {err}", path.display()),
                    Some(path.display().to_string()),
                ));
            }
        }
    }

    journal.pending_phase2_marker_cleanup = false;
    write_journal_atomic(git_dir, journal)?;
    Ok(())
}

fn transition_state(
    git_dir: &Path,
    journal: &mut TransactionJournal,
    next_state: TransactionState,
) -> Result<(), AppError> {
    journal.state = next_state;
    write_journal_atomic(git_dir, journal)?;
    Ok(())
}

fn require_active_journal(git_dir: &Path, stage: &str) -> Result<TransactionJournal, AppError> {
    read_journal(git_dir)?.ok_or_else(|| {
        AppError::transaction_failed(
            stage,
            "No active GitQuay transaction journal was found in this repository.",
            TechnicalDetails::default(),
        )
    })
}

fn unresumable_state_error(journal: &TransactionJournal) -> AppError {
    AppError::new(
        ErrorCategory::TransactionFailed,
        "tx.recovery.unresumable",
        "Transaction Cannot Be Resumed",
        format!(
            "Interrupted transaction '{}' stopped in state {:?} and cannot be resumed safely. Roll back to restore the repository to its exact pre-operation state.",
            journal.id, journal.state
        ),
        TechnicalDetails::default(),
        vec![
            RecoveryAction::RollbackTransaction,
            RecoveryAction::CopyDiagnosticBundle,
        ],
        true,
    )
}

fn preserve_journal_on_probe_failure(
    original_err: AppError,
    probe_err: AppError,
    stage: &str,
) -> AppError {
    let mut combined = AppError::new(
        ErrorCategory::TransactionFailed,
        stage,
        "Unable to Inspect Repository Conflict State",
        format!(
            "Git operation failed ({}) and probing unmerged files also failed ({}). The transaction journal was preserved so you can safely roll back.",
            original_err.message, probe_err.message
        ),
        (*original_err.technical).clone(),
        vec![
            RecoveryAction::RollbackTransaction,
            RecoveryAction::CopyDiagnosticBundle,
        ],
        true,
    );
    combined = append_error_note(combined, format!("Unmerged-path probe error: {probe_err}"));
    combined
}

fn append_error_note(mut err: AppError, note: String) -> AppError {
    let combined = match err.technical.stderr_tail.take() {
        Some(existing) if !existing.is_empty() => format!("{existing}\n{note}"),
        _ => note,
    };
    let technical = (*err.technical).clone().with_stderr(combined);
    err.with_technical(technical)
}

async fn rollback_on_fatal(
    runner: &GitRunner,
    repo_path: &Path,
    git_dirs: &GitDirs,
    journal: &mut TransactionJournal,
    original_err: AppError,
) -> AppError {
    if let Err(rb_err) = rollback_transaction(runner, repo_path, git_dirs, journal, None).await {
        return append_error_note(
            original_err,
            format!("Automatic rollback after fatal error also failed: {rb_err}"),
        );
    }
    original_err
}
