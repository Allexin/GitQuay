//! Typed Zero-Stash Transaction completion, conflict resolution, rollback, and recovery
//! workflows (`docs/SPECIFICATION.md` §§3.2, 4.2–4.4).
//!
//! Exposes the command-facing workflow operations required to inspect, resolve conflicts in,
//! continue, apply (finalize), cancel/roll back, or resume any paused Switch Branch, Integrate,
//! or Pull transaction on the project's Exclusive Mutation Lane (and Background Read-Only Lane
//! for inspection).

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::adapter::unreal::is_unreal_binary_asset;
use crate::adapter::{AdapterAfterUpdateHook, DiffMergeTool, DiffMergeToolKind};
use crate::error::{AppError, ErrorCategory, RecoveryAction, TechnicalDetails};
use crate::git::parsers::parse_diff_name_status_z;
use crate::git::{CancellationToken, DiffEntry, DiffStatus, GitCommand, GitRunner};
use crate::platform::shell::resolve_executable_candidate;
use crate::project::{BackgroundOperation, MutationContentionPolicy, MutationOperation};
use crate::tx::conflict::{materialize_blob_filtered, read_unmerged_stages};
use crate::tx::{
    abort_external_git_state, cancel_transaction as tx_cancel_transaction,
    continue_after_local_conflicts, continue_after_merge_conflicts, finalize_transaction,
    inspect_recovery_state, invoke_merge_tool, list_conflicts, mark_transaction_manually_resolved,
    read_journal, resolve_conflicts_bulk, resume_transaction as tx_resume_transaction,
    rollback_active_transaction, ConflictEntry, ConflictPhase, ConflictResolution,
    ExternalGitState, FinalizedTransaction, MergeToolConfig, MergeToolResult, RecoveryState,
    ResolvedConflictChoice, TransactionJournal, TransactionState, TransactionStepResult,
};
use crate::ue_plugin::DiffAssetsParams;
use crate::workflows::commit_revert::{
    build_external_diff_invocation, categorize_change_path, derive_ue_package_path,
    detect_binary_diff_patch, ensure_path_within_repo, prune_stale_diff_temps,
    split_command_tokens, truncate_utf8_bytes, validate_repo_relative_path, write_diff_temp_file,
    ChangeCategory, FileDiffResponse, FileDiffScope, LaunchDiffMethod, LaunchFileDiffResult,
    WorkflowContext, MAX_INLINE_DIFF_BYTES,
};

// ---------------------------------------------------------------------------
// Public DTOs (tauri-specta typed IPC contracts)
// ---------------------------------------------------------------------------

/// Categorized update summary bucket for the Conflict & Update Review view
/// (`docs/SPECIFICATION.md` §2.1 & §9.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TransactionChangeCategory {
    Conflicts,
    AutoMerged,
    Updated,
    Added,
    Deleted,
    Renamed,
}

/// Single file entry in the categorized Conflict & Update Review tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransactionReviewItem {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub category: TransactionChangeCategory,
    pub change_category: ChangeCategory,
    pub is_binary_asset: bool,
    pub resolved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<ResolvedConflictChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<ConflictEntry>,
}

/// Current Zero-Stash transaction and recovery state for a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransactionStatusResponse {
    pub project_id: String,
    pub recovery: RecoveryState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_journal: Option<TransactionJournal>,
    pub conflicts: Vec<ConflictEntry>,
    #[serde(default)]
    pub review_items: Vec<TransactionReviewItem>,
}

/// Request payload for launching a 3-Way Merge Tool for a single conflicted file in the active
/// transaction (`docs/SPECIFICATION.md` §4.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LaunchMergeToolRequest {
    pub project_id: String,
    pub transaction_id: String,
    pub path: String,
}

/// Outcome returned after invoking a 3-Way Merge Tool on a conflicted file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LaunchMergeToolResponse {
    pub merge_result: MergeToolResult,
    pub step: TransactionStepResult,
}

/// Request payload for retrieving a transaction-aware inline diff preview for one file
/// inside an active Zero-Stash transaction (`MERGE_CONFLICTS`, `LOCAL_CONFLICTS`, or
/// `READY_TO_REVIEW`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransactionFileDiffRequest {
    pub project_id: String,
    pub transaction_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
}

/// Request payload for launching an external or engine-native diff tool for one file inside
/// an active Zero-Stash transaction using transaction-aware endpoints (LFS-materialized).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LaunchTransactionFileDiffRequest {
    pub project_id: String,
    pub transaction_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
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
                Some(phase) => {
                    list_conflicts(&git, &repo_path, phase, Some(cancel.clone())).await?
                }
                None => Vec::new(),
            };
            let review_items = match active_journal.as_ref() {
                Some(journal) => {
                    collect_transaction_review_items(
                        &git,
                        &repo_path,
                        journal,
                        &conflicts,
                        Some(cancel),
                    )
                    .await?
                }
                None => Vec::new(),
            };

            Ok(TransactionStatusResponse {
                project_id,
                recovery,
                active_journal,
                conflicts,
                review_items,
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

/// Launches a 3-Way Merge Tool (external text merge tool or built-in Unreal `merge-proxy`)
/// for a single conflicted file on the Exclusive Mutation Lane, verifying exit code, file
/// modification, and absence of conflict markers before staging as resolved.
pub async fn launch_transaction_merge_tool(
    ctx: &WorkflowContext,
    request: &LaunchMergeToolRequest,
) -> Result<LaunchMergeToolResponse, AppError> {
    let tx_id = request.transaction_id.trim().to_string();
    if tx_id.is_empty() {
        return Err(AppError::invalid_input(
            "tx.workflow.merge_tool.tx_id",
            "Transaction ID must not be empty.",
        ));
    }
    let norm_path = validate_repo_relative_path(&request.path, "tx.workflow.merge_tool.path")?;
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();

    ctx.handle
        .run_mutation(
            MutationOperation::Transaction,
            MutationContentionPolicy::Reject,
            || async move {
                let repo_path = ctx.handle.repo_path();
                let git_dir = ctx.handle.git_dir();
                let git = ctx.handle.git_runner();

                let journal = require_matching_journal(git_dir, &tx_id, "tx.workflow.merge_tool")?;
                let phase = ConflictPhase::from_tx_state(journal.state).ok_or_else(|| {
                    AppError::transaction_failed(
                        "tx.workflow.merge_tool.invalid_state",
                        format!(
                            "Transaction '{}' is in state {:?}, which has no active conflicts to merge.",
                            journal.id, journal.state
                        ),
                        TechnicalDetails::default(),
                    )
                })?;

                let diff_tool = adapter.resolve_diff_merge_tool(&project_ctx, Path::new(&norm_path));
                let tool_config = build_merge_tool_config(&diff_tool, &norm_path)?;

                let merge_result = invoke_merge_tool(
                    git,
                    repo_path,
                    git_dir,
                    &journal,
                    &norm_path,
                    &tool_config,
                    None,
                )
                .await?;

                let updated_journal =
                    require_matching_journal(git_dir, &tx_id, "tx.workflow.merge_tool")?;
                let remaining_conflicts = list_conflicts(git, repo_path, phase, None).await?;

                Ok(LaunchMergeToolResponse {
                    merge_result,
                    step: TransactionStepResult {
                        journal: updated_journal,
                        conflicts: remaining_conflicts,
                    },
                })
            },
        )
        .await
}

/// Converts an adapter-resolved [`DiffMergeTool`] into a [`MergeToolConfig`] accepted by
/// [`invoke_merge_tool`].
pub(crate) fn build_merge_tool_config(
    diff_tool: &DiffMergeTool,
    norm_path: &str,
) -> Result<MergeToolConfig, AppError> {
    match diff_tool.kind {
        DiffMergeToolKind::UnrealAsset => {
            let editor_exe = diff_tool.editor_exe.as_deref().ok_or_else(|| {
                AppError::new(
                    ErrorCategory::Platform,
                    "tx.workflow.merge_tool.unreal_engine",
                    "Unreal Engine Editor Not Configured",
                    diff_tool.warning.clone().unwrap_or_else(|| {
                        "Could not locate Unreal Editor executable for 3-Way Asset Merge. Configure the engine path in Settings."
                            .to_string()
                    }),
                    TechnicalDetails::new().with_file_path(norm_path),
                    vec![RecoveryAction::OpenSettings {
                        section: Some("engine".to_string()),
                    }],
                    true,
                )
            })?;
            let project_file = diff_tool.project_file.as_deref().ok_or_else(|| {
                AppError::invalid_input(
                    "tx.workflow.merge_tool.unreal_uproject",
                    "No .uproject file was resolved for this Unreal project.",
                )
            })?;
            Ok(MergeToolConfig {
                executable: "gitquay".to_string(),
                args: vec![
                    "merge-proxy".to_string(),
                    "--mode".to_string(),
                    "merge".to_string(),
                    "--editor".to_string(),
                    editor_exe.to_string(),
                    "--project".to_string(),
                    project_file.to_string(),
                    "--remote".to_string(),
                    "$REMOTE".to_string(),
                    "--local".to_string(),
                    "$LOCAL".to_string(),
                    "--base".to_string(),
                    "$BASE".to_string(),
                    "--merged".to_string(),
                    "$MERGED".to_string(),
                ],
                builtin_merge_proxy: true,
            })
        }
        DiffMergeToolKind::Text => {
            let raw_cmd = diff_tool.merge_command.as_deref().ok_or_else(|| {
                AppError::new(
                    ErrorCategory::InvalidInput,
                    "tx.workflow.merge_tool.no_tool",
                    "No External 3-Way Merge Tool Configured",
                    "No external 3-Way Merge Tool is configured. Set \"externalTools.mergeTool\" in your GitQuay settings.json (for example: \"kdiff3 $BASE $LOCAL $REMOTE -o $MERGED\") and restart or save settings, or resolve this conflict directly using Keep Local / Use Server.",
                    TechnicalDetails::new().with_file_path(norm_path),
                    vec![RecoveryAction::OpenSettings {
                        section: Some("tools".to_string()),
                    }],
                    true,
                )
            })?;
            let tokens = split_command_tokens(raw_cmd);
            if tokens.is_empty() {
                return Err(AppError::invalid_input(
                    "tx.workflow.merge_tool.empty_command",
                    "Configured external 3-Way Merge Tool command is empty.",
                ));
            }
            let raw_program = &tokens[0];
            let program = resolve_executable_candidate(raw_program)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| raw_program.trim().trim_matches('"').to_string());
            let mut args: Vec<String> = tokens.into_iter().skip(1).collect();
            let has_placeholders = args.iter().any(|arg| {
                arg.contains("$BASE")
                    || arg.contains("$LOCAL")
                    || arg.contains("$REMOTE")
                    || arg.contains("$MERGED")
            });
            if !has_placeholders {
                args.extend([
                    "$BASE".to_string(),
                    "$LOCAL".to_string(),
                    "$REMOTE".to_string(),
                    "$MERGED".to_string(),
                ]);
            }
            Ok(MergeToolConfig {
                executable: program,
                args,
                builtin_merge_proxy: false,
            })
        }
    }
}

/// Computes a transaction-aware inline text diff preview on the Background Read-Only Lane.
///
/// - For active conflicts: compares the phase-mapped Local vs Server stage blobs.
/// - In Phase 1 (`MERGE_CONFLICTS`) for non-conflicted incoming files: compares `merge_base`
///   (or `originalHead`) against `targetCommit`.
/// - In Phase 2 / `READY_TO_REVIEW`: compares `originalHead` against the current working tree
///   (capturing both committed incoming edits on `HEAD` and any re-applied local worktree edits).
pub async fn get_transaction_file_diff(
    ctx: &WorkflowContext,
    request: &TransactionFileDiffRequest,
) -> Result<FileDiffResponse, AppError> {
    let tx_id = request.transaction_id.trim().to_string();
    if tx_id.is_empty() {
        return Err(AppError::invalid_input(
            "tx.diff.inline.tx_id",
            "Transaction ID must not be empty.",
        ));
    }
    let norm_path = validate_repo_relative_path(&request.path, "tx.diff.inline.path")?;
    let norm_old_path = request
        .old_path
        .as_deref()
        .map(|raw| validate_repo_relative_path(raw, "tx.diff.inline.old_path"))
        .transpose()?;

    let repo_path = ctx.handle.repo_path().to_path_buf();
    let git_dir = ctx.handle.git_dir().to_path_buf();
    let git = ctx.handle.git_runner().clone();
    let adapter = ctx.adapter();
    let project_ctx = ctx.project.clone();

    ctx.handle
        .run_background(BackgroundOperation::DiffPreview, move |cancel| async move {
            let journal = require_matching_journal(&git_dir, &tx_id, "tx.diff.inline")?;
            let diff_tool = adapter.resolve_diff_merge_tool(&project_ctx, Path::new(&norm_path));

            if diff_tool.kind == DiffMergeToolKind::UnrealAsset {
                return Ok(FileDiffResponse {
                    path: norm_path,
                    scope: FileDiffScope::Head,
                    patch: String::new(),
                    is_binary: true,
                    is_untracked: false,
                    truncated: false,
                    diff_tool,
                });
            }

            if let Some(phase) = ConflictPhase::from_tx_state(journal.state) {
                let stages_map =
                    read_unmerged_stages(&git, &repo_path, Some(cancel.clone())).await?;
                if let Some(stages) = stages_map.get(&norm_path) {
                    let (local_oid, server_oid) = stages.local_and_server_oids(phase);
                    let (patch, is_binary, truncated) = diff_conflict_stage_blobs(
                        &git,
                        &repo_path,
                        &norm_path,
                        local_oid,
                        server_oid,
                        Some(cancel),
                    )
                    .await?;
                    return Ok(FileDiffResponse {
                        path: norm_path,
                        scope: FileDiffScope::Head,
                        patch,
                        is_binary,
                        is_untracked: false,
                        truncated,
                        diff_tool,
                    });
                }
            }

            let mut cmd = GitCommand::new("diff")
                .cwd(&repo_path)
                .literal_pathspecs()
                .args(["--no-ext-diff", "--no-textconv", "-U3"])
                .stage("tx.diff.inline")
                .cancel_token(cancel.clone());

            match journal.state {
                TransactionState::MergeConflicts
                | TransactionState::Preflight
                | TransactionState::SnapshotCreated
                | TransactionState::MergingRemote => {
                    let base = resolve_merge_base(
                        &git,
                        &repo_path,
                        &journal.original_head,
                        &journal.target_commit,
                        Some(cancel),
                    )
                    .await?
                    .unwrap_or_else(|| journal.original_head.clone());
                    cmd = cmd.args([base.as_str(), journal.target_commit.as_str()]);
                }
                _ => {
                    // Compares the exact pre-transaction snapshot (`worktreeCommit` when local
                    // edits existed, else `originalHead`) against the live working tree so the
                    // preview matches the categorized Phase 2 / READY_TO_REVIEW summary.
                    let pre_tx_ref = journal
                        .snapshots
                        .worktree_commit
                        .as_deref()
                        .unwrap_or(journal.original_head.as_str());
                    cmd = cmd.arg(pre_tx_ref);
                }
            }

            cmd = cmd.arg("--").arg(&norm_path);
            if let Some(old) = norm_old_path.as_deref() {
                cmd = cmd.arg(old);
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
                scope: FileDiffScope::Head,
                patch,
                is_binary,
                is_untracked: false,
                truncated,
                diff_tool,
            })
        })
        .await
}

