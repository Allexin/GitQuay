//! `tauri-specta` IPC builder and TypeScript bindings export utilities.

use std::path::Path;

use specta_typescript::{BigIntExportBehavior, Typescript};
use tauri_specta::{collect_commands, collect_events, Builder};

use crate::commands;
use crate::mcp::{McpUiCancelledEvent, McpUiRequestEvent};
use crate::shell::{ExitGuardTriggeredEvent, UpdateProgressEvent};
use crate::workflows::{CloneProgressEvent, OperationProgressEvent, ProjectUpdateEvent};

/// Builds the configured `tauri-specta` builder with all registered IPC commands and events.
pub fn build_specta_builder() -> Builder<tauri::Wry> {
    Builder::<tauri::Wry>::new()
        .commands(collect_commands![
            commands::get_app_info,
            commands::get_app_settings,
            commands::save_app_settings,
            commands::list_projects,
            commands::pick_directory,
            commands::add_existing_project,
            commands::remove_project,
            commands::get_project_dashboard,
            commands::get_project_preferences,
            commands::save_project_preferences,
            commands::update_repo_identity,
            commands::update_repo_remote_url,
            commands::execute_adapter_action,
            commands::pull_from_server,
            commands::trust_repository,
            commands::mark_transaction_manually_resolved,
            commands::abort_external_git_state,
            commands::focus_editor_window,
            commands::cancel_operation,
            commands::list_local_changes,
            commands::get_file_diff,
            commands::launch_file_diff,
            commands::reveal_in_explorer,
            commands::list_custom_scripts,
            commands::run_custom_script,
            commands::list_world_partition_assets,
            commands::get_world_partition_labels,
            commands::list_local_ignore,
            commands::add_local_ignore,
            commands::remove_local_ignore,
            commands::suggest_commit_prefix,
            commands::commit_only,
            commands::commit_and_push,
            commands::push_unpushed,
            commands::revert_local_changes,
            commands::get_branch_naming_rules,
            commands::preview_branch_name,
            commands::list_branch_tree,
            commands::toggle_favorite_branch,
            commands::create_branch,
            commands::delete_local_branch,
            commands::preflight_switch_branch,
            commands::switch_branch,
            commands::diff_with_branch,
            commands::get_branch_file_diff,
            commands::launch_branch_file_diff,
            commands::preflight_integrate_branch,
            commands::integrate_branch_into_current,
            commands::integrate_current_into_branch,
            commands::get_transaction_state,
            commands::resolve_transaction_conflict,
            commands::launch_transaction_merge_tool,
            commands::get_transaction_file_diff,
            commands::launch_transaction_file_diff,
            commands::continue_transaction,
            commands::apply_transaction,
            commands::cancel_transaction,
            commands::resume_transaction,
            commands::list_commit_history,
            commands::get_commit_details,
            commands::get_code_review_diff,
            commands::get_code_review_file_diff,
            commands::launch_code_review_file_diff,
            commands::reset_to_commit,
            commands::parse_clone_url,
            commands::list_ssh_keys,
            commands::generate_ssh_key,
            commands::setup_ssh_config_host,
            commands::list_remote_branches,
            commands::detect_clone_project_roots,
            commands::clone_repository,
            commands::cancel_clone,
            commands::list_lfs_locks,
            commands::lock_lfs_files,
            commands::unlock_lfs_files,
            commands::get_task_tracker_settings,
            commands::save_task_tracker_settings,
            commands::approve_task_tracker_trust,
            commands::fetch_tracker_tasks,
            commands::get_tracker_task_url,
            commands::get_tracker_task_details,
            commands::get_tracker_transitions,
            commands::transition_tracker_task,
            commands::add_tracker_comment,
            commands::get_tracker_branch_name,
            commands::get_tracker_commit_prefix,
            commands::get_tracker_actions,
            commands::run_tracker_action,
            commands::list_pending_mcp_ui_requests,
            commands::resolve_mcp_ui_request,
            commands::get_autostart_enabled,
            commands::set_autostart_enabled,
            commands::get_exit_guard_status,
            commands::request_app_exit,
            commands::check_for_updates,
            commands::install_update,
            commands::restart_after_update,
        ])
        .events(collect_events![
            CloneProgressEvent,
            OperationProgressEvent,
            ProjectUpdateEvent,
            McpUiRequestEvent,
            McpUiCancelledEvent,
            ExitGuardTriggeredEvent,
            UpdateProgressEvent
        ])
}

