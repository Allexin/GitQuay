//! Typed Zero-Stash Transaction completion, conflict resolution, rollback, and recovery
//! workflows (`docs/SPECIFICATION.md` §§3.2, 4.2–4.4).
//!
//! Exposes the command-facing workflow operations required to inspect, resolve conflicts in,
//! continue, apply (finalize), cancel/roll back, or resume any paused Switch Branch, Integrate,
//! or Pull transaction on the project's Exclusive Mutation Lane (and Background Read-Only Lane
//! for inspection).

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::adapter::AdapterAfterUpdateHook;
use crate::error::{AppError, TechnicalDetails};
use crate::project::{BackgroundOperation, MutationContentionPolicy, MutationOperation};
use crate::tx::{
    abort_external_git_state, cancel_transaction as tx_cancel_transaction,
    continue_after_local_conflicts, continue_after_merge_conflicts, finalize_transaction,
    inspect_recovery_state, list_conflicts, mark_transaction_manually_resolved, read_journal,
    resolve_conflicts_bulk, resume_transaction as tx_resume_transaction,
    rollback_active_transaction, ConflictEntry, ConflictPhase, ConflictResolution,
    ExternalGitState, FinalizedTransaction, RecoveryState, TransactionJournal, TransactionState,
    TransactionStepResult,
};
use crate::workflows::commit_revert::{validate_repo_relative_path, WorkflowContext};

// ---------------------------------------------------------------------------
// Public DTOs (tauri-specta typed IPC contracts)
// ---------------------------------------------------------------------------

/// Current Zero-Stash transaction and recovery state for a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransactionStatusResponse {
    pub project_id: String,
    pub recovery: RecoveryState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_journal: Option<TransactionJournal>,
    pub conflicts: Vec<ConflictEntry>,
}

/// Request payload for resolving one or more conflicted files in the active transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ResolveTransactionConflictRequest {
    pub project_id: String,
    pub transaction_id: String,
    pub paths: Vec<String>,
    pub resolution: ConflictResolution,
}

/// Request payload for advancing a transaction after all conflicts in the current phase are resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ContinueTransactionRequest {
    pub project_id: String,
    pub transaction_id: String,
}

/// Request payload for applying/finalizing a transaction in `READY_TO_REVIEW`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ApplyTransactionRequest {
    pub project_id: String,
    pub transaction_id: String,
}

/// Request payload for cancelling/rolling back an active or interrupted transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CancelTransactionRequest {
    pub project_id: String,
    /// Optional expected transaction ID (validated when supplied; omit for crash recovery rollback).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transaction_id: Option<String>,
}

/// Request payload for marking an interrupted Zero-Stash transaction as manually resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MarkTransactionResolvedRequest {
    pub project_id: String,
    pub transaction_id: String,
}

// ---------------------------------------------------------------------------
// Workflow entry points (dual-lane isolated)
// ---------------------------------------------------------------------------

/// Inspects active transaction, conflict list, and recovery state on the Background Read-Only Lane.
pub async fn get_transaction_state(
    ctx: &WorkflowContext,
) -> Result<TransactionStatusResponse, AppError> {
    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let project_id = ctx.handle.project_id().to_string();

    ctx.handle
        .run_background(BackgroundOperation::Status, move |cancel| async move {
            let recovery = inspect_recovery_state(&git, &repo_path, Some(cancel.clone())).await?;
            let active_journal = read_journal(&git_dir)?;
            let conflicts = match active_journal
                .as_ref()
                .and_then(|j| ConflictPhase::from_tx_state(j.state))
            {
                Some(phase) => list_conflicts(&git, &repo_path, phase, Some(cancel)).await?,
                None => Vec::new(),
            };

            Ok(TransactionStatusResponse {
                project_id,
                recovery,
                active_journal,
                conflicts,
            })
        })
        .await
}

