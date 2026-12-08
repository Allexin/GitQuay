//! Core Git workflow services wired into [`crate::project::ProjectManager`] and
//! [`crate::adapter::AdapterRegistry`].
//!
//! Each workflow enforces dual-lane isolation (`docs/SPECIFICATION.md` §3.2):
//! - Exclusive Mutation Lane for commit, push, revert, branch creation/deletion, switch, and integrate.
//! - Cancellable Background Read-Only Lane for status/branch listing, naming preview, pre-flight,
//!   diff previews, and diff launches.

pub mod branch_naming;
pub mod branches;
pub mod commit_revert;
pub mod transactions;

#[cfg(test)]
mod branch_tests;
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
pub use commit_revert::{
    add_local_ignore, apply_commit_prefix, categorize_change_path, commit_and_push, commit_only,
    derive_commit_prefix, derive_task_key_from_branch, format_default_commit_prefix, get_file_diff,
    is_entry_locally_ignored, is_path_locally_ignored, launch_file_diff, list_local_changes,
    list_local_ignore, push_unpushed, remove_local_ignore, revert_local_changes,
    suggest_commit_prefix, validate_repo_relative_path, ChangeCategory, CommitAndPushRequest,
    CommitAndPushResult, CommitPrefixSuggestion, CommitRequest, CommitResult, FileDiffRequest,
    FileDiffResponse, FileDiffScope, LaunchDiffMethod, LaunchFileDiffRequest, LaunchFileDiffResult,
    LocalChangeItem, LocalChangesResponse, LocalIgnoreUpdateRequest, PushUnpushedRequest,
    PushUnpushedResult, RevertLocalChangesRequest, RevertLocalChangesResult, WorkflowContext,
};
pub use transactions::{
    apply_transaction, cancel_transaction_workflow, continue_transaction, get_transaction_state,
    resolve_transaction_conflict, resume_transaction_workflow, ApplyTransactionRequest,
    CancelTransactionRequest, ContinueTransactionRequest, ResolveTransactionConflictRequest,
    TransactionStatusResponse,
};
