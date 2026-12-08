//! Typed Tauri IPC commands exposed to the frontend via `tauri-specta`.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::State;

use crate::error::AppError;
use crate::tx::{FinalizedTransaction, TransactionJournal, TransactionStepResult};
use crate::workflows::{
    self, ApplyTransactionRequest, BranchDiffRequest, BranchDiffResponse, BranchFileDiffRequest,
    BranchFileDiffResponse, BranchNamePreview, BranchNamingRulesResponse, BranchTreeResponse,
    CancelTransactionRequest, CommitAndPushRequest, CommitAndPushResult, CommitPrefixSuggestion,
    CommitRequest, CommitResult, ContinueTransactionRequest, CreateBranchRequest,
    CreateBranchResult, DeleteLocalBranchRequest, DeleteLocalBranchResult, FileDiffRequest,
    FileDiffResponse, IntegrateBranchIntoCurrentRequest, IntegrateBranchIntoCurrentResult,
    IntegrateCurrentIntoBranchRequest, IntegrateCurrentIntoBranchResult,
    IntegratePreflightRequest, IntegratePreflightResult, LaunchBranchFileDiffRequest,
    LaunchFileDiffRequest, LaunchFileDiffResult, LocalChangesResponse, LocalIgnoreUpdateRequest,
    PreviewBranchNameRequest, PushUnpushedRequest, PushUnpushedResult,
    ResolveTransactionConflictRequest, RevertLocalChangesRequest, RevertLocalChangesResult,
    SwitchBranchPreflightRequest, SwitchBranchPreflightResult, SwitchBranchRequest,
    SwitchBranchResult, ToggleFavoriteBranchRequest, ToggleFavoriteBranchResult,
    TransactionStatusResponse,
};
use crate::DesktopServices;

/// Basic application and runtime environment metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub os: String,
    pub arch: String,
}

/// Returns application metadata (name, version, platform OS, and CPU architecture).
#[tauri::command]
#[specta::specta]
pub fn get_app_info() -> Result<AppInfo, AppError> {
    Ok(AppInfo {
        name: "GitQuay".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
    })
}