/// Exports TypeScript bindings for all registered commands to `output_path`,
/// stripping trailing horizontal whitespace per line so `git diff --check` stays clean.
pub fn export_typescript_bindings(output_path: impl AsRef<Path>) -> Result<(), String> {
    let output_path = output_path.as_ref();
    build_specta_builder()
        .export(
            Typescript::default()
                .bigint(BigIntExportBehavior::Number)
                .header("// @ts-nocheck\n"),
            output_path,
        )
        .map_err(|err| format!("Failed to export TypeScript bindings: {err}"))?;

    let raw = std::fs::read_to_string(output_path)
        .map_err(|err| format!("Failed to read exported TypeScript bindings: {err}"))?;
    let mut normalized = raw
        .replace("\r\n", "\n")
        .lines()
        .map(|line| line.trim_end_matches([' ', '\t']))
        .collect::<Vec<_>>()
        .join("\n");
    normalized.push('\n');

    std::fs::write(output_path, normalized)
        .map_err(|err| format!("Failed to normalize exported TypeScript bindings: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn exports_typescript_bindings_with_registered_commands() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let output = dir.path().join("bindings.ts");

        export_typescript_bindings(&output).expect("bindings export should succeed");

        let generated = std::fs::read_to_string(&output).expect("bindings file should be readable");
        for expected in [
            "getAppInfo",
            "getAppSettings",
            "saveAppSettings",
            "listProjects",
            "pickDirectory",
            "addExistingProject",
            "removeProject",
            "getProjectDashboard",
            "updateRepoIdentity",
            "updateRepoRemoteUrl",
            "executeAdapterAction",
            "pullFromServer",
            "trustRepository",
            "markTransactionManuallyResolved",
            "abortExternalGitState",
            "focusEditorWindow",
            "cancelOperation",
            "operationProgressEvent",
            "projectUpdateEvent",
            "AppSettings",
            "ProjectsRegistry",
            "ProjectDashboardResponse",
            "OperationProgressEvent",
            "ProjectUpdateEvent",
            "CancelOperationResult",
            "listLocalChanges",
            "getFileDiff",
            "launchFileDiff",
            "revealInExplorer",
            "listCustomScripts",
            "runCustomScript",
            "CustomScriptsResponse",
            "RunCustomScriptRequest",
            "RunCustomScriptResult",
            "ScriptDescriptor",
            "listWorldPartitionAssets",
            "getWorldPartitionLabels",
            "listLocalIgnore",
            "addLocalIgnore",
            "removeLocalIgnore",
            "suggestCommitPrefix",
            "commitOnly",
            "commitAndPush",
            "pushUnpushed",
            "revertLocalChanges",
            "getBranchNamingRules",
            "previewBranchName",
            "listBranchTree",
            "toggleFavoriteBranch",
            "createBranch",
            "deleteLocalBranch",
            "preflightSwitchBranch",
            "switchBranch",
            "diffWithBranch",
            "getBranchFileDiff",
            "launchBranchFileDiff",
            "preflightIntegrateBranch",
            "integrateBranchIntoCurrent",
            "integrateCurrentIntoBranch",
            "getTransactionState",
            "resolveTransactionConflict",
            "launchTransactionMergeTool",
            "getTransactionFileDiff",
            "launchTransactionFileDiff",
            "continueTransaction",
            "applyTransaction",
            "cancelTransaction",
            "resumeTransaction",
            "listCommitHistory",
            "getCommitDetails",
            "getCodeReviewDiff",
            "getCodeReviewFileDiff",
            "launchCodeReviewFileDiff",
            "resetToCommit",
            "parseCloneUrl",
            "listSshKeys",
            "generateSshKey",
            "setupSshConfigHost",
            "listRemoteBranches",
            "detectCloneProjectRoots",
            "cloneRepository",
            "cancelClone",
            "listLfsLocks",
            "lockLfsFiles",
            "unlockLfsFiles",
            "getTaskTrackerSettings",
            "saveTaskTrackerSettings",
            "approveTaskTrackerTrust",
            "fetchTrackerTasks",
            "getTrackerTaskUrl",
            "getTrackerTaskDetails",
            "getTrackerTransitions",
            "transitionTrackerTask",
            "addTrackerComment",
            "getTrackerBranchName",
            "getTrackerCommitPrefix",
            "getTrackerActions",
            "runTrackerAction",
            "listPendingMcpUiRequests",
            "resolveMcpUiRequest",
            "getAutostartEnabled",
            "setAutostartEnabled",
            "getExitGuardStatus",
            "requestAppExit",
            "checkForUpdates",
            "installUpdate",
            "restartAfterUpdate",
            "exitGuardTriggeredEvent",
            "updateProgressEvent",
            "AutostartStatus",
            "ExitGuardStatus",
            "ActiveMutationSummary",
            "ExitGuardTriggeredEvent",
            "RequestExitResult",
            "UpdateCheckResult",
            "UpdateInstallResult",
            "UpdateProgressEvent",
            "UpdateProgressStage",
            "mcpUiRequestEvent",
            "mcpUiCancelledEvent",
            "McpSettings",
            "McpTaskActionPolicy",
            "McpUiRequestEvent",
            "McpUiCancelledEvent",
            "McpUiRequestPayload",
            "ResolveMcpUiRequest",
            "ResolveMcpUiResult",
            "McpUiOutcome",
            "cloneProgressEvent",
            "AppInfo",
            "AppError",
            "LocalChangesResponse",
            "CommitResult",
            "PushUnpushedResult",
            "RevertLocalChangesResult",
            "BranchNamingRulesResponse",
            "BranchNamePreview",
            "BranchTreeResponse",
            "CreateBranchResult",
            "DeleteLocalBranchResult",
            "SwitchBranchPreflightResult",
            "SwitchBranchResult",
            "BranchDiffResponse",
            "IntegrateBranchIntoCurrentResult",
            "IntegrateCurrentIntoBranchResult",
            "OlderFileWarning",
            "TransactionStatusResponse",
            "TransactionReviewItem",
            "TransactionChangeCategory",
            "LaunchMergeToolResponse",
            "WorldPartitionAssetsResponse",
            "WorldPartitionLabelsResponse",
            "ResolveTransactionConflictRequest",
            "ContinueTransactionRequest",
            "ApplyTransactionRequest",
            "CancelTransactionRequest",
            "CommitHistoryResponse",
            "CommitDetailsResponse",
            "CodeReviewDiffResponse",
            "CodeReviewFileDiffResponse",
            "ResetToCommitResult",
            "ParsedGitUrl",
            "SshKeyDiscoveryResponse",
            "GenerateSshKeyResult",
            "SetupSshConfigResult",
            "ListRemoteBranchesResponse",
            "DetectProjectRootsResponse",
            "CloneProgressEvent",
            "CloneRepositoryResult",
            "CancelCloneResult",
            "LfsLocksResponse",
            "LfsLockFilesResult",
            "LfsUnlockFilesResult",
            "TaskTrackerSettingsResponse",
            "SaveTaskTrackerSettingsRequest",
            "FetchTasksResponse",
            "TaskItem",
            "TaskStatusCategory",
            "TaskTrackerCapabilities",
            "TaskDetailsResponse",
            "TaskDetails",
            "TaskTransitionsResponse",
            "TaskTransition",
            "TransitionFieldDescriptor",
            "TransitionFieldValue",
            "TransitionTaskRequest",
            "TransitionTaskResult",
            "AddTaskCommentRequest",
            "AddTaskCommentResult",
            "TaskBranchNameSuggestion",
            "TrackerCommitPrefixResponse",
            "TaskActionsResponse",
            "RunTaskActionResult",
        ] {
            assert!(
                generated.contains(expected),
                "generated bindings should expose {expected}"
            );
        }
    }

    #[test]
    #[ignore = "Run explicitly to regenerate src/bindings.ts: cargo test export_bindings_to_frontend -- --ignored"]
    fn export_bindings_to_frontend() {
        let bindings_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("src")
            .join("bindings.ts");
        export_typescript_bindings(&bindings_path).expect("bindings export should succeed");
    }

    #[test]
    fn committed_frontend_bindings_are_in_sync() {
        let bindings_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("src")
            .join("bindings.ts");

        let dir = tempfile::tempdir().expect("tempdir should be created");
        let generated_path = dir.path().join("bindings.ts");
        export_typescript_bindings(&generated_path).expect("bindings export should succeed");

        let expected = std::fs::read_to_string(&generated_path)
            .expect("generated bindings should be readable")
            .replace("\r\n", "\n");
        let actual = std::fs::read_to_string(&bindings_path)
            .expect("src/bindings.ts should exist and be readable")
            .replace("\r\n", "\n");

        assert_eq!(
            actual, expected,
            "src/bindings.ts is out of sync with Rust IPC definitions; regenerate it"
        );
    }
}
