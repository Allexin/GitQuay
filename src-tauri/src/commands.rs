//! Typed Tauri IPC commands exposed to the frontend via `tauri-specta`.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, State};
use tauri_specta::Event;

use crate::config::repo_state::ProjectPreferences;
use crate::config::{
    load_app_settings, load_projects_registry, load_repo_state,
    save_app_settings as persist_app_settings, save_repo_state,
    AppSettings, ProjectEntry, ProjectsRegistry, UpdateChannel,
};
use crate::error::AppError;
use crate::mcp::{McpUiRequestEvent, ResolveMcpUiRequest, ResolveMcpUiResult};
use crate::platform::window::focus_process_window;
use crate::shell::{
    self, AutostartStatus, ExitGuardStatus, RequestExitResult, UpdateCheckResult,
    UpdateInstallResult, UpdateProgressEvent, UpdateProgressSink,
};
use crate::tracker::{
    self, AddTaskCommentRequest, AddTaskCommentResult, ApproveTaskTrackerTrustRequest,
    FetchTasksResponse, GetTaskActionsRequest, GetTaskBranchNameRequest, GetTaskDetailsRequest,
    GetTaskTransitionsRequest, GetTaskUrlRequest, GetTrackerCommitPrefixRequest,
    RunTaskActionRequest, RunTaskActionResult, TaskActionsResponse, TaskBranchNameSuggestion,
    TaskDetailsResponse, TaskTransitionsResponse, TaskUrlResponse, TrackerCommitPrefixResponse,
    TransitionTaskRequest, TransitionTaskResult,
};
use crate::tx::{ExternalGitState, FinalizedTransaction, TransactionJournal, TransactionStepResult};
use crate::workflows::{
    self, ApplyTransactionRequest, BranchDiffRequest, BranchDiffResponse, BranchFileDiffRequest,
    BranchFileDiffResponse, BranchNamePreview, BranchNamingRulesResponse, BranchTreeResponse,
    CancelCloneResult, CancelOperationResult, CancelTransactionRequest, CloneProgressEvent,
    CloneProgressSink, CloneRepositoryRequest, CloneRepositoryResult, CodeReviewDiffResponse,
    CodeReviewFileDiffRequest, CodeReviewFileDiffResponse, CodeReviewRangeRequest,
    CommitAndPushRequest, CommitAndPushResult, CommitDetailsRequest, CommitDetailsResponse,
    CommitHistoryRequest, CommitHistoryResponse, CommitPrefixSuggestion, CommitRequest,
    CommitResult, ContinueTransactionRequest, CreateBranchRequest, CreateBranchResult,
    CustomScriptsResponse, DeleteLocalBranchRequest, DeleteLocalBranchResult,
    DetectProjectRootsRequest,
    DetectProjectRootsResponse, FileDiffRequest, FileDiffResponse, GenerateSshKeyRequest,
    GenerateSshKeyResult, IntegrateBranchIntoCurrentRequest, IntegrateBranchIntoCurrentResult,
    IntegrateCurrentIntoBranchRequest, IntegrateCurrentIntoBranchResult,
    IntegratePreflightRequest, IntegratePreflightResult, LaunchBranchFileDiffRequest,
    LaunchCodeReviewFileDiffRequest, LaunchFileDiffRequest, LaunchFileDiffResult,
    LaunchMergeToolRequest, LaunchMergeToolResponse, LaunchTransactionFileDiffRequest,
    LfsLockFilesRequest, LfsLockFilesResult, LfsLocksResponse, LfsUnlockFilesRequest,
    LfsUnlockFilesResult, ListLfsLocksRequest, ListRemoteBranchesRequest,
    ListRemoteBranchesResponse, LocalChangesResponse, LocalIgnoreUpdateRequest,
    MarkTransactionResolvedRequest, OperationProgressEvent, OperationProgressSink, ParsedGitUrl,
    PreviewBranchNameRequest, ProjectDashboardResponse, PullFromServerRequest,
    PullFromServerResult, PushUnpushedRequest, PushUnpushedResult, RepoIdentityResponse,
    RepoRemoteUrlResponse, ResetToCommitRequest, ResetToCommitResult,
    ResolveTransactionConflictRequest, RevealInExplorerRequest, RevertLocalChangesRequest,
    RevertLocalChangesResult, RunCustomScriptRequest, RunCustomScriptResult,
    SaveTaskTrackerSettingsRequest, SetupSshConfigRequest,
    SetupSshConfigResult, SshKeyDiscoveryResponse, SwitchBranchPreflightRequest,
    SwitchBranchPreflightResult, SwitchBranchRequest, SwitchBranchResult,
    TaskTrackerSettingsResponse, ToggleFavoriteBranchRequest, ToggleFavoriteBranchResult,
    TransactionFileDiffRequest, TransactionStatusResponse, UpdateRepoIdentityRequest,
    UpdateRepoRemoteUrlRequest, WorldPartitionAssetsResponse, WorldPartitionLabelsRequest,
    WorldPartitionLabelsResponse,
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

/// Loads persisted application settings (`<AppData>/GitQuay/settings.json`), synchronizing
/// `tray.autostart` with the real OS autostart state when available.
#[tauri::command]
#[specta::specta]
pub fn get_app_settings(
    app: AppHandle,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<AppSettings, AppError> {
    let mut settings = load_app_settings(services.config_paths.app_dir())?;
    if let Ok(os_autostart) = shell::query_autostart_enabled(&app) {
        settings.tray.autostart = os_autostart;
    }
    services.update_tray_settings(settings.tray.clone());
    Ok(settings)
}

/// Atomically persists application settings (`<AppData>/GitQuay/settings.json`), applying OS
/// autostart changes via `tauri-plugin-autostart` whenever `tray.autostart` changes.
#[tauri::command]
#[specta::specta]
pub fn save_app_settings(
    mut settings: AppSettings,
    app: AppHandle,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<AppSettings, AppError> {
    let previous_autostart = shell::query_autostart_enabled(&app)
        .ok()
        .unwrap_or_else(|| services.tray_settings_snapshot().autostart);

    if settings.tray.autostart != previous_autostart {
        let confirmed = shell::apply_autostart_enabled(&app, settings.tray.autostart)?;
        settings.tray.autostart = confirmed;
    }

    persist_app_settings(services.config_paths.app_dir(), &settings)?;
    services.update_tray_settings(settings.tray.clone());
    Ok(settings)
}

/// Lists all registered GitQuay projects from `<AppData>/GitQuay/projects.json`.
#[tauri::command]
#[specta::specta]
pub fn list_projects(
    services: State<'_, Arc<DesktopServices>>,
) -> Result<ProjectsRegistry, AppError> {
    load_projects_registry(services.config_paths.app_dir())
}

/// Opens a native cross-platform OS folder picker dialog, returning `Ok(None)` when cancelled.
#[tauri::command]
#[specta::specta]
pub async fn pick_directory(title: Option<String>) -> Result<Option<String>, AppError> {
    let mut dialog = rfd::AsyncFileDialog::new();
    if let Some(title_text) = title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        dialog = dialog.set_title(title_text);
    }
    let picked = dialog.pick_folder().await;
    Ok(picked.map(|handle| {
        crate::workflows::dashboard::strip_windows_extended_prefix(
            &handle.path().display().to_string(),
        )
    }))
}

/// Validates an existing local Git repository folder, resolves its canonical root, detects its
/// engine adapter (`UnrealAdapter` or `GenericGitAdapter`), deduplicates cleanly, persists
/// atomically to `projects.json`, opens the project actor, and returns the [`ProjectEntry`].
#[tauri::command]
#[specta::specta]
pub async fn add_existing_project(
    path: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<ProjectEntry, AppError> {
    services.add_existing_project(&path).await
}

/// Shuts down the active project actor (if open), removes only the project entry from
/// `projects.json` atomically without deleting or modifying any files on disk, and returns
/// the updated [`ProjectsRegistry`].
#[tauri::command]
#[specta::specta]
pub async fn remove_project(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<ProjectsRegistry, AppError> {
    services.remove_project(&project_id).await
}

/// Collects aggregated read-only Dashboard summary data for a registered project.
#[tauri::command]
#[specta::specta]
pub async fn get_project_dashboard(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<ProjectDashboardResponse, AppError> {
    let ctx = services.resolve_workflow_context(&project_id).await?;
    workflows::get_project_dashboard(&ctx, Some(services.plugin_service.as_ref())).await
}

/// Reads user preferences for a single repository.
#[tauri::command]
#[specta::specta]
pub async fn get_project_preferences(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<ProjectPreferences, AppError> {
    let handle = services.ensure_project_open(&project_id).await?;
    Ok(load_repo_state(handle.git_dir())?.preferences)
}

/// Saves user preferences for a single repository without modifying other repository state.
#[tauri::command]
#[specta::specta]
pub async fn save_project_preferences(
    project_id: String,
    mut preferences: ProjectPreferences,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<ProjectPreferences, AppError> {
    let handle = services.ensure_project_open(&project_id).await?;
    preferences.branch_user_handle = preferences
        .branch_user_handle
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    handle
        .with_repo_state_lock(|| async {
            let mut state = load_repo_state(handle.git_dir())?;
            if state.preferences != preferences {
                state.preferences = preferences.clone();
                save_repo_state(handle.git_dir(), &state)?;
            }
            Ok(preferences)
        })
        .await
}

/// Updates repo-local `user.email` (and optionally `user.name`) without touching `~/.gitconfig`.
#[tauri::command]
#[specta::specta]
pub async fn update_repo_identity(
    request: UpdateRepoIdentityRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<RepoIdentityResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::update_repo_identity(&ctx, &request).await
}

/// Updates a repository remote URL inside local `.git/config`.
#[tauri::command]
#[specta::specta]
pub async fn update_repo_remote_url(
    request: UpdateRepoRemoteUrlRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<RepoRemoteUrlResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::update_repo_remote_url(&ctx, &request).await
}

/// Executes an `EngineAdapter` toolbar quick action for a project.
#[tauri::command]
#[specta::specta]
pub async fn execute_adapter_action(
    project_id: String,
    action_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<(), AppError> {
    let ctx = services.resolve_workflow_context(&project_id).await?;
    workflows::execute_adapter_action(&ctx, &action_id).await
}

/// Executes a Zero-Stash transactional Pull ("Update from Server") with live streamed progress
/// and targeted per-operation cancellation support via [`cancel_operation`].
#[tauri::command]
#[specta::specta]
pub async fn pull_from_server(
    request: PullFromServerRequest,
    app: AppHandle,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<PullFromServerResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    let sink: OperationProgressSink = Arc::new(move |event: OperationProgressEvent| {
        let _ = event.emit(&app);
    });
    workflows::pull_from_server(
        &ctx,
        &request,
        Some(sink),
        Some(Arc::clone(&services.operation_registry)),
    )
    .await
}

/// Trusts a repository path by persisting it in GitQuay's app-local `trusted_repos.json`
/// and passing `-c safe.directory=<path>` per Git invocation (never mutating `~/.gitconfig`).
#[tauri::command]
#[specta::specta]
pub fn trust_repository(
    repo_path: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<Vec<String>, AppError> {
    workflows::add_trusted_directory(
        services.config_paths.app_dir(),
        &services.trusted_directories,
        &repo_path,
    )
}

/// Marks an interrupted Zero-Stash transaction as manually resolved after safety verification.
#[tauri::command]
#[specta::specta]
pub async fn mark_transaction_manually_resolved(
    request: MarkTransactionResolvedRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TransactionJournal, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::mark_transaction_manually_resolved_workflow(&ctx, &request).await
}

/// Aborts an external interrupted Git state (`MERGE_HEAD`, `REBASE_HEAD`, `CHERRY_PICK_HEAD`, etc.).
#[tauri::command]
#[specta::specta]
pub async fn abort_external_git_state(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<Option<ExternalGitState>, AppError> {
    let ctx = services.resolve_workflow_context(&project_id).await?;
    workflows::abort_external_git_state_workflow(&ctx).await
}

/// Attempts to focus the main OS window of a running engine editor process.
#[tauri::command]
#[specta::specta]
pub fn focus_editor_window(pid: Option<u32>) -> Result<bool, AppError> {
    match pid {
        Some(p) => focus_process_window(p),
        None => Ok(false),
    }
}

/// Cancels a single active cancellable operation by its `operation_id` (clone or pull fetch),
/// returning `cancelled: false` if the operation is no longer cancellable or already completed.
#[tauri::command]
#[specta::specta]
pub fn cancel_operation(
    operation_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CancelOperationResult, AppError> {
    let trimmed = operation_id.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_input(
            "operation.cancel.validate",
            "Operation ID must not be empty.",
        ));
    }

    let clone_res = workflows::cancel_clone(&services.clone_manager, trimmed);
    if clone_res.cancelled {
        return Ok(CancelOperationResult {
            operation_id: trimmed.to_string(),
            cancelled: true,
            reason: None,
        });
    }

    if services.operation_registry.cancel(trimmed) {
        return Ok(CancelOperationResult {
            operation_id: trimmed.to_string(),
            cancelled: true,
            reason: None,
        });
    }

    Ok(CancelOperationResult {
        operation_id: trimmed.to_string(),
        cancelled: false,
        reason: Some(
            "Operation is no longer in a cancellable phase or has already finished.".to_string(),
        ),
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
    list_local_changes_with_services(&project_id, &services).await
}

pub(crate) async fn list_local_changes_with_services(
    project_id: &str,
    services: &Arc<DesktopServices>,
) -> Result<LocalChangesResponse, AppError> {
    let ctx = services.resolve_workflow_context(project_id).await?;
    let mut response = workflows::list_local_changes(&ctx).await?;
    if let Some(branch) = response.branch.head.as_deref() {
        let matched_task = services.find_cached_task_for_branch(project_id, branch, None);
        if let Some(provider_prefix) = tracker::try_provider_commit_prefix(
            &ctx,
            &services.config_paths,
            services.secret_store.as_ref(),
            branch,
            None,
            matched_task.as_ref(),
        )
        .await
        {
            response.suggested_commit_prefix = Some(provider_prefix);
        }
    }
    Ok(response)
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

/// Reveals a repository-relative file (or its nearest existing ancestor directory), or an
/// allowlisted global/project scripts folder, in the OS file manager (Windows Explorer,
/// macOS Finder, Linux `xdg-open`).
#[tauri::command]
#[specta::specta]
pub async fn reveal_in_explorer(
    request: RevealInExplorerRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<(), AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::reveal_in_explorer_with_scripts_support(
        &ctx,
        services.config_paths.app_dir(),
        &request,
    )
    .await
}

/// Seeds default global scripts if needed and lists manifest-filtered global & project custom
/// scripts compatible with the project's adapter and current host OS.
#[tauri::command]
#[specta::specta]
pub async fn list_custom_scripts(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CustomScriptsResponse, AppError> {
    let ctx = services.resolve_workflow_context(&project_id).await?;
    workflows::list_custom_scripts(&ctx, services.config_paths.app_dir())
}

/// Executes a discovered custom script on the project's Exclusive Mutation Lane with
/// `requiresEditorClosed` enforcement, live `OperationProgressEvent` stdout/stderr streaming,
/// and targeted Stop cancellation via [`cancel_operation`].
#[tauri::command]
#[specta::specta]
pub async fn run_custom_script(
    request: RunCustomScriptRequest,
    app: AppHandle,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<RunCustomScriptResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    let sink: OperationProgressSink = Arc::new(move |event: OperationProgressEvent| {
        let _ = event.emit(&app);
    });
    workflows::run_custom_script(
        &ctx,
        services.config_paths.app_dir(),
        &request,
        Some(sink),
        Some(Arc::clone(&services.operation_registry)),
    )
    .await
}

/// Enumerates all World Partition external assets (`__ExternalActors__` / `__ExternalObjects__`)
/// in an Unreal Engine repository (including clean checkouts) on the Background Read-Only Lane.
#[tauri::command]
#[specta::specta]
pub async fn list_world_partition_assets(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<WorldPartitionAssetsResponse, AppError> {
    let ctx = services.resolve_workflow_context(&project_id).await?;
    workflows::list_world_partition_assets(&ctx).await
}

/// Queries batched World Partition actor labels (`__ExternalActors__` / `__ExternalObjects__`)
/// via a connected `GitQuayEditorPlugin` session on the Background Read-Only Lane.
#[tauri::command]
#[specta::specta]
pub async fn get_world_partition_labels(
    request: WorldPartitionLabelsRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<WorldPartitionLabelsResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::get_world_partition_labels(&ctx, &request).await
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
    let mut suggestion = workflows::suggest_commit_prefix(&ctx, task_key.clone()).await?;
    let branch_for_tracker = suggestion.branch.as_deref().unwrap_or("");
    if !branch_for_tracker.is_empty() || task_key.is_some() {
        let matched_task = services.find_cached_task_for_branch(
            &project_id,
            branch_for_tracker,
            task_key.as_deref(),
        );
        if let Some(provider_prefix) = tracker::try_provider_commit_prefix(
            &ctx,
            &services.config_paths,
            services.secret_store.as_ref(),
            branch_for_tracker,
            task_key.as_deref(),
            matched_task.as_ref(),
        )
        .await
        {
            suggestion.prefix = Some(provider_prefix);
        }
    }
    Ok(suggestion)
}

/// Stages only the selected paths via NUL-delimited stdin pathspecs and creates a local commit.
#[tauri::command]
#[specta::specta]
pub async fn commit_only(
    request: CommitRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CommitResult, AppError> {
    commit_only_with_services(request, &services).await
}

pub(crate) async fn commit_only_with_services(
    request: CommitRequest,
    services: &Arc<DesktopServices>,
) -> Result<CommitResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    let project_id = request.project_id.clone();
    let services_for_prefix = Arc::clone(services);
    let ctx_for_prefix = ctx.clone();

    workflows::commit_only_with_prefix_resolver(
        &ctx,
        &request,
        move |branch, task_key| async move {
            let branch_str = branch.as_deref().unwrap_or("");
            if branch_str.is_empty() && task_key.is_none() {
                return None;
            }
            let matched_task = services_for_prefix.find_cached_task_for_branch(
                &project_id,
                branch_str,
                task_key.as_deref(),
            );
            tracker::try_provider_commit_prefix(
                &ctx_for_prefix,
                &services_for_prefix.config_paths,
                services_for_prefix.secret_store.as_ref(),
                branch_str,
                task_key.as_deref(),
                matched_task.as_ref(),
            )
            .await
        },
    )
    .await
}

/// Commits the selected paths locally and pushes to the tracking/remote branch, surfacing a
/// structured `GIT_PUSH_REJECTED` error with `UpdateFromServer` recovery on non-FF rejection.
#[tauri::command]
#[specta::specta]
pub async fn commit_and_push(
    request: CommitAndPushRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CommitAndPushResult, AppError> {
    commit_and_push_with_services(request, &services).await
}

pub(crate) async fn commit_and_push_with_services(
    request: CommitAndPushRequest,
    services: &Arc<DesktopServices>,
) -> Result<CommitAndPushResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    let project_id = request.project_id.clone();
    let services_for_prefix = Arc::clone(services);
    let ctx_for_prefix = ctx.clone();

    workflows::commit_and_push_with_prefix_resolver(
        &ctx,
        &request,
        move |branch, task_key| async move {
            let branch_str = branch.as_deref().unwrap_or("");
            if branch_str.is_empty() && task_key.is_none() {
                return None;
            }
            let matched_task = services_for_prefix.find_cached_task_for_branch(
                &project_id,
                branch_str,
                task_key.as_deref(),
            );
            tracker::try_provider_commit_prefix(
                &ctx_for_prefix,
                &services_for_prefix.config_paths,
                services_for_prefix.secret_store.as_ref(),
                branch_str,
                task_key.as_deref(),
                matched_task.as_ref(),
            )
            .await
        },
    )
    .await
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

/// Launches a 3-Way Merge Tool (external text merge tool or built-in Unreal `merge-proxy`)
/// for a single conflicted file in the active Zero-Stash transaction on the Exclusive Mutation Lane.
#[tauri::command]
#[specta::specta]
pub async fn launch_transaction_merge_tool(
    request: LaunchMergeToolRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<LaunchMergeToolResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::launch_transaction_merge_tool(&ctx, &request).await
}

/// Retrieves a transaction-aware inline text diff preview for one file inside an active
/// Zero-Stash transaction (`MERGE_CONFLICTS`, `LOCAL_CONFLICTS`, or `READY_TO_REVIEW`).
#[tauri::command]
#[specta::specta]
pub async fn get_transaction_file_diff(
    request: TransactionFileDiffRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<FileDiffResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::get_transaction_file_diff(&ctx, &request).await
}

/// Launches an external or engine-native diff tool for one file inside an active Zero-Stash
/// transaction using transaction-aware, LFS-materialized endpoints.
#[tauri::command]
#[specta::specta]
pub async fn launch_transaction_file_diff(
    request: LaunchTransactionFileDiffRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<LaunchFileDiffResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::launch_transaction_file_diff(&ctx, &request).await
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

// ---------------------------------------------------------------------------
// Commit History, Code Review & Safe Reset to Commit
// ---------------------------------------------------------------------------

/// Lists paginated `--first-parent` commit history for `HEAD` or an explicit branch/revision.
#[tauri::command]
#[specta::specta]
pub async fn list_commit_history(
    request: CommitHistoryRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CommitHistoryResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::list_commit_history(&ctx, &request).await
}

/// Fetches full commit metadata, parent OIDs, and changed files list for a single commit.
#[tauri::command]
#[specta::specta]
pub async fn get_commit_details(
    request: CommitDetailsRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CommitDetailsResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::get_commit_details(&ctx, &request).await
}

/// Computes the aggregated changed files list across a single commit or contiguous
/// `--first-parent` commit range for Code Review.
#[tauri::command]
#[specta::specta]
pub async fn get_code_review_diff(
    request: CodeReviewRangeRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CodeReviewDiffResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::get_code_review_diff(&ctx, &request).await
}

/// Retrieves an inline unified text/code diff preview for one file across a Code Review range.
#[tauri::command]
#[specta::specta]
pub async fn get_code_review_file_diff(
    request: CodeReviewFileDiffRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CodeReviewFileDiffResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::get_code_review_file_diff(&ctx, &request).await
}

/// Launches an external text diff tool or engine-native asset diff (live `GitQuayEditorPlugin`
/// or `gitquay merge-proxy`) for one file across a Code Review range.
#[tauri::command]
#[specta::specta]
pub async fn launch_code_review_file_diff(
    request: LaunchCodeReviewFileDiffRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<LaunchFileDiffResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::launch_code_review_file_diff(&ctx, &request).await
}

/// Safely resets the current branch HEAD and staging index (`git reset --mixed <commit>`),
/// preserving all working-tree files, guarded by confirmation and editor-running checks.
#[tauri::command]
#[specta::specta]
pub async fn reset_to_commit(
    request: ResetToCommitRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<ResetToCommitResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::reset_to_commit(&ctx, &request).await
}

// ---------------------------------------------------------------------------
// Clone Project Wizard
// ---------------------------------------------------------------------------

/// Parses and classifies a Git clone URL (SSH, HTTPS, Git, file, or clipboard `git clone` snippet),
/// extracting host, repo name, provider classification, and SSH settings deep link.
#[tauri::command]
#[specta::specta]
pub fn parse_clone_url(url: String) -> Result<ParsedGitUrl, AppError> {
    workflows::parse_clone_url(&url)
}

/// Discovers SSH keys under `~/.ssh` (`id_*` and `.pub` keypairs) and checks whether an optional
/// target host is already configured in `~/.ssh/config`.
#[tauri::command]
#[specta::specta]
pub fn list_ssh_keys(host: Option<String>) -> Result<SshKeyDiscoveryResponse, AppError> {
    workflows::list_ssh_keys(host.as_deref())
}

/// Generates a new `ed25519` SSH keypair via `ssh-keygen`, optionally configures `~/.ssh/config`
/// for a target host, and returns the public key text for copying.
#[tauri::command]
#[specta::specta]
pub async fn generate_ssh_key(
    request: GenerateSshKeyRequest,
) -> Result<GenerateSshKeyResult, AppError> {
    workflows::generate_ssh_key(&request).await
}

/// Non-destructively creates or updates a `Host` block in `~/.ssh/config`, preserving all
/// existing entries and comments.
#[tauri::command]
#[specta::specta]
pub fn setup_ssh_config_host(
    request: SetupSshConfigRequest,
) -> Result<SetupSshConfigResult, AppError> {
    workflows::setup_ssh_config_host(&request)
}

/// Lists remote branches for a Git repository URL via `git ls-remote --symref`.
#[tauri::command]
#[specta::specta]
pub async fn list_remote_branches(
    request: ListRemoteBranchesRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<ListRemoteBranchesResponse, AppError> {
    let git = services.resolve_git_runner().await?;
    workflows::list_remote_branches(&git, &request, None).await
}

/// Detects candidate project roots on a remote branch via shallow blobless `git ls-tree`
/// combined with all registered `EngineAdapter`s (e.g. `.uproject` for Unreal, repo root for Generic).
#[tauri::command]
#[specta::specta]
pub async fn detect_clone_project_roots(
    request: DetectProjectRootsRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<DetectProjectRootsResponse, AppError> {
    let git = services.resolve_git_runner().await?;
    workflows::detect_clone_project_roots(&git, &services.adapter_registry, &request, None).await
}

/// Clones a Git repository with real-time `CloneProgressEvent` streaming, cancellation support
/// (`cancel_clone`), repo-local identity configuration, and optional project registration.
#[tauri::command]
#[specta::specta]
pub async fn clone_repository(
    request: CloneRepositoryRequest,
    app: AppHandle,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CloneRepositoryResult, AppError> {
    let sink: CloneProgressSink = Arc::new(move |event: CloneProgressEvent| {
        let _ = event.emit(&app);
    });

    services
        .inner()
        .clone_repository_with_registration(&request, Some(sink))
        .await
}

/// Cancels an active clone operation by `clone_id`, cleanly terminating its Git process tree.
#[tauri::command]
#[specta::specta]
pub fn cancel_clone(
    clone_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<CancelCloneResult, AppError> {
    Ok(workflows::cancel_clone(&services.clone_manager, &clone_id))
}

// ---------------------------------------------------------------------------
// Standard Git LFS Locks
// ---------------------------------------------------------------------------

/// Lists active Git LFS locks via standard `git lfs locks --json` (with optional `--verify`,
/// `--local`, `--cached`, `--remote`).
#[tauri::command]
#[specta::specta]
pub async fn list_lfs_locks(
    request: ListLfsLocksRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<LfsLocksResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::list_lfs_locks(&ctx, &request).await
}

/// Locks selected repository files via standard `git lfs lock --json`.
#[tauri::command]
#[specta::specta]
pub async fn lock_lfs_files(
    request: LfsLockFilesRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<LfsLockFilesResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::lock_lfs_files(&ctx, &request).await
}

/// Unlocks selected repository files or lock IDs via standard `git lfs unlock` (with optional `--force`).
#[tauri::command]
#[specta::specta]
pub async fn unlock_lfs_files(
    request: LfsUnlockFilesRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<LfsUnlockFilesResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::unlock_lfs_files(&ctx, &request).await
}

// ---------------------------------------------------------------------------
// Per-Repository Task Tracker Settings (repo-local state + OS Keyring)
// ---------------------------------------------------------------------------

/// Loads the repository's Task Tracker provider configuration (`gitquay.json` / `dgs.json`),
/// non-secret user settings (`.git/gitquay/state.json`), OS Keyring secret presence flags, and
/// provider/destination trust approval status.
#[tauri::command]
#[specta::specta]
pub async fn get_task_tracker_settings(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TaskTrackerSettingsResponse, AppError> {
    let ctx = services.resolve_workflow_context(&project_id).await?;
    workflows::get_task_tracker_settings_with_app_dir(
        &ctx,
        Arc::clone(&services.secret_store),
        Some(services.config_paths.app_dir()),
    )
    .await
}

/// Persists non-secret per-repository Task Tracker user settings & proxy config in
/// `.git/gitquay/state.json`, binds trust approval to the current provider script & destination,
/// and stores secret fields & proxy passwords strictly in the OS Keyring.
#[tauri::command]
#[specta::specta]
pub async fn save_task_tracker_settings(
    request: SaveTaskTrackerSettingsRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TaskTrackerSettingsResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    workflows::save_task_tracker_settings_with_app_dir(
        &ctx,
        &request,
        Arc::clone(&services.secret_store),
        Some(services.config_paths.app_dir()),
    )
    .await
}

/// Explicitly approves the repository's user-reviewed task tracker provider script (source +
/// SHA-256) and configured destination origin(s) so saved Keyring secrets or repo-local scripts
/// may run. Rejects stale approvals if disk state changed since Settings loaded.
#[tauri::command]
#[specta::specta]
pub async fn approve_task_tracker_trust(
    request: ApproveTaskTrackerTrustRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TaskTrackerSettingsResponse, AppError> {
    approve_task_tracker_trust_with_services(&request, &services).await
}

pub(crate) async fn approve_task_tracker_trust_with_services(
    request: &ApproveTaskTrackerTrustRequest,
    services: &Arc<DesktopServices>,
) -> Result<TaskTrackerSettingsResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    tracker::approve_task_tracker_trust(
        &ctx,
        &services.config_paths,
        Arc::clone(&services.secret_store),
        request,
    )
    .await
}

// ---------------------------------------------------------------------------
// Extensible Task Tracker Provider Host (QuickJS v2 + v1 ScriptHelper shim)
// ---------------------------------------------------------------------------

/// Fetches assigned tasks and detected capabilities from the repository's configured Task Tracker.
#[tauri::command]
#[specta::specta]
pub async fn fetch_tracker_tasks(
    project_id: String,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<FetchTasksResponse, AppError> {
    fetch_tracker_tasks_with_services(&project_id, &services).await
}

pub(crate) async fn fetch_tracker_tasks_with_services(
    project_id: &str,
    services: &Arc<DesktopServices>,
) -> Result<FetchTasksResponse, AppError> {
    let ctx = services.resolve_workflow_context(project_id).await?;
    let res = tracker::fetch_tracker_tasks(
        &ctx,
        &services.config_paths,
        Arc::clone(&services.secret_store),
    )
    .await?;
    services.update_cached_tasks(project_id, res.tasks.clone());
    Ok(res)
}

/// Resolves the external task URL for a Git branch via `getTaskUrlForBranch`.
#[tauri::command]
#[specta::specta]
pub async fn get_tracker_task_url(
    request: GetTaskUrlRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TaskUrlResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    tracker::get_tracker_task_url(
        &ctx,
        &services.config_paths,
        Arc::clone(&services.secret_store),
        &request,
    )
    .await
}

/// Loads full inline task card details via optional `getTaskDetails`.
#[tauri::command]
#[specta::specta]
pub async fn get_tracker_task_details(
    request: GetTaskDetailsRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TaskDetailsResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    tracker::get_tracker_task_details(
        &ctx,
        &services.config_paths,
        Arc::clone(&services.secret_store),
        &request,
    )
    .await
}

/// Loads available workflow transitions and dynamic field descriptors via optional `getTransitions`.
#[tauri::command]
#[specta::specta]
pub async fn get_tracker_transitions(
    request: GetTaskTransitionsRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TaskTransitionsResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    tracker::get_tracker_transitions(
        &ctx,
        &services.config_paths,
        Arc::clone(&services.secret_store),
        &request,
    )
    .await
}

/// Executes a task workflow status transition via optional `transitionTask`.
#[tauri::command]
#[specta::specta]
pub async fn transition_tracker_task(
    request: TransitionTaskRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TransitionTaskResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    tracker::transition_tracker_task(
        &ctx,
        &services.config_paths,
        Arc::clone(&services.secret_store),
        &request,
    )
    .await
}

/// Posts a comment to a tracker task via optional `addComment`.
#[tauri::command]
#[specta::specta]
pub async fn add_tracker_comment(
    request: AddTaskCommentRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<AddTaskCommentResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    tracker::add_tracker_comment(
        &ctx,
        &services.config_paths,
        Arc::clone(&services.secret_store),
        &request,
    )
    .await
}

/// Resolves a provider-suggested branch name for a task via optional `getBranchNameForTask`.
#[tauri::command]
#[specta::specta]
pub async fn get_tracker_branch_name(
    request: GetTaskBranchNameRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TaskBranchNameSuggestion, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    tracker::get_tracker_branch_name(
        &ctx,
        &services.config_paths,
        Arc::clone(&services.secret_store),
        &request,
    )
    .await
}

/// Resolves a provider-suggested commit prefix via optional `getCommitPrefix`.
#[tauri::command]
#[specta::specta]
pub async fn get_tracker_commit_prefix(
    mut request: GetTrackerCommitPrefixRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TrackerCommitPrefixResponse, AppError> {
    if request.task.is_none() {
        request.task =
            services.find_cached_task_for_branch(&request.project_id, &request.branch_name, None);
    }
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    tracker::get_tracker_commit_prefix(
        &ctx,
        &services.config_paths,
        Arc::clone(&services.secret_store),
        &request,
    )
    .await
}

/// Lists custom provider actions for a task via optional `getActions`.
#[tauri::command]
#[specta::specta]
pub async fn get_tracker_actions(
    request: GetTaskActionsRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<TaskActionsResponse, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    tracker::get_tracker_actions(
        &ctx,
        &services.config_paths,
        Arc::clone(&services.secret_store),
        &request,
    )
    .await
}

/// Runs a custom provider action via optional `runAction`.
#[tauri::command]
#[specta::specta]
pub async fn run_tracker_action(
    request: RunTaskActionRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<RunTaskActionResult, AppError> {
    let ctx = services
        .resolve_workflow_context(&request.project_id)
        .await?;
    tracker::run_tracker_action(
        &ctx,
        &services.config_paths,
        Arc::clone(&services.secret_store),
        &request,
    )
    .await
}

// ---------------------------------------------------------------------------
// Built-in MCP Server — Human-in-the-Loop UI Bridge Commands
// ---------------------------------------------------------------------------

/// Lists any pending Human-in-the-Loop MCP UI requests awaiting user review in the GUI.
#[tauri::command]
#[specta::specta]
pub fn list_pending_mcp_ui_requests(
    services: State<'_, Arc<DesktopServices>>,
) -> Result<Vec<McpUiRequestEvent>, AppError> {
    Ok(services.mcp_ui_bridge.list_pending())
}

/// Resolves a pending Human-in-the-Loop MCP UI request with the user's Confirm or Cancel outcome.
#[tauri::command]
#[specta::specta]
pub fn resolve_mcp_ui_request(
    request: ResolveMcpUiRequest,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<ResolveMcpUiResult, AppError> {
    let trimmed = request.request_id.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_input(
            "mcp.ui.resolve",
            "MCP UI requestId must not be empty.",
        ));
    }
    let resolved = services.mcp_ui_bridge.resolve(trimmed, request.outcome);
    Ok(ResolveMcpUiResult {
        request_id: trimmed.to_string(),
        resolved,
    })
}

// ---------------------------------------------------------------------------
// Desktop Shell — Autostart, System Tray Exit Guard & GitHub Releases Updater
// ---------------------------------------------------------------------------

/// Queries the real OS autostart registration state via `tauri-plugin-autostart`.
#[tauri::command]
#[specta::specta]
pub fn get_autostart_enabled(app: AppHandle) -> Result<AutostartStatus, AppError> {
    let enabled = shell::query_autostart_enabled(&app)?;
    Ok(AutostartStatus {
        enabled,
        supported: true,
    })
}

/// Enables or disables OS autostart via `tauri-plugin-autostart` and keeps `settings.json`
/// synchronized with the resulting OS state.
#[tauri::command]
#[specta::specta]
pub fn set_autostart_enabled(
    enabled: bool,
    app: AppHandle,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<AutostartStatus, AppError> {
    let confirmed = shell::apply_autostart_enabled(&app, enabled)?;
    if let Ok(mut settings) = load_app_settings(services.config_paths.app_dir()) {
        settings.tray.autostart = confirmed;
        persist_app_settings(services.config_paths.app_dir(), &settings)?;
        services.update_tray_settings(settings.tray);
    } else {
        let mut tray = services.tray_settings_snapshot();
        tray.autostart = confirmed;
        services.update_tray_settings(tray);
    }
    Ok(AutostartStatus {
        enabled: confirmed,
        supported: true,
    })
}

/// Inspects whether GitQuay can exit immediately or has active exclusive project mutations / clones.
#[tauri::command]
#[specta::specta]
pub async fn get_exit_guard_status(
    services: State<'_, Arc<DesktopServices>>,
) -> Result<ExitGuardStatus, AppError> {
    Ok(services.check_exit_guard().await)
}

/// Requests application exit, honoring the Exit Guard unless `force` is explicitly `true`.
#[tauri::command]
#[specta::specta]
pub async fn request_app_exit(
    force: bool,
    app: AppHandle,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<RequestExitResult, AppError> {
    let status = services.check_exit_guard().await;
    if !force && !status.can_exit_immediately {
        return Ok(RequestExitResult {
            exiting: false,
            status,
        });
    }
    services.exit_guard.allow_force_exit();
    app.exit(0);
    Ok(RequestExitResult {
        exiting: true,
        status,
    })
}

/// Checks GitHub Releases for a cryptographically signed (Ed25519) update on the requested
/// channel (or the currently persisted `AppSettings::update_channel` when `channel` is `None`).
#[tauri::command]
#[specta::specta]
pub async fn check_for_updates(
    channel: Option<UpdateChannel>,
    app: AppHandle,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<UpdateCheckResult, AppError> {
    let resolved_channel = match channel {
        Some(ch) => ch,
        None => load_app_settings(services.config_paths.app_dir())
            .map(|s| s.update_channel)
            .unwrap_or_default(),
    };
    shell::check_for_updates(&app, resolved_channel, &services.updater_service).await
}

/// Downloads, cryptographically verifies (Ed25519), and installs an update from GitHub Releases
/// for the requested channel, emitting live `UpdateProgressEvent` updates, serializing installs,
/// freezing new mutation admission, and refusing to interrupt active exclusive mutations.
#[tauri::command]
#[specta::specta]
pub async fn install_update(
    channel: Option<UpdateChannel>,
    app: AppHandle,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<UpdateInstallResult, AppError> {
    let resolved_channel = match channel {
        Some(ch) => ch,
        None => load_app_settings(services.config_paths.app_dir())
            .map(|s| s.update_channel)
            .unwrap_or_default(),
    };
    let emit_handle = app.clone();
    let sink: UpdateProgressSink = Arc::new(move |event: UpdateProgressEvent| {
        let _ = event.emit(&emit_handle);
    });
    shell::install_update(&app, resolved_channel, services.as_ref(), Some(sink)).await
}

/// Gracefully shuts down desktop services and restarts GitQuay after installing an update,
/// serialized with update installation and freezing new mutation/clone admission before rechecking
/// the Exit Guard so no active mutation can be interrupted.
#[tauri::command]
#[specta::specta]
pub async fn restart_after_update(
    app: AppHandle,
    services: State<'_, Arc<DesktopServices>>,
) -> Result<(), AppError> {
    let _install_guard = services.updater_service.try_lock_install()?;
    let _admission_freeze = services.pause_mutation_and_clone_admission();
    let status = services.check_exit_guard().await;
    shell::ensure_exit_guard_idle(
        "updater.restart.busy",
        &status,
        "Wait for active Git or clone operations to finish before restarting GitQuay.",
    )?;
    services.exit_guard.allow_force_exit();
    services.shutdown().await;
    app.restart();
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