/// Lists categorized working-tree changes (`Content`, `Source`, `Other`, `LocalIgnore`),
/// branch metadata, local ignore paths, and suggested commit message prefix.
#[tauri::command]
#[specta::specta]
pub async fn list_local_changes(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<LocalChangesResponse, AppError> {
    let ctx = services.resolve_workflow_context(&project_id).await?;
    workflows::list_local_changes(&ctx).await
}

/// Retrieves an inline unified text diff preview for a single working-tree file along with
/// adapter-resolved external/engine diff tool metadata.
#[tauri::command]
#[specta::specta]
pub async fn get_file_diff(
    request: FileDiffRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<FileDiffResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::get_file_diff(&ctx, &request).await
}

/// Launches an external or engine-native diff tool for a repository file via `EngineAdapter`.
#[tauri::command]
#[specta::specta]
pub async fn launch_file_diff(
    request: LaunchFileDiffRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<LaunchFileDiffResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::launch_file_diff(&ctx, &request).await
}

/// Lists repository-relative paths currently stored in `.git/gitquay/ignore`.
#[tauri::command]
#[specta::specta]
pub async fn list_local_ignore(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<Vec<String>, AppError> {
    let ctx = services.resolve_workflow_context(&project_id).await?;
    workflows::list_local_ignore(&ctx).await
}

/// Adds repository-relative paths to `.git/gitquay/ignore` without modifying `.gitignore`.
#[tauri::command]
#[specta::specta]
pub async fn add_local_ignore(
    request: LocalIgnoreUpdateRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<Vec<String>, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::add_local_ignore(&ctx, &request).await
}

/// Removes repository-relative paths from `.git/gitquay/ignore` without modifying `.gitignore`.
#[tauri::command]
#[specta::specta]
pub async fn remove_local_ignore(
    request: LocalIgnoreUpdateRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<Vec<String>, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::remove_local_ignore(&ctx, &request).await
}

/// Suggests an optional commit message prefix derived from the current branch or explicit task key.
#[tauri::command]
#[specta::specta]
pub async fn suggest_commit_prefix(
    project_id: String,
    task_key: Option<String>,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CommitPrefixSuggestion, AppError> {
    let ctx = services.resolve_workflow_context(&project_id).await?;
    workflows::suggest_commit_prefix(&ctx, task_key).await
}

/// Stages only the selected paths via NUL-delimited stdin pathspecs and creates a local commit.
#[tauri::command]
#[specta::specta]
pub async fn commit_only(
    request: CommitRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CommitResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::commit_only(&ctx, &request).await
}

/// Commits the selected paths locally and pushes to the tracking/remote branch, surfacing a
/// structured `GIT_PUSH_REJECTED` error with `UpdateFromServer` recovery on non-FF rejection.
#[tauri::command]
#[specta::specta]
pub async fn commit_and_push(
    request: CommitAndPushRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CommitAndPushResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::commit_and_push(&ctx, &request).await
}

/// Pushes existing unpushed commits using `git push --porcelain`, surfacing explicit non-FF
/// rejections with `RecoveryAction::UpdateFromServer`.
#[tauri::command]
#[specta::specta]
pub async fn push_unpushed(
    request: PushUnpushedRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<PushUnpushedResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::push_unpushed(&ctx, &request).await
}

/// Batch reverts tracked files and deletes untracked files, guarded by explicit confirmation
/// and the project's `EngineAdapter::is_editor_running` check (never using `git stash`).
#[tauri::command]
#[specta::specta]
pub async fn revert_local_changes(
    request: RevertLocalChangesRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<RevertLocalChangesResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::revert_local_changes(&ctx, &request).await
}

/// Returns the repository's `branchNaming` rules (`gitquay.json` with `dgs.json` fallback),
/// available templates, and resolved default `{user}` handle.
#[tauri::command]
#[specta::specta]
pub async fn get_branch_naming_rules(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<BranchNamingRulesResponse, AppError> {
    let ctx = services.resolve_workflow_context(&project_id).await?;
    workflows::get_branch_naming_rules(&ctx).await
}

/// Renders and validates a candidate branch name against `branchNaming` templates,
/// `validationRegex` / `strict` rules, and Git ref format constraints for the Create Branch dialog.
#[tauri::command]
#[specta::specta]
pub async fn preview_branch_name(
    request: PreviewBranchNameRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<BranchNamePreview, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::preview_branch_name(&ctx, &request).await
}

/// Lists all repository branches via `git for-each-ref`, categorized into `Favorites`, `Local`,
/// and `Remotes`.
#[tauri::command]
#[specta::specta]
pub async fn list_branch_tree(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<BranchTreeResponse, AppError> {
    let ctx = services.resolve_workflow_context(&project_id).await?;
    workflows::list_branch_tree(&ctx).await
}

/// Pins, unpins, or toggles a favorite branch in per-repo `.git/gitquay/state.json`.
#[tauri::command]
#[specta::specta]
pub async fn toggle_favorite_branch(
    request: ToggleFavoriteBranchRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<ToggleFavoriteBranchResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::toggle_favorite_branch(&ctx, &request).await
}

/// Creates a local branch (enforcing `branchNaming` rules and Git ref format), optionally
/// switches to it, and optionally pushes it with `--set-upstream`.
#[tauri::command]
#[specta::specta]
pub async fn create_branch(
    request: CreateBranchRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CreateBranchResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::create_branch(&ctx, &request).await
}

/// Deletes a local branch (`-d` safe or `-D` force), refusing to delete the current branch.
#[tauri::command]
#[specta::specta]
pub async fn delete_local_branch(
    request: DeleteLocalBranchRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<DeleteLocalBranchResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::delete_local_branch(&ctx, &request).await
}

/// Runs non-mutating Switch Branch pre-flight checks (editor guard, lock/tx state, and
/// potential conflicts with uncommitted local changes).
#[tauri::command]
#[specta::specta]
pub async fn preflight_switch_branch(
    request: SwitchBranchPreflightRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<SwitchBranchPreflightResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::preflight_switch_branch(&ctx, &request).await
}

/// Switches to a local or remote tracking branch using the Zero-Stash Transaction Engine
/// (never invoking `git stash`).
#[tauri::command]
#[specta::specta]
pub async fn switch_branch(
    request: SwitchBranchRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<SwitchBranchResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::switch_branch(&ctx, &request).await
}

/// Computes the file-level diff between two branches via `git diff --name-status -z`.
#[tauri::command]
#[specta::specta]
pub async fn diff_with_branch(
    request: BranchDiffRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<BranchDiffResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::diff_with_branch(&ctx, &request).await
}

/// Retrieves an inline unified text diff preview for one file between two branches.
#[tauri::command]
#[specta::specta]
pub async fn get_branch_file_diff(
    request: BranchFileDiffRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<BranchFileDiffResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::get_branch_file_diff(&ctx, &request).await
}

/// Launches an external or engine-native diff tool for one file between two branches.
#[tauri::command]
#[specta::specta]
pub async fn launch_branch_file_diff(
    request: LaunchBranchFileDiffRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<LaunchFileDiffResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::launch_branch_file_diff(&ctx, &request).await
}

/// Runs non-mutating Integrate pre-flight checks, including optional "older file" warnings.
#[tauri::command]
#[specta::specta]
pub async fn preflight_integrate_branch(
    request: IntegratePreflightRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<IntegratePreflightResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::preflight_integrate_branch(&ctx, &request).await
}

/// Integrates a source branch into the current branch using the Zero-Stash Transaction Engine
/// with optional "older file" warning detection (never invoking `git stash`).
#[tauri::command]
#[specta::specta]
pub async fn integrate_branch_into_current(
    request: IntegrateBranchIntoCurrentRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<IntegrateBranchIntoCurrentResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::integrate_branch_into_current(&ctx, &request).await
}

/// Integrates the current branch into a target remote branch via non-force push, guarded by
/// explicit confirmation and structured non-fast-forward rejection handling.
#[tauri::command]
#[specta::specta]
pub async fn integrate_current_into_branch(
    request: IntegrateCurrentIntoBranchRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<IntegrateCurrentIntoBranchResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::integrate_current_into_branch(&ctx, &request).await
}

/// Inspects active Zero-Stash transaction, unresolved conflicts, and recovery state.
#[tauri::command]
#[specta::specta]
pub async fn get_transaction_state(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TransactionStatusResponse, AppError> {
    let ctx = services.resolve_workflow_context(&project_id).await?;
    workflows::get_transaction_state(&ctx).await
}

/// Resolves one or more conflicted files in the active Zero-Stash transaction (Keep Local / Use
/// Server) on the Exclusive Mutation Lane.
#[tauri::command]
#[specta::specta]
pub async fn resolve_transaction_conflict(
    request: ResolveTransactionConflictRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TransactionStepResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::resolve_transaction_conflict(&ctx, &request).await
}

/// Advances a paused Zero-Stash transaction after all conflicts in the current phase are resolved,
/// executing on the Exclusive Mutation Lane.
#[tauri::command]
#[specta::specta]
pub async fn continue_transaction(
    request: ContinueTransactionRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TransactionStepResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::continue_transaction(&ctx, &request).await
}

/// Applies (finalizes) a Zero-Stash transaction in `READY_TO_REVIEW` on the Exclusive Mutation Lane.
#[tauri::command]
#[specta::specta]
pub async fn apply_transaction(
    request: ApplyTransactionRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<FinalizedTransaction, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::apply_transaction(&ctx, &request).await
}

/// Cancels and rolls back an active or interrupted Zero-Stash transaction to its exact
/// pre-operation state on the Exclusive Mutation Lane.
#[tauri::command]
#[specta::specta]
pub async fn cancel_transaction(
    request: CancelTransactionRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TransactionJournal, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::cancel_transaction_workflow(&ctx, &request).await
}

/// Resumes an interrupted Zero-Stash transaction (conflict resolution, review, or terminal cleanup)
/// on the Exclusive Mutation Lane.
#[tauri::command]
#[specta::specta]
pub async fn resume_transaction(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TransactionStepResult, AppError> {
    let ctx = services.resolve_workflow_context(&project_id).await?;
    workflows::resume_transaction_workflow(&ctx).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_app_info_returns_package_and_platform_metadata() {
        let info = get_app_info().expect("get_app_info should succeed");
        assert_eq!(info.name, "GitQuay");
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(info.os, std::env::consts::OS);
        assert_eq!(info.arch, std::env::consts::ARCH);
        assert!(!info.version.is_empty());
        assert!(!info.os.is_empty());
        assert!(!info.arch.is_empty());
    }
}