/// Launches an external text diff tool or Unreal Engine asset diff (live `GitQuayEditorPlugin`
/// or `gitquay merge-proxy --mode diff`) using transaction-aware endpoints with full Git LFS
/// smudge materialization.
pub async fn launch_transaction_file_diff(
    ctx: &WorkflowContext,
    request: &LaunchTransactionFileDiffRequest,
) -> Result<LaunchFileDiffResult, AppError> {
    let tx_id = request.transaction_id.trim().to_string();
    if tx_id.is_empty() {
        return Err(AppError::invalid_input(
            "tx.diff.launch.tx_id",
            "Transaction ID must not be empty.",
        ));
    }
    let norm_path = validate_repo_relative_path(&request.path, "tx.diff.launch.path")?;
    let norm_old_path = request
        .old_path
        .as_deref()
        .map(|raw| validate_repo_relative_path(raw, "tx.diff.launch.old_path"))
        .transpose()?;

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
            let journal = require_matching_journal(&git_dir, &tx_id, "tx.diff.launch")?;
            let diff_tool = adapter.resolve_diff_merge_tool(&project_ctx, Path::new(&norm_path));
            let abs_local =
                ensure_path_within_repo(&repo_path, &norm_path, "tx.diff.launch.resolve_path")?;

            prune_stale_diff_temps(&git_dir);

            let (old_bytes, old_rev_label, new_file_path, new_rev_label) =
                resolve_transaction_diff_sides(
                    &git,
                    &repo_path,
                    &git_dir,
                    &journal,
                    &norm_path,
                    norm_old_path.as_deref(),
                    &abs_local,
                    Some(cancel),
                )
                .await?;

            match diff_tool.kind {
                DiffMergeToolKind::UnrealAsset => {
                    let Some(old_data) = old_bytes else {
                        return Err(AppError::invalid_input(
                            "tx.diff.launch.unreal_no_base",
                            format!(
                                "Cannot diff Unreal asset '{norm_path}' because the previous revision is absent."
                            ),
                        ));
                    };
                    let Some(new_path) = new_file_path else {
                        return Err(AppError::invalid_input(
                            "tx.diff.launch.unreal_deleted",
                            format!(
                                "Cannot diff Unreal asset '{norm_path}' because the target revision was deleted."
                            ),
                        ));
                    };

                    let old_file =
                        write_diff_temp_file(&git_dir, &norm_path, &old_rev_label, &old_data)?;

                    if let Some(unreal) = adapter_registry.unreal_adapter() {
                        if unreal.plugin_connection_status(&project_ctx).connected {
                            let params = DiffAssetsParams {
                                old_file_path: old_file.display().to_string(),
                                new_file_path: new_path.display().to_string(),
                                package_path: derive_ue_package_path(&norm_path),
                                old_revision: Some(old_rev_label.clone()),
                                new_revision: Some(new_rev_label.clone()),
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
                                    "tx.diff.launch.unreal_plugin",
                                    res.error.unwrap_or_else(|| {
                                        format!(
                                            "Connected Unreal Editor declined to open diff for '{norm_path}'."
                                        )
                                    }),
                                ));
                            }
                        }
                    }

                    let editor_exe = diff_tool.editor_exe.as_deref().ok_or_else(|| {
                        AppError::new(
                            ErrorCategory::Platform,
                            "tx.diff.launch.unreal_engine",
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
                            "tx.diff.launch.unreal_uproject",
                            "No .uproject file was resolved for this Unreal project.",
                        )
                    })?;

                    let proxy_exe = match merge_proxy_override {
                        Some(p) => p,
                        None => std::env::current_exe().map_err(|err| {
                            AppError::platform(
                                "tx.diff.launch.merge_proxy",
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
                        new_path.as_os_str().to_os_string(),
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
                            "tx.diff.launch.no_tool",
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
                        &old_rev_label,
                        old_bytes.as_deref().unwrap_or(&[]),
                    )?;
                    let new_file = match new_file_path {
                        Some(p) => p,
                        None => write_diff_temp_file(&git_dir, &norm_path, "DELETED", &[])?,
                    };
                    let (program, args) = build_external_diff_invocation(
                        diff_cmd,
                        &old_file,
                        &new_file,
                        "tx.diff.launch.external",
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

#[allow(clippy::too_many_arguments)]
async fn resolve_transaction_diff_sides(
    git: &GitRunner,
    repo_path: &Path,
    git_dir: &Path,
    journal: &TransactionJournal,
    norm_path: &str,
    norm_old_path: Option<&str>,
    abs_local: &Path,
    cancel: Option<CancellationToken>,
) -> Result<(Option<Vec<u8>>, String, Option<std::path::PathBuf>, String), AppError> {
    if let Some(phase) = ConflictPhase::from_tx_state(journal.state) {
        let stages_map = read_unmerged_stages(git, repo_path, cancel.clone()).await?;
        if let Some(stages) = stages_map.get(norm_path) {
            let (local_oid, server_oid) = stages.local_and_server_oids(phase);
            let old_bytes = match server_oid {
                Some(oid) => Some(
                    materialize_blob_filtered(
                        git,
                        repo_path,
                        norm_path,
                        "SERVER",
                        oid,
                        "tx.diff.launch.materialize",
                        cancel.clone(),
                    )
                    .await?,
                ),
                None => None,
            };
            let new_path = match local_oid {
                Some(oid) => {
                    let bytes = materialize_blob_filtered(
                        git,
                        repo_path,
                        norm_path,
                        "LOCAL",
                        oid,
                        "tx.diff.launch.materialize",
                        cancel,
                    )
                    .await?;
                    Some(write_diff_temp_file(git_dir, norm_path, "LOCAL", &bytes)?)
                }
                None => None,
            };
            return Ok((old_bytes, "SERVER".to_string(), new_path, "LOCAL".to_string()));
        }
    }

    let lookup_old = norm_old_path.unwrap_or(norm_path);
    match journal.state {
        TransactionState::MergeConflicts
        | TransactionState::Preflight
        | TransactionState::SnapshotCreated
        | TransactionState::MergingRemote => {
            let base = resolve_merge_base(
                git,
                repo_path,
                &journal.original_head,
                &journal.target_commit,
                cancel.clone(),
            )
            .await?
            .unwrap_or_else(|| journal.original_head.clone());

            let old_bytes = materialize_rev_path_filtered(
                git,
                repo_path,
                &base,
                lookup_old,
                "BASE",
                cancel.clone(),
            )
            .await?;
            let new_bytes = materialize_rev_path_filtered(
                git,
                repo_path,
                &journal.target_commit,
                norm_path,
                "SERVER",
                cancel,
            )
            .await?;
            let new_path = match new_bytes {
                Some(bytes) => Some(write_diff_temp_file(git_dir, norm_path, "SERVER", &bytes)?),
                None => None,
            };
            Ok((old_bytes, "BASE".to_string(), new_path, "SERVER".to_string()))
        }
        _ => {
            let pre_tx_ref = journal
                .snapshots
                .worktree_commit
                .as_deref()
                .unwrap_or(journal.original_head.as_str());
            let old_bytes = materialize_rev_path_filtered(
                git,
                repo_path,
                pre_tx_ref,
                lookup_old,
                "BEFORE_UPDATE",
                cancel,
            )
            .await?;
            let local_exists = match fs::symlink_metadata(abs_local) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(AppError::invalid_input(
                        "tx.diff.launch.symlink_unsupported",
                        format!("Cannot launch external diff for symlink '{norm_path}'."),
                    ));
                }
                Ok(meta) => meta.file_type().is_file(),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
                Err(err) => {
                    return Err(AppError::io(
                        "tx.diff.launch.resolve_path",
                        format!("Failed to inspect working-tree file '{norm_path}': {err}"),
                        Some(abs_local.display().to_string()),
                    ));
                }
            };
            let new_path = local_exists.then(|| abs_local.to_path_buf());
            Ok((
                old_bytes,
                "BEFORE_UPDATE".to_string(),
                new_path,
                "UPDATED".to_string(),
            ))
        }
    }
}

async fn materialize_rev_path_filtered(
    git: &GitRunner,
    repo_path: &Path,
    rev: &str,
    path: &str,
    stage_label: &str,
    cancel: Option<CancellationToken>,
) -> Result<Option<Vec<u8>>, AppError> {
    let spec = format!("{rev}:{path}");
    let oid = match git
        .run(
            GitCommand::new("rev-parse")
                .cwd(repo_path)
                .args(["--verify", "-q", &spec])
                .stage("tx.diff.launch.rev_parse")
                .maybe_cancel_token(cancel.clone()),
        )
        .await
    {
        Ok(out) => {
            let trimmed = out.stdout_str().trim().to_string();
            if trimmed.is_empty() {
                return Ok(None);
            }
            trimmed
        }
        Err(err) if err.category == ErrorCategory::GitCommandFailed => return Ok(None),
        Err(err) => return Err(err),
    };

    let bytes = materialize_blob_filtered(
        git,
        repo_path,
        path,
        stage_label,
        &oid,
        "tx.diff.launch.materialize",
        cancel,
    )
    .await?;
    Ok(Some(bytes))
}

/// Diffs unresolved conflict stage blobs in consistent **Server (`$REMOTE`) -> Local (`$LOCAL`)**
/// order matching both external text diff tools and Unreal Engine's `--remote <SERVER> --local <LOCAL>`
/// diff convention across Phase 1 and Phase 2.
async fn diff_conflict_stage_blobs(
    git: &GitRunner,
    repo_path: &Path,
    norm_path: &str,
    local_oid: Option<&str>,
    server_oid: Option<&str>,
    cancel: Option<CancellationToken>,
) -> Result<(String, bool, bool), AppError> {
    match (server_oid, local_oid) {
        (Some(server), Some(local)) => {
            let output = git
                .run(
                    GitCommand::new("diff")
                        .cwd(repo_path)
                        .args(["--no-ext-diff", "--no-textconv", "-U3", server, local])
                        .stage("tx.diff.inline.conflict")
                        .maybe_cancel_token(cancel),
                )
                .await?;
            let raw_patch = output.stdout_str();
            let is_binary = detect_binary_diff_patch(&raw_patch);
            if is_binary {
                Ok((String::new(), true, false))
            } else {
                let (patch, truncated) = truncate_utf8_bytes(&raw_patch, MAX_INLINE_DIFF_BYTES);
                Ok((patch, false, truncated))
            }
        }
        (Some(oid), None) | (None, Some(oid)) => {
            // Consistent with Server -> Local:
            // - server present, local absent -> deleted locally ('-' lines)
            // - server absent, local present -> present only locally ('+' lines)
            let deleted_locally = local_oid.is_none();
            let output = git
                .run(
                    GitCommand::new("cat-file")
                        .cwd(repo_path)
                        .args(["blob", oid])
                        .stage("tx.diff.inline.conflict_blob")
                        .maybe_cancel_token(cancel),
                )
                .await?;
            if output.stdout.iter().take(8192).any(|&b| b == 0) {
                return Ok((String::new(), true, false));
            }
            let text = String::from_utf8_lossy(&output.stdout);
            let lines: Vec<&str> = text.lines().collect();
            let mut patch = if deleted_locally {
                format!(
                    "diff --git a/{norm_path} b/{norm_path}\ndeleted locally\n--- a/{norm_path}\n+++ /dev/null\n@@ -1,{} +0,0 @@\n",
                    lines.len()
                )
            } else {
                format!(
                    "diff --git a/{norm_path} b/{norm_path}\ndeleted on server\n--- /dev/null\n+++ b/{norm_path}\n@@ -0,0 +1,{} @@\n",
                    lines.len()
                )
            };
            let prefix = if deleted_locally { '-' } else { '+' };
            for line in lines {
                patch.push(prefix);
                patch.push_str(line);
                patch.push('\n');
                if patch.len() > MAX_INLINE_DIFF_BYTES {
                    break;
                }
            }
            let (patch, truncated) = truncate_utf8_bytes(&patch, MAX_INLINE_DIFF_BYTES);
            Ok((patch, false, truncated))
        }
        (None, None) => Ok((String::new(), false, false)),
    }
}

async fn resolve_merge_base(
    git: &GitRunner,
    repo_path: &Path,
    rev_a: &str,
    rev_b: &str,
    cancel: Option<CancellationToken>,
) -> Result<Option<String>, AppError> {
    match git
        .run(
            GitCommand::new("merge-base")
                .cwd(repo_path)
                .args([rev_a, rev_b])
                .stage("tx.review.merge_base")
                .maybe_cancel_token(cancel),
        )
        .await
    {
        Ok(out) => {
            let trimmed = out.stdout_str().trim().to_string();
            Ok((!trimmed.is_empty()).then_some(trimmed))
        }
        // Exit code 1 means the two commits share no common ancestor (unrelated histories).
        Err(err) if err.technical.exit_code == Some(1) => Ok(None),
        Err(err) => Err(err),
    }
}

async fn diff_name_status_worktree(
    git: &GitRunner,
    repo_path: &Path,
    rev: &str,
    cancel: Option<CancellationToken>,
) -> Result<Vec<DiffEntry>, AppError> {
    let output = git
        .run(
            GitCommand::new("diff")
                .cwd(repo_path)
                .args(["--name-status", "-z", rev])
                .stage("tx.review.diff_worktree")
                .maybe_cancel_token(cancel),
        )
        .await?;
    parse_diff_name_status_z(&output.stdout)
}

/// Computes the categorized update summary (`Conflicts`, `AutoMerged`, `Updated`, `Added`,
/// `Deleted`, `Renamed`) for an active transaction on the read-only Background Lane.
async fn collect_transaction_review_items(
    git: &GitRunner,
    repo_path: &Path,
    journal: &TransactionJournal,
    conflicts: &[ConflictEntry],
    cancel: Option<CancellationToken>,
) -> Result<Vec<TransactionReviewItem>, AppError> {
    let mut items_by_path: BTreeMap<String, TransactionReviewItem> = BTreeMap::new();
    let conflict_paths: HashSet<&str> = conflicts.iter().map(|c| c.path.as_str()).collect();

    let merge_base = resolve_merge_base(
        git,
        repo_path,
        &journal.original_head,
        &journal.target_commit,
        cancel.clone(),
    )
    .await?;

    // Collect paths touched locally (either by unpushed local commits relative to merge-base
    // or by the snapshotted dirty working tree) so files touched on BOTH sides and cleanly
    // merged into a present modified file show as Auto-Merged.
    let mut local_touched: HashSet<String> = HashSet::new();
    if let Some(mb) = merge_base.as_deref() {
        if mb != journal.original_head {
            let local_commit_diffs = git
                .diff_name_status(repo_path, mb, &journal.original_head, cancel.clone())
                .await?;
            for entry in local_commit_diffs {
                local_touched.insert(entry.path);
            }
        }
    }
    if let Some(wt_commit) = journal.snapshots.worktree_commit.as_deref() {
        let wt_diffs = git
            .diff_name_status(repo_path, &journal.original_head, wt_commit, cancel.clone())
            .await?;
        for entry in wt_diffs {
            local_touched.insert(entry.path);
        }
    }

    // Choose accurate diff endpoints for the current transaction phase:
    // - Phase 1 (before merge commit): incoming server changes relative to merge-base so
    //   local-only unpushed files are NEVER misreported as server updates or Auto-Merged.
    // - Phase 2 / READY_TO_REVIEW / FINALIZING: actual resolved delta from the pre-transaction
    //   snapshot (`worktreeCommit` when dirty worktree edits existed, else `originalHead`) to
    //   the live working tree (which reflects BOTH Phase 1 merged commits and Phase 2
    //   resolutions, including modify/delete Keep Local vs Use Server!).
    let incoming = match journal.state {
        TransactionState::MergeConflicts
        | TransactionState::Preflight
        | TransactionState::SnapshotCreated
        | TransactionState::MergingRemote => {
            let base = merge_base.as_deref().unwrap_or(journal.original_head.as_str());
            git.diff_name_status(repo_path, base, &journal.target_commit, cancel)
                .await?
        }
        _ => {
            let pre_tx_ref = journal
                .snapshots
                .worktree_commit
                .as_deref()
                .unwrap_or(journal.original_head.as_str());
            diff_name_status_worktree(git, repo_path, pre_tx_ref, cancel).await?
        }
    };

    for entry in incoming {
        if conflict_paths.contains(entry.path.as_str()) {
            continue;
        }
        let resolution = journal.resolved_conflicts.get(&entry.path).copied();
        // Reserve `AutoMerged` strictly for files Git merged cleanly without user intervention.
        // Any path resolved manually by the user (Use Server, 3-Way Merge, Keep Local, Manual)
        // keeps its actual delta category (`Updated` / `Added` / `Deleted` / `Renamed`) and
        // surfaces its recorded `resolution` through `READY_TO_REVIEW`.
        let category = match entry.status {
            DiffStatus::Added => TransactionChangeCategory::Added,
            DiffStatus::Deleted => TransactionChangeCategory::Deleted,
            DiffStatus::Renamed => TransactionChangeCategory::Renamed,
            _ if resolution.is_none() && local_touched.contains(&entry.path) => {
                TransactionChangeCategory::AutoMerged
            }
            _ => TransactionChangeCategory::Updated,
        };
        let is_binary_asset = is_unreal_binary_asset(Path::new(&entry.path));
        let change_category = categorize_change_path(&entry.path, false);
        items_by_path.insert(
            entry.path.clone(),
            TransactionReviewItem {
                path: entry.path,
                old_path: entry.old_path,
                category,
                change_category,
                is_binary_asset,
                resolved: true,
                resolution,
                conflict: None,
            },
        );
    }

    for conflict in conflicts {
        let is_binary_asset = is_unreal_binary_asset(Path::new(&conflict.path));
        let change_category = categorize_change_path(&conflict.path, false);
        items_by_path.insert(
            conflict.path.clone(),
            TransactionReviewItem {
                path: conflict.path.clone(),
                old_path: None,
                category: TransactionChangeCategory::Conflicts,
                change_category,
                is_binary_asset,
                resolved: false,
                resolution: None,
                conflict: Some(conflict.clone()),
            },
        );
    }

    Ok(items_by_path.into_values().collect())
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use tempfile::TempDir;

    use super::*;
    use crate::adapter::{AdapterRegistry, ProjectContext};
    use crate::config::AppSettings;
    use crate::project::{FsWatcherConfig, ProjectActorConfig, ProjectManager, RemotePollConfig};
    use crate::workflows::{integrate_branch_into_current, IntegrateBranchIntoCurrentRequest};

    #[test]
    fn build_merge_tool_config_handles_text_and_unreal_assets() {
        // Text tool without explicit placeholders appends $BASE $LOCAL $REMOTE $MERGED.
        let text_tool = DiffMergeTool {
            kind: DiffMergeToolKind::Text,
            diff_command: None,
            merge_command: Some("kdiff3 --auto".to_string()),
            supports_live_editor_diff: false,
            editor_exe: None,
            project_file: None,
            warning: None,
        };
        let cfg = build_merge_tool_config(&text_tool, "Source/Main.cpp").expect("text cfg");
        assert!(!cfg.builtin_merge_proxy);
        assert_eq!(cfg.args, vec!["--auto", "$BASE", "$LOCAL", "$REMOTE", "$MERGED"]);

        // Text tool missing merge command returns structured OpenSettings recovery.
        let missing_text = DiffMergeTool {
            merge_command: None,
            ..text_tool
        };
        let err = build_merge_tool_config(&missing_text, "Source/Main.cpp").unwrap_err();
        assert_eq!(err.category, ErrorCategory::InvalidInput);
        assert!(err
            .recovery_actions
            .iter()
            .any(|a| matches!(a, RecoveryAction::OpenSettings { .. })));

        // Unreal asset routes through built-in merge-proxy with explicit flag mapping.
        let unreal_tool = DiffMergeTool {
            kind: DiffMergeToolKind::UnrealAsset,
            diff_command: Some("gitquay merge-proxy --mode diff".to_string()),
            merge_command: Some("gitquay merge-proxy --mode merge".to_string()),
            supports_live_editor_diff: true,
            editor_exe: Some("C:/UE5/UnrealEditor.exe".to_string()),
            project_file: Some("E:/Game/Game.uproject".to_string()),
            warning: None,
        };
        let ue_cfg = build_merge_tool_config(&unreal_tool, "Content/Hero.uasset").expect("ue cfg");
        assert!(ue_cfg.builtin_merge_proxy);
        assert!(ue_cfg.args.contains(&"$LOCAL".to_string()));
        assert!(ue_cfg.args.contains(&"$REMOTE".to_string()));
        assert!(ue_cfg.args.contains(&"$BASE".to_string()));
        assert!(ue_cfg.args.contains(&"$MERGED".to_string()));
    }

    #[tokio::test]
    async fn get_transaction_state_populates_categorized_review_items_and_merge_tool_guard() {
        let git = GitRunner::resolve_default(None)
            .await
            .expect("system git >= 2.30");
        let work_dir = TempDir::new().expect("temp repo");
        let repo = work_dir.path();

        let run = |sub: &str, args: &[&str]| {
            let git = git.clone();
            let repo = repo.to_path_buf();
            let sub = sub.to_string();
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            async move {
                git.run(GitCommand::new(&sub).cwd(&repo).args(args))
                    .await
                    .expect("git command should succeed")
            }
        };

        run("init", &["-b", "main"]).await;
        run("config", &["user.name", "Allex"]).await;
        run("config", &["user.email", "allex@gitquay.local"]).await;
        run("config", &["core.autocrlf", "false"]).await;

        fs::write(repo.join("conflict.txt"), "base line\n").unwrap();
        fs::write(repo.join("updated.txt"), "v1\n").unwrap();
        run("add", &["."]).await;
        run("commit", &["-m", "base"]).await;

        // Feature branch adds a new file, updates updated.txt, and modifies conflict.txt
        run("checkout", &["-b", "feature/incoming"]).await;
        fs::write(repo.join("conflict.txt"), "server version\n").unwrap();
        fs::write(repo.join("updated.txt"), "v2\n").unwrap();
        fs::write(repo.join("added.txt"), "brand new\n").unwrap();
        run("add", &["."]).await;
        run("commit", &["-m", "incoming changes"]).await;

        // Main branch modifies conflict.txt differently to trigger Phase 1 conflict
        run("checkout", &["main"]).await;
        fs::write(repo.join("conflict.txt"), "local version\n").unwrap();
        run("add", &["conflict.txt"]).await;
        run("commit", &["-m", "local divergence"]).await;

        let manager = ProjectManager::new();
        let handle = manager
            .open_project(ProjectActorConfig {
                project_id: "proj-tx-review".to_string(),
                repo_path: repo.to_path_buf(),
                git_dirs: None,
                git_runner: git.clone(),
                watcher: FsWatcherConfig {
                    enabled: false,
                    ..FsWatcherConfig::default()
                },
                poller: RemotePollConfig {
                    interval: std::time::Duration::ZERO,
                    ..RemotePollConfig::default()
                },
            })
            .await
            .expect("open handle");

        let mut project_ctx = ProjectContext::new(repo).with_settings(AppSettings::default());
        project_ctx.project_id = "proj-tx-review".to_string();
        let ctx = WorkflowContext::new(handle, project_ctx, Arc::new(AdapterRegistry::default()));

        let integrated = integrate_branch_into_current(
            &ctx,
            &IntegrateBranchIntoCurrentRequest {
                project_id: "proj-tx-review".to_string(),
                source_branch: "feature/incoming".to_string(),
                check_older_files: false,
                auto_finalize: false,
                allow_while_editor_running: true,
            },
        )
        .await
        .expect("integrate should pause on conflict");
        assert_eq!(integrated.step.journal.state, TransactionState::MergeConflicts);

        let status = get_transaction_state(&ctx)
            .await
            .expect("get_transaction_state should succeed");
        assert_eq!(status.conflicts.len(), 1);
        assert_eq!(status.conflicts[0].path, "conflict.txt");

        let find_cat = |path: &str| {
            status
                .review_items
                .iter()
                .find(|item| item.path == path)
                .map(|item| item.category)
        };
        assert_eq!(find_cat("conflict.txt"), Some(TransactionChangeCategory::Conflicts));
        assert_eq!(find_cat("added.txt"), Some(TransactionChangeCategory::Added));
        assert_eq!(find_cat("updated.txt"), Some(TransactionChangeCategory::Updated));

        // Launching 3-way merge without configured external merge tool fails with OpenSettings recovery.
        let merge_err = launch_transaction_merge_tool(
            &ctx,
            &LaunchMergeToolRequest {
                project_id: "proj-tx-review".to_string(),
                transaction_id: integrated.step.journal.id.clone(),
                path: "conflict.txt".to_string(),
            },
        )
        .await
        .expect_err("unconfigured merge tool should return structured error");
        assert_eq!(merge_err.category, ErrorCategory::InvalidInput);
        assert!(merge_err
            .recovery_actions
            .iter()
            .any(|a| matches!(a, RecoveryAction::OpenSettings { .. })));

        // Cancel & rollback cleanly restores pre-transaction state with zero stash usage.
        cancel_transaction_workflow(
            &ctx,
            &CancelTransactionRequest {
                project_id: "proj-tx-review".to_string(),
                transaction_id: Some(integrated.step.journal.id),
            },
        )
        .await
        .expect("rollback should succeed");

        assert!(!repo.join(".git").join("refs").join("stash").exists());
        assert!(!repo.join(".git").join("logs").join("refs").join("stash").exists());
    }

    #[tokio::test]
    async fn review_summary_excludes_local_only_and_keep_local_and_transaction_diff_inspects_committed_updates()
    {
        let git = GitRunner::resolve_default(None)
            .await
            .expect("system git >= 2.30");
        let work_dir = TempDir::new().expect("temp repo");
        let repo = work_dir.path();

        let run = |sub: &str, args: &[&str]| {
            let git = git.clone();
            let repo = repo.to_path_buf();
            let sub = sub.to_string();
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            async move {
                git.run(GitCommand::new(&sub).cwd(&repo).args(args))
                    .await
                    .expect("git command should succeed")
            }
        };

        run("init", &["-b", "main"]).await;
        run("config", &["user.name", "Allex"]).await;
        run("config", &["user.email", "allex@gitquay.local"]).await;
        run("config", &["core.autocrlf", "false"]).await;

        fs::write(repo.join("conflict.txt"), "base line\n").unwrap();
        fs::write(repo.join("updated.txt"), "v1\n").unwrap();
        fs::write(
            repo.join("auto_merged.txt"),
            "top-base\nline2\nline3\nline4\nline5\nbottom-base\n",
        )
        .unwrap();
        run("add", &["."]).await;
        run("commit", &["-m", "base"]).await;

        // Incoming branch edits conflict.txt, updated.txt, bottom of auto_merged.txt, and adds added.txt
        run("checkout", &["-b", "feature/server"]).await;
        fs::write(repo.join("conflict.txt"), "server version\n").unwrap();
        fs::write(repo.join("updated.txt"), "v2 from server\n").unwrap();
        fs::write(repo.join("added.txt"), "server added\n").unwrap();
        fs::write(
            repo.join("auto_merged.txt"),
            "top-base\nline2\nline3\nline4\nline5\nbottom-server\n",
        )
        .unwrap();
        run("add", &["."]).await;
        run("commit", &["-m", "server updates"]).await;

        // Main branch has a local-only added file, edits top of auto_merged.txt, and diverges on conflict.txt
        run("checkout", &["main"]).await;
        fs::write(repo.join("local_only.txt"), "added only locally\n").unwrap();
        fs::write(repo.join("conflict.txt"), "local version\n").unwrap();
        fs::write(
            repo.join("auto_merged.txt"),
            "top-local\nline2\nline3\nline4\nline5\nbottom-base\n",
        )
        .unwrap();
        run("add", &["."]).await;
        run("commit", &["-m", "local unpushed commit"]).await;

        let manager = ProjectManager::new();
        let handle = manager
            .open_project(ProjectActorConfig {
                project_id: "proj-tx-accurate".to_string(),
                repo_path: repo.to_path_buf(),
                git_dirs: None,
                git_runner: git.clone(),
                watcher: FsWatcherConfig {
                    enabled: false,
                    ..FsWatcherConfig::default()
                },
                poller: RemotePollConfig {
                    interval: std::time::Duration::ZERO,
                    ..RemotePollConfig::default()
                },
            })
            .await
            .expect("open handle");

        let mut project_ctx = ProjectContext::new(repo).with_settings(AppSettings::default());
        project_ctx.project_id = "proj-tx-accurate".to_string();
        let ctx = WorkflowContext::new(handle, project_ctx, Arc::new(AdapterRegistry::default()));

        let integrated = integrate_branch_into_current(
            &ctx,
            &IntegrateBranchIntoCurrentRequest {
                project_id: "proj-tx-accurate".to_string(),
                source_branch: "feature/server".to_string(),
                check_older_files: false,
                auto_finalize: false,
                allow_while_editor_running: true,
            },
        )
        .await
        .expect("integrate pauses on Phase 1 conflict");
        let tx_id = integrated.step.journal.id.clone();

        // Phase 1 review items: local_only.txt MUST NOT appear; auto_merged.txt MUST be AutoMerged.
        let p1 = get_transaction_state(&ctx).await.expect("phase 1 status");
        assert!(
            !p1.review_items.iter().any(|i| i.path == "local_only.txt"),
            "local-only unpushed file must not appear as server change or Auto-Merged: {:?}",
            p1.review_items
        );
        assert_eq!(
            p1.review_items
                .iter()
                .find(|i| i.path == "auto_merged.txt")
                .map(|i| i.category),
            Some(TransactionChangeCategory::AutoMerged)
        );

        // Resolve conflict.txt with KEEP_LOCAL and advance to READY_TO_REVIEW.
        resolve_transaction_conflict(
            &ctx,
            &ResolveTransactionConflictRequest {
                project_id: "proj-tx-accurate".to_string(),
                transaction_id: tx_id.clone(),
                paths: vec!["conflict.txt".to_string()],
                resolution: ConflictResolution::KeepLocal,
            },
        )
        .await
        .expect("resolve keep local");

        let next_step = continue_transaction(
            &ctx,
            &ContinueTransactionRequest {
                project_id: "proj-tx-accurate".to_string(),
                transaction_id: tx_id.clone(),
            },
        )
        .await
        .expect("continue to READY_TO_REVIEW");
        assert_eq!(next_step.journal.state, TransactionState::ReadyToReview);

        // At READY_TO_REVIEW, conflict.txt matches originalHead (user chose Keep Local), so it
        // must NOT appear as a modified incoming change, while updated.txt MUST remain inspectable!
        let review_status = get_transaction_state(&ctx)
            .await
            .expect("review status");
        assert!(
            !review_status.review_items.iter().any(|i| i.path == "conflict.txt"),
            "discarded server change from Keep Local must not appear in READY_TO_REVIEW summary"
        );
        assert!(
            !review_status.review_items.iter().any(|i| i.path == "local_only.txt"),
            "local-only file must not appear in READY_TO_REVIEW summary"
        );
        assert_eq!(
            review_status
                .review_items
                .iter()
                .find(|i| i.path == "updated.txt")
                .map(|i| i.category),
            Some(TransactionChangeCategory::Updated)
        );

        // Transaction-aware inline diff MUST show the committed incoming update (v1 -> v2) even
        // though HEAD already includes the merge commit!
        let diff = get_transaction_file_diff(
            &ctx,
            &TransactionFileDiffRequest {
                project_id: "proj-tx-accurate".to_string(),
                transaction_id: tx_id.clone(),
                path: "updated.txt".to_string(),
                old_path: None,
            },
        )
        .await
        .expect("transaction file diff should succeed");
        assert!(
            diff.patch.contains("-v1") && diff.patch.contains("+v2 from server"),
            "expected committed incoming edit in READY_TO_REVIEW diff, got:\n{}",
            diff.patch
        );

        cancel_transaction_workflow(
            &ctx,
            &CancelTransactionRequest {
                project_id: "proj-tx-accurate".to_string(),
                transaction_id: Some(tx_id),
            },
        )
        .await
        .expect("rollback");
        assert!(!repo.join(".git").join("refs").join("stash").exists());
    }

    #[tokio::test]
    async fn merge_tool_materializes_lfs_filtered_stages_and_rejects_unsmudged_pointers() {
        let git = GitRunner::resolve_default(None)
            .await
            .expect("system git >= 2.30");
        let work_dir = TempDir::new().expect("temp repo");
        let repo = work_dir.path();

        let run = |sub: &str, args: &[&str]| {
            let git = git.clone();
            let repo = repo.to_path_buf();
            let sub = sub.to_string();
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            async move {
                git.run(GitCommand::new(&sub).cwd(&repo).args(args))
                    .await
                    .expect("git command should succeed")
            }
        };

        run("init", &["-b", "main"]).await;
        run("config", &["user.name", "Allex"]).await;
        run("config", &["user.email", "allex@gitquay.local"]).await;
        run("config", &["core.autocrlf", "false"]).await;

        // Commit raw Git LFS v1 pointer text directly into blobs WITHOUT configuring a smudge
        // filter first, then trigger a conflict to verify unsmudged pointer rejection.
        let base_ptr = "version https://git-lfs.github.com/spec/v1\noid sha256:0000000000000000000000000000000000000000000000000000000000000001\nsize 128\n";
        let server_ptr = "version https://git-lfs.github.com/spec/v1\noid sha256:0000000000000000000000000000000000000000000000000000000000000002\nsize 256\n";
        let local_ptr = "version https://git-lfs.github.com/spec/v1\noid sha256:0000000000000000000000000000000000000000000000000000000000000003\nsize 512\n";

        fs::create_dir_all(repo.join("Content")).unwrap();
        fs::write(repo.join(".gitattributes"), "*.uasset filter=mocklfs\n").unwrap();
        fs::write(repo.join("Content/Hero.uasset"), base_ptr).unwrap();
        run("add", &["."]).await;
        run("commit", &["-m", "base lfs pointer"]).await;

        run("checkout", &["-b", "feature/server"]).await;
        fs::write(repo.join("Content/Hero.uasset"), server_ptr).unwrap();
        run("add", &["Content/Hero.uasset"]).await;
        run("commit", &["-m", "server lfs pointer"]).await;

        run("checkout", &["main"]).await;
        fs::write(repo.join("Content/Hero.uasset"), local_ptr).unwrap();
        run("add", &["Content/Hero.uasset"]).await;
        run("commit", &["-m", "local lfs pointer"]).await;

        let manager = ProjectManager::new();
        let handle = manager
            .open_project(ProjectActorConfig {
                project_id: "proj-lfs-merge".to_string(),
                repo_path: repo.to_path_buf(),
                git_dirs: None,
                git_runner: git.clone(),
                watcher: FsWatcherConfig {
                    enabled: false,
                    ..FsWatcherConfig::default()
                },
                poller: RemotePollConfig {
                    interval: std::time::Duration::ZERO,
                    ..RemotePollConfig::default()
                },
            })
            .await
            .expect("open handle");

        let mut project_ctx = ProjectContext::new(repo).with_settings(AppSettings::default());
        project_ctx.project_id = "proj-lfs-merge".to_string();
        let ctx = WorkflowContext::new(handle, project_ctx, Arc::new(AdapterRegistry::default()));

        let integrated = integrate_branch_into_current(
            &ctx,
            &IntegrateBranchIntoCurrentRequest {
                project_id: "proj-lfs-merge".to_string(),
                source_branch: "feature/server".to_string(),
                check_older_files: false,
                auto_finalize: false,
                allow_while_editor_running: true,
            },
        )
        .await
        .expect("integrate pauses on LFS conflict");
        let journal = integrated.step.journal;

        // 1. Without a smudge filter configured, invoke_merge_tool MUST reject unsmudged LFS pointers!
        let dummy_tool = MergeToolConfig {
            executable: "echo".to_string(),
            args: vec!["$BASE".to_string(), "$LOCAL".to_string(), "$REMOTE".to_string(), "$MERGED".to_string()],
            builtin_merge_proxy: false,
        };
        let ptr_err = invoke_merge_tool(
            &git,
            repo,
            &repo.join(".git"),
            &journal,
            "Content/Hero.uasset",
            &dummy_tool,
            None,
        )
        .await
        .expect_err("unsmudged LFS pointer must fail cleanly before invoking merge tool");
        assert_eq!(ptr_err.category, ErrorCategory::Platform);
        assert_eq!(ptr_err.stage, "tx.merge_tool.extract_blob.lfs_unavailable");

        // 2. Configure a deterministic mock smudge filter (turning pointer text into real payload)
        //    and verify all 3 extracted stages receive the smudged payload instead of pointer text!
        let (smudge_cmd, merge_exe, merge_args) = if cfg!(windows) {
            let merge_script = work_dir.path().join("verify_merge.cmd");
            // Verifies BASE, LOCAL, and REMOTE all contain SMUDGED_PAYLOAD and writes merged output.
            fs::write(
                &merge_script,
                "@echo off\r\nfindstr /C:\"SMUDGED_PAYLOAD\" \"%~1\" >nul || exit /b 11\r\nfindstr /C:\"SMUDGED_PAYLOAD\" \"%~2\" >nul || exit /b 12\r\nfindstr /C:\"SMUDGED_PAYLOAD\" \"%~3\" >nul || exit /b 13\r\necho MERGED_OK>\"%~4\"\r\nexit /b 0\r\n",
            )
            .unwrap();
            (
                "sed \"s/version https:\\/\\/git-lfs.github.com\\/spec\\/v1/SMUDGED_PAYLOAD/\"",
                merge_script.display().to_string(),
                vec![
                    "$BASE".to_string(),
                    "$LOCAL".to_string(),
                    "$REMOTE".to_string(),
                    "$MERGED".to_string(),
                ],
            )
        } else {
            let merge_script = work_dir.path().join("verify_merge.sh");
            fs::write(
                &merge_script,
                "#!/bin/sh\ngrep -q SMUDGED_PAYLOAD \"$1\" || exit 11\ngrep -q SMUDGED_PAYLOAD \"$2\" || exit 12\ngrep -q SMUDGED_PAYLOAD \"$3\" || exit 13\necho MERGED_OK > \"$4\"\n",
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&merge_script, fs::Permissions::from_mode(0o755)).unwrap();
            }
            (
                "sed 's|version https://git-lfs.github.com/spec/v1|SMUDGED_PAYLOAD|'",
                merge_script.display().to_string(),
                vec![
                    "$BASE".to_string(),
                    "$LOCAL".to_string(),
                    "$REMOTE".to_string(),
                    "$MERGED".to_string(),
                ],
            )
        };

        run("config", &["filter.mocklfs.smudge", smudge_cmd]).await;
        run("config", &["filter.mocklfs.clean", "cat"]).await;

        let verify_tool = MergeToolConfig {
            executable: merge_exe,
            args: merge_args,
            builtin_merge_proxy: false,
        };
        let merged = invoke_merge_tool(
            &git,
            repo,
            &repo.join(".git"),
            &journal,
            "Content/Hero.uasset",
            &verify_tool,
            None,
        )
        .await
        .expect("smudged LFS merge should succeed");
        assert!(merged.resolved, "expected resolved=true, got: {merged:?}");

        cancel_transaction_workflow(
            &ctx,
            &CancelTransactionRequest {
                project_id: "proj-lfs-merge".to_string(),
                transaction_id: Some(journal.id),
            },
        )
        .await
        .expect("rollback");
    }

    #[derive(Default)]
    struct RecordingTxLauncher {
        launches: std::sync::Mutex<Vec<(String, Vec<String>)>>,
    }

    impl RecordingTxLauncher {
        fn launches(&self) -> Vec<(String, Vec<String>)> {
            self.launches.lock().expect("lock launches").clone()
        }
    }

    impl crate::platform::shell::ShellLauncher for RecordingTxLauncher {
        fn open_folder(&self, _path: &Path) -> Result<(), AppError> {
            Ok(())
        }

        fn reveal_in_file_manager(&self, _path: &Path) -> Result<(), AppError> {
            Ok(())
        }

        fn open_file(&self, _path: &Path) -> Result<(), AppError> {
            Ok(())
        }

        fn open_terminal(&self, _dir: &Path) -> Result<(), AppError> {
            Ok(())
        }

        fn open_in_ide(
            &self,
            _path: &Path,
            _configured_editor: Option<&str>,
        ) -> Result<(), AppError> {
            Ok(())
        }

        fn launch_detached(
            &self,
            program: &Path,
            args: &[std::ffi::OsString],
            _cwd: Option<&Path>,
            _env: &std::collections::HashMap<String, String>,
        ) -> Result<u32, AppError> {
            self.launches.lock().expect("lock launches").push((
                program.to_string_lossy().to_string(),
                args.iter()
                    .map(|a| a.to_string_lossy().to_string())
                    .collect(),
            ));
            Ok(1)
        }
    }

    #[tokio::test]
    async fn phase2_modify_delete_conflict_review_summary_and_diff_match_resolutions() {
        let git = GitRunner::resolve_default(None)
            .await
            .expect("system git >= 2.30");
        let work_dir = TempDir::new().expect("temp repo");
        let repo = work_dir.path();

        let run = |sub: &str, args: &[&str]| {
            let git = git.clone();
            let repo = repo.to_path_buf();
            let sub = sub.to_string();
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            async move {
                git.run(GitCommand::new(&sub).cwd(&repo).args(args))
                    .await
                    .expect("git command should succeed")
            }
        };

        run("init", &["-b", "main"]).await;
        run("config", &["user.name", "Allex"]).await;
        run("config", &["user.email", "allex@gitquay.local"]).await;
        run("config", &["core.autocrlf", "false"]).await;

        fs::write(repo.join("edited.txt"), "base content\n").unwrap();
        fs::write(repo.join("server_only.txt"), "v1\n").unwrap();
        run("add", &["."]).await;
        run("commit", &["-m", "base"]).await;

        // Server deletes `edited.txt` and updates `server_only.txt`.
        run("checkout", &["-b", "feature/server"]).await;
        fs::remove_file(repo.join("edited.txt")).unwrap();
        fs::write(repo.join("server_only.txt"), "v2\n").unwrap();
        run("add", &["-A"]).await;
        run("commit", &["-m", "server deletes edited.txt"]).await;

        // Back on main: dirty uncommitted local edit to `edited.txt`.
        run("checkout", &["main"]).await;
        fs::write(repo.join("edited.txt"), "local dirty edit\n").unwrap();

        let manager = ProjectManager::new();
        let handle = manager
            .open_project(ProjectActorConfig {
                project_id: "proj-p2-moddel".to_string(),
                repo_path: repo.to_path_buf(),
                git_dirs: None,
                git_runner: git.clone(),
                watcher: FsWatcherConfig {
                    enabled: false,
                    ..FsWatcherConfig::default()
                },
                poller: RemotePollConfig {
                    interval: std::time::Duration::ZERO,
                    ..RemotePollConfig::default()
                },
            })
            .await
            .expect("open handle");

        let mut project_ctx = ProjectContext::new(repo).with_settings(AppSettings::default());
        project_ctx.project_id = "proj-p2-moddel".to_string();
        let ctx = WorkflowContext::new(handle, project_ctx, Arc::new(AdapterRegistry::default()));

        // --- Case A: Resolve Phase 2 modify/delete conflict with KEEP_LOCAL ---
        let step_a = integrate_branch_into_current(
            &ctx,
            &IntegrateBranchIntoCurrentRequest {
                project_id: "proj-p2-moddel".to_string(),
                source_branch: "feature/server".to_string(),
                check_older_files: false,
                auto_finalize: false,
                allow_while_editor_running: true,
            },
        )
        .await
        .expect("integrate pauses in Phase 2 LOCAL_CONFLICTS");
        assert_eq!(step_a.step.journal.state, TransactionState::LocalConflicts);
        let tx_a = step_a.step.journal.id.clone();

        resolve_transaction_conflict(
            &ctx,
            &ResolveTransactionConflictRequest {
                project_id: "proj-p2-moddel".to_string(),
                transaction_id: tx_a.clone(),
                paths: vec!["edited.txt".to_string()],
                resolution: ConflictResolution::KeepLocal,
            },
        )
        .await
        .expect("resolve keep local");

        let review_a_step = continue_transaction(
            &ctx,
            &ContinueTransactionRequest {
                project_id: "proj-p2-moddel".to_string(),
                transaction_id: tx_a.clone(),
            },
        )
        .await
        .expect("continue to READY_TO_REVIEW after KeepLocal");
        assert_eq!(review_a_step.journal.state, TransactionState::ReadyToReview);
        assert_eq!(
            fs::read_to_string(repo.join("edited.txt")).unwrap(),
            "local dirty edit\n",
            "KeepLocal must keep the locally edited file on disk"
        );

        let status_a = get_transaction_state(&ctx)
            .await
            .expect("review status after KeepLocal");
        assert!(
            !status_a.review_items.iter().any(|i| i.path == "edited.txt"),
            "KeepLocal restored the exact pre-tx file so edited.txt must NOT appear as AutoMerged or Deleted: {:?}",
            status_a.review_items
        );
        assert_eq!(
            status_a
                .review_items
                .iter()
                .find(|i| i.path == "server_only.txt")
                .map(|i| i.category),
            Some(TransactionChangeCategory::Updated)
        );

        cancel_transaction_workflow(
            &ctx,
            &CancelTransactionRequest {
                project_id: "proj-p2-moddel".to_string(),
                transaction_id: Some(tx_a),
            },
        )
        .await
        .expect("rollback case A");
        assert_eq!(
            fs::read_to_string(repo.join("edited.txt")).unwrap(),
            "local dirty edit\n"
        );

        // --- Case B: Resolve Phase 2 modify/delete conflict with USE_SERVER ---
        let step_b = integrate_branch_into_current(
            &ctx,
            &IntegrateBranchIntoCurrentRequest {
                project_id: "proj-p2-moddel".to_string(),
                source_branch: "feature/server".to_string(),
                check_older_files: false,
                auto_finalize: false,
                allow_while_editor_running: true,
            },
        )
        .await
        .expect("integrate pauses in Phase 2 LOCAL_CONFLICTS again");
        assert_eq!(step_b.step.journal.state, TransactionState::LocalConflicts);
        let tx_b = step_b.step.journal.id.clone();

        resolve_transaction_conflict(
            &ctx,
            &ResolveTransactionConflictRequest {
                project_id: "proj-p2-moddel".to_string(),
                transaction_id: tx_b.clone(),
                paths: vec!["edited.txt".to_string()],
                resolution: ConflictResolution::UseServer,
            },
        )
        .await
        .expect("resolve use server");

        let review_b_step = continue_transaction(
            &ctx,
            &ContinueTransactionRequest {
                project_id: "proj-p2-moddel".to_string(),
                transaction_id: tx_b.clone(),
            },
        )
        .await
        .expect("continue to READY_TO_REVIEW after UseServer");
        assert_eq!(review_b_step.journal.state, TransactionState::ReadyToReview);
        assert!(
            !repo.join("edited.txt").exists(),
            "UseServer must apply the server deletion"
        );

        let status_b = get_transaction_state(&ctx)
            .await
            .expect("review status after UseServer");
        assert_eq!(
            status_b
                .review_items
                .iter()
                .find(|i| i.path == "edited.txt")
                .map(|i| i.category),
            Some(TransactionChangeCategory::Deleted),
            "UseServer deletion must be categorized as Deleted (not AutoMerged): {:?}",
            status_b.review_items
        );

        let diff_b = get_transaction_file_diff(
            &ctx,
            &TransactionFileDiffRequest {
                project_id: "proj-p2-moddel".to_string(),
                transaction_id: tx_b.clone(),
                path: "edited.txt".to_string(),
                old_path: None,
            },
        )
        .await
        .expect("transaction diff for UseServer deletion");
        assert!(
            diff_b.patch.contains("-local dirty edit"),
            "READY_TO_REVIEW diff must reflect the pre-tx local file being deleted, got:\n{}",
            diff_b.patch
        );

        cancel_transaction_workflow(
            &ctx,
            &CancelTransactionRequest {
                project_id: "proj-p2-moddel".to_string(),
                transaction_id: Some(tx_b),
            },
        )
        .await
        .expect("rollback case B");
        assert!(!repo.join(".git").join("refs").join("stash").exists());
    }

    #[tokio::test]
    async fn conflict_inline_and_external_text_diff_use_consistent_server_to_local_order_in_both_phases()
    {
        let git = GitRunner::resolve_default(None)
            .await
            .expect("system git >= 2.30");
        let work_dir = TempDir::new().expect("temp repo");
        let repo = work_dir.path();

        let run = |sub: &str, args: &[&str]| {
            let git = git.clone();
            let repo = repo.to_path_buf();
            let sub = sub.to_string();
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            async move {
                git.run(GitCommand::new(&sub).cwd(&repo).args(args))
                    .await
                    .expect("git command should succeed")
            }
        };

        run("init", &["-b", "main"]).await;
        run("config", &["user.name", "Allex"]).await;
        run("config", &["user.email", "allex@gitquay.local"]).await;
        run("config", &["core.autocrlf", "false"]).await;

        fs::write(repo.join("shared.txt"), "base-line\n").unwrap();
        run("add", &["shared.txt"]).await;
        run("commit", &["-m", "base"]).await;
        let base_oid = run("rev-parse", &["HEAD"])
            .await
            .stdout_str()
            .trim()
            .to_string();

        // Server branch edits shared.txt
        run("checkout", &["-b", "feature/server"]).await;
        fs::write(repo.join("shared.txt"), "server-line\n").unwrap();
        run("add", &["shared.txt"]).await;
        run("commit", &["-m", "server edit"]).await;

        // Phase 1 setup: main commits a conflicting edit to shared.txt.
        run("checkout", &["main"]).await;
        fs::write(repo.join("shared.txt"), "local-p1-line\n").unwrap();
        run("add", &["shared.txt"]).await;
        run("commit", &["-m", "local p1 edit"]).await;

        let manager = ProjectManager::new();
        let handle = manager
            .open_project(ProjectActorConfig {
                project_id: "proj-diff-dir".to_string(),
                repo_path: repo.to_path_buf(),
                git_dirs: None,
                git_runner: git.clone(),
                watcher: FsWatcherConfig {
                    enabled: false,
                    ..FsWatcherConfig::default()
                },
                poller: RemotePollConfig {
                    interval: std::time::Duration::ZERO,
                    ..RemotePollConfig::default()
                },
            })
            .await
            .expect("open handle");

        let launcher = Arc::new(RecordingTxLauncher::default());
        let mut settings = AppSettings::default();
        settings.external_tools.diff_tool = Some("my-diff $REMOTE $LOCAL".to_string());
        let mut project_ctx = ProjectContext::new(repo).with_settings(settings);
        project_ctx.project_id = "proj-diff-dir".to_string();
        let ctx = WorkflowContext::new(handle, project_ctx, Arc::new(AdapterRegistry::default()))
            .with_shell_launcher(Arc::clone(&launcher) as Arc<dyn crate::platform::shell::ShellLauncher>);

        // --- Phase 1 (`MERGE_CONFLICTS`) ---
        let p1_step = integrate_branch_into_current(
            &ctx,
            &IntegrateBranchIntoCurrentRequest {
                project_id: "proj-diff-dir".to_string(),
                source_branch: "feature/server".to_string(),
                check_older_files: false,
                auto_finalize: false,
                allow_while_editor_running: true,
            },
        )
        .await
        .expect("pauses in Phase 1 MERGE_CONFLICTS");
        assert_eq!(p1_step.step.journal.state, TransactionState::MergeConflicts);
        let tx_p1 = p1_step.step.journal.id.clone();

        let inline_p1 = get_transaction_file_diff(
            &ctx,
            &TransactionFileDiffRequest {
                project_id: "proj-diff-dir".to_string(),
                transaction_id: tx_p1.clone(),
                path: "shared.txt".to_string(),
                old_path: None,
            },
        )
        .await
        .expect("inline diff in Phase 1");
        assert!(
            inline_p1.patch.contains("-server-line") && inline_p1.patch.contains("+local-p1-line"),
            "Phase 1 inline diff must go Server -> Local, got:\n{}",
            inline_p1.patch
        );

        launch_transaction_file_diff(
            &ctx,
            &LaunchTransactionFileDiffRequest {
                project_id: "proj-diff-dir".to_string(),
                transaction_id: tx_p1.clone(),
                path: "shared.txt".to_string(),
                old_path: None,
            },
        )
        .await
        .expect("external diff in Phase 1");
        let launches_p1 = launcher.launches();
        assert_eq!(launches_p1.len(), 1);
        assert_eq!(
            fs::read_to_string(&launches_p1[0].1[0]).unwrap(),
            "server-line\n",
            "Phase 1 external diff $REMOTE (old) must be Server"
        );
        assert_eq!(
            fs::read_to_string(&launches_p1[0].1[1]).unwrap(),
            "local-p1-line\n",
            "Phase 1 external diff $LOCAL (new) must be Local"
        );

        cancel_transaction_workflow(
            &ctx,
            &CancelTransactionRequest {
                project_id: "proj-diff-dir".to_string(),
                transaction_id: Some(tx_p1),
            },
        )
        .await
        .expect("rollback Phase 1");

        // --- Phase 2 (`LOCAL_CONFLICTS`) ---
        run("reset", &["--hard", &base_oid]).await;
        fs::write(repo.join("shared.txt"), "local-p2-dirty\n").unwrap();

        let p2_step = integrate_branch_into_current(
            &ctx,
            &IntegrateBranchIntoCurrentRequest {
                project_id: "proj-diff-dir".to_string(),
                source_branch: "feature/server".to_string(),
                check_older_files: false,
                auto_finalize: false,
                allow_while_editor_running: true,
            },
        )
        .await
        .expect("pauses in Phase 2 LOCAL_CONFLICTS");
        assert_eq!(p2_step.step.journal.state, TransactionState::LocalConflicts);
        let tx_p2 = p2_step.step.journal.id.clone();

        let inline_p2 = get_transaction_file_diff(
            &ctx,
            &TransactionFileDiffRequest {
                project_id: "proj-diff-dir".to_string(),
                transaction_id: tx_p2.clone(),
                path: "shared.txt".to_string(),
                old_path: None,
            },
        )
        .await
        .expect("inline diff in Phase 2");
        assert!(
            inline_p2.patch.contains("-server-line") && inline_p2.patch.contains("+local-p2-dirty"),
            "Phase 2 inline diff must go Server -> Local, got:\n{}",
            inline_p2.patch
        );

        launch_transaction_file_diff(
            &ctx,
            &LaunchTransactionFileDiffRequest {
                project_id: "proj-diff-dir".to_string(),
                transaction_id: tx_p2.clone(),
                path: "shared.txt".to_string(),
                old_path: None,
            },
        )
        .await
        .expect("external diff in Phase 2");
        let launches_p2 = launcher.launches();
        assert_eq!(launches_p2.len(), 2);
        assert_eq!(
            fs::read_to_string(&launches_p2[1].1[0]).unwrap(),
            "server-line\n",
            "Phase 2 external diff $REMOTE (old) must be Server"
        );
        assert_eq!(
            fs::read_to_string(&launches_p2[1].1[1]).unwrap(),
            "local-p2-dirty\n",
            "Phase 2 external diff $LOCAL (new) must be Local"
        );

        cancel_transaction_workflow(
            &ctx,
            &CancelTransactionRequest {
                project_id: "proj-diff-dir".to_string(),
                transaction_id: Some(tx_p2),
            },
        )
        .await
        .expect("rollback Phase 2");
    }

    #[tokio::test]
    async fn get_transaction_state_propagates_git_errors_instead_of_empty_review_items() {
        let git = GitRunner::resolve_default(None)
            .await
            .expect("system git >= 2.30");
        let work_dir = TempDir::new().expect("temp repo");
        let repo = work_dir.path();

        let run = |sub: &str, args: &[&str]| {
            let git = git.clone();
            let repo = repo.to_path_buf();
            let sub = sub.to_string();
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            async move {
                git.run(GitCommand::new(&sub).cwd(&repo).args(args))
                    .await
                    .expect("git command should succeed")
            }
        };

        run("init", &["-b", "main"]).await;
        run("config", &["user.name", "Allex"]).await;
        run("config", &["user.email", "allex@gitquay.local"]).await;
        run("config", &["core.autocrlf", "false"]).await;

        fs::write(repo.join("a.txt"), "v1\n").unwrap();
        run("add", &["a.txt"]).await;
        run("commit", &["-m", "base"]).await;

        run("checkout", &["-b", "feature/server"]).await;
        fs::write(repo.join("a.txt"), "v2\n").unwrap();
        run("add", &["a.txt"]).await;
        run("commit", &["-m", "update a"]).await;
        run("checkout", &["main"]).await;

        let manager = ProjectManager::new();
        let handle = manager
            .open_project(ProjectActorConfig {
                project_id: "proj-tx-err".to_string(),
                repo_path: repo.to_path_buf(),
                git_dirs: None,
                git_runner: git.clone(),
                watcher: FsWatcherConfig {
                    enabled: false,
                    ..FsWatcherConfig::default()
                },
                poller: RemotePollConfig {
                    interval: std::time::Duration::ZERO,
                    ..RemotePollConfig::default()
                },
            })
            .await
            .expect("open handle");

        let mut project_ctx = ProjectContext::new(repo).with_settings(AppSettings::default());
        project_ctx.project_id = "proj-tx-err".to_string();
        let ctx = WorkflowContext::new(handle, project_ctx, Arc::new(AdapterRegistry::default()));

        let integrated = integrate_branch_into_current(
            &ctx,
            &IntegrateBranchIntoCurrentRequest {
                project_id: "proj-tx-err".to_string(),
                source_branch: "feature/server".to_string(),
                check_older_files: false,
                auto_finalize: false,
                allow_while_editor_running: true,
            },
        )
        .await
        .expect("clean integrate pauses in READY_TO_REVIEW");
        assert_eq!(
            integrated.step.journal.state,
            TransactionState::ReadyToReview
        );

        // Corrupt `originalHead` in the persisted journal so `git diff` fails.
        let journal_path = repo.join(".git").join("gitquay").join("transaction.json");
        let mut raw: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&journal_path).unwrap()).unwrap();
        raw["originalHead"] =
            serde_json::Value::String("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string());
        fs::write(&journal_path, serde_json::to_string_pretty(&raw).unwrap()).unwrap();

        let err = get_transaction_state(&ctx)
            .await
            .expect_err("git diff failure must propagate instead of returning empty reviewItems");
        assert_eq!(err.stage, "tx.review.merge_base");
    }

    #[tokio::test]
    async fn phase2_modify_modify_conflict_preserves_use_server_resolution_and_reserves_auto_merged()
    {
        let git = GitRunner::resolve_default(None)
            .await
            .expect("system git >= 2.30");
        let work_dir = TempDir::new().expect("temp repo");
        let repo = work_dir.path();

        let run = |sub: &str, args: &[&str]| {
            let git = git.clone();
            let repo = repo.to_path_buf();
            let sub = sub.to_string();
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            async move {
                git.run(GitCommand::new(&sub).cwd(&repo).args(args))
                    .await
                    .expect("git command should succeed")
            }
        };

        run("init", &["-b", "main"]).await;
        run("config", &["user.name", "Allex"]).await;
        run("config", &["user.email", "allex@gitquay.local"]).await;
        run("config", &["core.autocrlf", "false"]).await;

        fs::write(repo.join("conflict.txt"), "base-conflict-line\n").unwrap();
        fs::write(
            repo.join("auto_merge.txt"),
            "top-base\nline2\nline3\nline4\nline5\nbottom-base\n",
        )
        .unwrap();
        fs::write(repo.join("server_only.txt"), "v1\n").unwrap();
        run("add", &["."]).await;
        run("commit", &["-m", "base"]).await;

        // Server edits conflict.txt, bottom of auto_merge.txt, and server_only.txt.
        run("checkout", &["-b", "feature/server"]).await;
        fs::write(repo.join("conflict.txt"), "server-conflict-line\n").unwrap();
        fs::write(
            repo.join("auto_merge.txt"),
            "top-base\nline2\nline3\nline4\nline5\nbottom-server\n",
        )
        .unwrap();
        fs::write(repo.join("server_only.txt"), "v2\n").unwrap();
        run("add", &["."]).await;
        run("commit", &["-m", "server edits"]).await;

        // Main has dirty uncommitted edits to conflict.txt (conflicting) and top of auto_merge.txt (clean).
        run("checkout", &["main"]).await;
        fs::write(repo.join("conflict.txt"), "local-dirty-conflict-line\n").unwrap();
        fs::write(
            repo.join("auto_merge.txt"),
            "top-local\nline2\nline3\nline4\nline5\nbottom-base\n",
        )
        .unwrap();

        let manager = ProjectManager::new();
        let handle = manager
            .open_project(ProjectActorConfig {
                project_id: "proj-p2-modmod".to_string(),
                repo_path: repo.to_path_buf(),
                git_dirs: None,
                git_runner: git.clone(),
                watcher: FsWatcherConfig {
                    enabled: false,
                    ..FsWatcherConfig::default()
                },
                poller: RemotePollConfig {
                    interval: std::time::Duration::ZERO,
                    ..RemotePollConfig::default()
                },
            })
            .await
            .expect("open handle");

        let mut project_ctx = ProjectContext::new(repo).with_settings(AppSettings::default());
        project_ctx.project_id = "proj-p2-modmod".to_string();
        let ctx = WorkflowContext::new(handle, project_ctx, Arc::new(AdapterRegistry::default()));

        let paused = integrate_branch_into_current(
            &ctx,
            &IntegrateBranchIntoCurrentRequest {
                project_id: "proj-p2-modmod".to_string(),
                source_branch: "feature/server".to_string(),
                check_older_files: false,
                auto_finalize: false,
                allow_while_editor_running: true,
            },
        )
        .await
        .expect("integrate pauses in Phase 2 LOCAL_CONFLICTS");
        assert_eq!(paused.step.journal.state, TransactionState::LocalConflicts);
        let tx_id = paused.step.journal.id.clone();

        // User chooses Use Server on conflict.txt and advances to READY_TO_REVIEW.
        resolve_transaction_conflict(
            &ctx,
            &ResolveTransactionConflictRequest {
                project_id: "proj-p2-modmod".to_string(),
                transaction_id: tx_id.clone(),
                paths: vec!["conflict.txt".to_string()],
                resolution: ConflictResolution::UseServer,
            },
        )
        .await
        .expect("resolve conflict with UseServer");

        let review_step = continue_transaction(
            &ctx,
            &ContinueTransactionRequest {
                project_id: "proj-p2-modmod".to_string(),
                transaction_id: tx_id.clone(),
            },
        )
        .await
        .expect("advance to READY_TO_REVIEW");
        assert_eq!(review_step.journal.state, TransactionState::ReadyToReview);
        assert_eq!(
            review_step.journal.resolved_conflicts.get("conflict.txt"),
            Some(&ResolvedConflictChoice::UseServer)
        );

        let status = get_transaction_state(&ctx)
            .await
            .expect("review status");

        // conflict.txt MUST NOT be labeled AutoMerged — it was manually resolved with UseServer!
        let conflict_item = status
            .review_items
            .iter()
            .find(|i| i.path == "conflict.txt")
            .expect("conflict.txt present in READY_TO_REVIEW summary");
        assert_eq!(
            conflict_item.category,
            TransactionChangeCategory::Updated,
            "UseServer resolution on Phase 2 modify/modify must NOT be labeled AutoMerged: {:?}",
            conflict_item
        );
        assert_eq!(
            conflict_item.resolution,
            Some(ResolvedConflictChoice::UseServer),
            "READY_TO_REVIEW must preserve UseServer resolution"
        );

        // auto_merge.txt WAS merged cleanly by Git without user intervention -> AutoMerged!
        let auto_item = status
            .review_items
            .iter()
            .find(|i| i.path == "auto_merge.txt")
            .expect("auto_merge.txt present in READY_TO_REVIEW summary");
        assert_eq!(auto_item.category, TransactionChangeCategory::AutoMerged);
        assert_eq!(auto_item.resolution, None);

        // server_only.txt was untouched locally -> Updated with resolution=None.
        let server_item = status
            .review_items
            .iter()
            .find(|i| i.path == "server_only.txt")
            .expect("server_only.txt present in READY_TO_REVIEW summary");
        assert_eq!(server_item.category, TransactionChangeCategory::Updated);
        assert_eq!(server_item.resolution, None);

        // Final diff for conflict.txt reflects the local edit being replaced by the server edit.
        let diff = get_transaction_file_diff(
            &ctx,
            &TransactionFileDiffRequest {
                project_id: "proj-p2-modmod".to_string(),
                transaction_id: tx_id.clone(),
                path: "conflict.txt".to_string(),
                old_path: None,
            },
        )
        .await
        .expect("transaction diff for conflict.txt");
        assert!(
            diff.patch.contains("-local-dirty-conflict-line")
                && diff.patch.contains("+server-conflict-line"),
            "expected local->server replacement diff, got:\n{}",
            diff.patch
        );

        cancel_transaction_workflow(
            &ctx,
            &CancelTransactionRequest {
                project_id: "proj-p2-modmod".to_string(),
                transaction_id: Some(tx_id),
            },
        )
        .await
        .expect("rollback");
        assert!(!repo.join(".git").join("refs").join("stash").exists());
    }
}