/// Resolves one or more conflicted files in the active transaction using explicit Keep Local /
/// Use Server direction mapping on the Exclusive Mutation Lane.
pub async fn resolve_transaction_conflict(
    ctx: &WorkflowContext,
    request: &ResolveTransactionConflictRequest,
) -> Result<TransactionStepResult, AppError> {
    if request.paths.is_empty() {
        return Err(AppError::invalid_input(
            "tx.workflow.resolve.empty_paths",
            "Specify at least one conflicted file path to resolve.",
        ));
    }

    let mut validated_paths = Vec::with_capacity(request.paths.len());
    for raw in &request.paths {
        validated_paths.push(validate_repo_relative_path(
            raw,
            "tx.workflow.resolve.validate_path",
        )?);
    }
    let tx_id = request.transaction_id.trim().to_string();
    if tx_id.is_empty() {
        return Err(AppError::invalid_input(
            "tx.workflow.resolve.tx_id",
            "Transaction ID must not be empty.",
        ));
    }
    let resolution = request.resolution;

    ctx.handle
        .run_mutation(
            MutationOperation::Transaction,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git_dir = ctx.handle.git_dir();
                let git = ctx.handle.git_runner();

                let journal = require_matching_journal(git_dir, &tx_id, "tx.workflow.resolve")?;
                let phase = ConflictPhase::from_tx_state(journal.state).ok_or_else(|| {
                    AppError::transaction_failed(
                        "tx.workflow.resolve.invalid_state",
                        format!(
                            "Transaction '{}' is in state {:?}, which has no active conflicts to resolve.",
                            journal.id, journal.state
                        ),
                        TechnicalDetails::default(),
                    )
                })?;

                resolve_conflicts_bulk(git, repo_path, &journal, &validated_paths, resolution, None)
                    .await?;

                let updated_journal =
                    require_matching_journal(git_dir, &tx_id, "tx.workflow.resolve")?;
                let remaining_conflicts = list_conflicts(git, repo_path, phase, None).await?;

                Ok(TransactionStepResult {
                    journal: updated_journal,
                    conflicts: remaining_conflicts,
                })
            },
        )
        .await
}

/// Advances a paused transaction from `MERGE_CONFLICTS` or `LOCAL_CONFLICTS` after all conflicts
/// in the current phase have been resolved, executing on the Exclusive Mutation Lane.
pub async fn continue_transaction(
    ctx: &WorkflowContext,
    request: &ContinueTransactionRequest,
) -> Result<TransactionStepResult, AppError> {
    let tx_id = request.transaction_id.trim().to_string();
    if tx_id.is_empty() {
        return Err(AppError::invalid_input(
            "tx.workflow.continue.tx_id",
            "Transaction ID must not be empty.",
        ));
    }

    ctx.handle
        .run_mutation(
            MutationOperation::Transaction,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git_dir = ctx.handle.git_dir();
                let git = ctx.handle.git_runner();

                let journal = require_matching_journal(git_dir, &tx_id, "tx.workflow.continue")?;
                match journal.state {
                    TransactionState::MergeConflicts => {
                        continue_after_merge_conflicts(git, repo_path, None).await
                    }
                    TransactionState::LocalConflicts => {
                        continue_after_local_conflicts(git, repo_path, None).await
                    }
                    other => Err(AppError::transaction_failed(
                        "tx.workflow.continue.invalid_state",
                        format!(
                            "Transaction '{}' is in state {:?} and cannot be continued from a conflict phase.",
                            journal.id, other
                        ),
                        TechnicalDetails::default(),
                    )),
                }
            },
        )
        .await
}

/// Finalizes (`Apply`) a transaction in `READY_TO_REVIEW` (or retries interrupted finalization
/// cleanup) on the Exclusive Mutation Lane, invoking `EngineAdapter::on_after_update`.
pub async fn apply_transaction(
    ctx: &WorkflowContext,
    request: &ApplyTransactionRequest,
) -> Result<FinalizedTransaction, AppError> {
    let tx_id = request.transaction_id.trim().to_string();
    if tx_id.is_empty() {
        return Err(AppError::invalid_input(
            "tx.workflow.apply.tx_id",
            "Transaction ID must not be empty.",
        ));
    }
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();

    ctx.handle
        .run_mutation(
            MutationOperation::Transaction,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git = ctx.handle.git_runner();
                let hook = AdapterAfterUpdateHook::new(adapter, project_ctx);
                finalize_transaction(git, repo_path, &tx_id, Some(&hook), None).await
            },
        )
        .await
}

