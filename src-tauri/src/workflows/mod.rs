//! Core Git workflow services wired into [`crate::project::ProjectManager`] and
//! [`crate::adapter::AdapterRegistry`].
//!
//! Each workflow enforces dual-lane isolation (`docs/SPECIFICATION.md` §3.2):
//! - Exclusive Mutation Lane for commit, push, revert, reset, LFS lock/unlock, branch creation/deletion,
//!   switch, and integrate.
//! - Cancellable Background Read-Only Lane for status/branch listing, history/code review, naming
//!   preview, pre-flight, diff previews, diff launches, and LFS lock listing.

pub mod branch_naming;
pub mod branches;
pub mod clone_wizard;
pub mod commit_revert;
pub mod dashboard;
pub mod history_review;
pub mod lfs_locks;
pub mod scripts;
pub mod task_tracker_settings;
pub mod transactions;

#[cfg(test)]
mod branch_tests;
#[cfg(test)]
mod history_clone_lfs_tests;
#[cfg(test)]
mod tests;

pub use branch_naming::{
    evaluate_branch_name, is_branch_naming_configured, list_available_templates,
    sanitize_ref_token, select_template, split_identifier_words, to_kebab_case, to_pascal_case,
    to_snake_case, utc_yyyymmdd_now, validate_git_branch_name, BranchNameEvaluation,
    BranchNamingInput, BranchNamingTemplateEntry,
};
pub use branches::{
    create_branch, delete_local_branch, detect_older_file_warnings, diff_with_branch,
    get_branch_file_diff, get_branch_naming_rules, integrate_branch_into_current,
    integrate_current_into_branch, launch_branch_file_diff, list_branch_tree,
    preflight_integrate_branch, preflight_switch_branch, preview_branch_name, switch_branch,
    toggle_favorite_branch, BranchDiffFileItem, BranchDiffRequest, BranchDiffResponse,
    BranchFileDiffRequest, BranchFileDiffResponse, BranchItem, BranchKind, BranchNamePreview,
    BranchNamingRulesResponse, BranchTreeResponse, CreateBranchRequest, CreateBranchResult,
    DeleteLocalBranchRequest, DeleteLocalBranchResult, IntegrateBranchIntoCurrentRequest,
    IntegrateBranchIntoCurrentResult, IntegrateCurrentIntoBranchRequest,
    IntegrateCurrentIntoBranchResult, IntegratePreflightRequest, IntegratePreflightResult,
    LaunchBranchFileDiffRequest, OlderFileWarning, PreviewBranchNameRequest,
    SwitchBranchPreflightRequest, SwitchBranchPreflightResult, SwitchBranchRequest,
    SwitchBranchResult, ToggleFavoriteBranchRequest, ToggleFavoriteBranchResult,
};
pub use clone_wizard::{
    build_project_root_candidates, cancel_clone, clone_repository, clone_repository_with_post_hook,
    detect_clone_project_roots,
    generate_ssh_key, generate_ssh_key_in_dir, list_remote_branches, list_ssh_keys,
    list_ssh_keys_in_dir, parse_clone_url, resolve_default_ssh_dir, setup_ssh_config_host,
    setup_ssh_config_host_in_dir, CancelCloneResult, CloneAdmissionGuard, CloneManager,
    CloneProgressEvent,
    CloneProgressSink, CloneRegistrationGuard, CloneRepositoryRequest, CloneRepositoryResult,
    CloneStage, CloneUrlProtocol, DetectProjectRootsRequest, DetectProjectRootsResponse,
    GenerateSshKeyRequest, GenerateSshKeyResult, GitHostingProvider, ListRemoteBranchesRequest,
    ListRemoteBranchesResponse, ParsedGitUrl, ProjectRootCandidate, RemoteBranchInfo,
    SetupSshConfigRequest, SetupSshConfigResult, SshConfigUpdateStatus, SshKeyDiscoveryResponse,
    SshKeyInfo,
};
pub use commit_revert::{
    add_local_ignore, apply_commit_prefix, categorize_change_path, commit_and_push,
    commit_and_push_with_prefix_resolver, commit_only, commit_only_with_prefix_resolver,
    derive_commit_prefix, derive_task_key_from_branch, format_default_commit_prefix, get_file_diff,
    get_world_partition_labels, is_entry_locally_ignored, is_path_locally_ignored,
    is_world_partition_external_path, launch_file_diff, list_local_changes, list_local_ignore,
    list_world_partition_assets, push_unpushed, remove_local_ignore,
    reveal_local_change_in_explorer, revert_local_changes,
    suggest_commit_prefix, validate_repo_relative_path, ChangeCategory, CommitAndPushRequest,
    CommitAndPushResult, CommitPrefixSuggestion, CommitRequest, CommitResult, FileDiffRequest,
    FileDiffResponse, FileDiffScope, LaunchDiffMethod, LaunchFileDiffRequest, LaunchFileDiffResult,
    LocalChangeItem, LocalChangesResponse, LocalIgnoreUpdateRequest, PushUnpushedRequest,
    PushUnpushedResult, RevealInExplorerRequest, RevertLocalChangesRequest,
    RevertLocalChangesResult, WorkflowContext, WorldPartitionAssetsResponse,
    WorldPartitionLabelItem, WorldPartitionLabelsRequest, WorldPartitionLabelsResponse,
};
pub use dashboard::{
    add_trusted_directory, execute_adapter_action, get_project_dashboard, load_trusted_directories,
    normalize_safe_directory_path, pull_from_server, update_repo_identity, update_repo_remote_url,
    CancelOperationResult, OperationCancelGuard, OperationCancelRegistry, OperationProgressEvent,
    OperationProgressSink, OperationStatus, ProjectDashboardResponse, ProjectUpdateEvent,
    ProjectUpdateKind, ProjectUpdateSink, PullFromServerRequest, PullFromServerResult,
    RepoIdentityResponse, RepoRemoteUrlResponse, UpdateRepoIdentityRequest,
    UpdateRepoRemoteUrlRequest, TRUSTED_REPOS_FILENAME,
};
pub use history_review::{
    get_code_review_diff, get_code_review_file_diff, get_commit_details,
    launch_code_review_file_diff, list_commit_history, reset_to_commit, CodeReviewDiffResponse,
    CodeReviewFileDiffRequest, CodeReviewFileDiffResponse, CodeReviewRangeRequest,
    CommitDetailsRequest, CommitDetailsResponse, CommitHistoryRequest, CommitHistoryResponse,
    HistoryDiffFileItem, LaunchCodeReviewFileDiffRequest, ResetToCommitRequest,
    ResetToCommitResult, DEFAULT_HISTORY_LIMIT, MAX_HISTORY_LIMIT,
};
pub use lfs_locks::{
    list_lfs_locks, lock_lfs_files, resolve_effective_lfs_policy, should_auto_unlock_on_commit,
    should_auto_unlock_on_revert, unlock_lfs_files, EffectiveLfsLockPolicy, LfsLockFailure,
    LfsLockFilesRequest, LfsLockFilesResult, LfsLockItem, LfsLocksResponse, LfsUnlockFilesRequest,
    LfsUnlockFilesResult, ListLfsLocksRequest,
};
pub use scripts::{
    list_custom_scripts, reveal_in_explorer_with_scripts_support, run_custom_script,
    CustomScriptsResponse, RunCustomScriptRequest, RunCustomScriptResult,
};
pub use task_tracker_settings::{
    get_task_tracker_settings, get_task_tracker_settings_with_app_dir, save_task_tracker_settings,
    save_task_tracker_settings_with_app_dir, SaveTaskTrackerSettingsRequest,
    TaskTrackerProviderInfo, TaskTrackerSettingField, TaskTrackerSettingsResponse,
};
pub use transactions::{
    abort_external_git_state_workflow, apply_transaction, cancel_transaction_workflow,
    continue_transaction, get_transaction_file_diff, get_transaction_state,
    launch_transaction_file_diff, launch_transaction_merge_tool,
    mark_transaction_manually_resolved_workflow, resolve_transaction_conflict,
    resume_transaction_workflow, ApplyTransactionRequest, CancelTransactionRequest,
    ContinueTransactionRequest, LaunchMergeToolRequest, LaunchMergeToolResponse,
    LaunchTransactionFileDiffRequest, MarkTransactionResolvedRequest,
    ResolveTransactionConflictRequest, TransactionChangeCategory, TransactionFileDiffRequest,
    TransactionReviewItem, TransactionStatusResponse,
};