/// Cancels and rolls back an active or interrupted Zero-Stash transaction to its exact
/// pre-operation state (including deleting any remote-tracking branch created by Switch Branch)
/// on the Exclusive Mutation Lane.
pub async fn cancel_transaction_workflow(
    ctx: &WorkflowContext,
    request: &CancelTransactionRequest,
) -> Result<TransactionJournal, AppError> {
    let expected_tx_id = match request.transaction_id.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(AppError::invalid_input(
                    "tx.workflow.cancel.tx_id",
                    "Transaction ID must not be empty when provided; omit transactionId to perform recovery rollback.",
                ));
            }
            Some(trimmed.to_string())
        }
        None => None,
    };

    ctx.handle
        .run_mutation(
            MutationOperation::Transaction,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git = ctx.handle.git_runner();
                match expected_tx_id.as_deref() {
                    Some(id) => tx_cancel_transaction(git, repo_path, id, None).await,
                    None => rollback_active_transaction(git, repo_path, None, None).await,
                }
            },
        )
        .await
}

/// Resumes an interrupted Zero-Stash transaction (conflict resolution, review, or interrupted
/// terminal cleanup) on the Exclusive Mutation Lane.
pub async fn resume_transaction_workflow(
    ctx: &WorkflowContext,
) -> Result<TransactionStepResult, AppError> {
    ctx.handle
        .run_mutation(
            MutationOperation::Transaction,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git = ctx.handle.git_runner();
                tx_resume_transaction(git, repo_path, None).await
            },
        )
        .await
}

/// Marks an interrupted Zero-Stash transaction as manually resolved on the Exclusive Mutation Lane
/// after verifying no unmerged files or active Git markers remain.
pub async fn mark_transaction_manually_resolved_workflow(
    ctx: &WorkflowContext,
    request: &MarkTransactionResolvedRequest,
) -> Result<TransactionJournal, AppError> {
    let tx_id = request.transaction_id.trim().to_string();
    if tx_id.is_empty() {
        return Err(AppError::invalid_input(
            "tx.workflow.mark_resolved.tx_id",
            "Transaction ID must not be empty.",
        ));
    }

    ctx.handle
        .run_mutation(
            MutationOperation::Transaction,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git = ctx.handle.git_runner();
                mark_transaction_manually_resolved(git, repo_path, &tx_id, None).await
            },
        )
        .await
}

/// Aborts an external interrupted Git state (`MERGE_HEAD`, `REBASE_HEAD`, `CHERRY_PICK_HEAD`,
/// `REVERT_HEAD`, `BISECT_LOG`) when no GitQuay transaction journal is present.
pub async fn abort_external_git_state_workflow(
    ctx: &WorkflowContext,
) -> Result<Option<ExternalGitState>, AppError> {
    ctx.handle
        .run_mutation(
            MutationOperation::Transaction,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git = ctx.handle.git_runner();
                abort_external_git_state(git, repo_path, None).await
            },
        )
        .await
}

fn require_matching_journal(
    git_dir: &std::path::Path,
    expected_tx_id: &str,
    stage: &str,
) -> Result<TransactionJournal, AppError> {
    let journal = read_journal(git_dir)?.ok_or_else(|| {
        AppError::transaction_failed(
            stage,
            "No active GitQuay transaction exists in this repository.",
            TechnicalDetails::default(),
        )
    })?;
    if journal.id != expected_tx_id {
        return Err(AppError::transaction_failed(
            "tx.engine.stale_transaction",
            format!(
                "Cannot operate on stale transaction '{expected_tx_id}': active transaction is '{}'.",
                journal.id
            ),
            TechnicalDetails::default(),
        ));
    }
    Ok(journal)
}
