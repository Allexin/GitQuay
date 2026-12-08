//! Core Git workflow services wired into [`crate::project::ProjectManager`] and
//! [`crate::adapter::AdapterRegistry`].
//!
//! Each workflow enforces dual-lane isolation (`docs/SPECIFICATION.md` §3.2):
//! - Exclusive Mutation Lane for commit, push, and revert mutations.
//! - Cancellable Background Read-Only Lane for status listing, diff previews, and diff launches.

pub mod commit_revert;

#[cfg(test)]
mod tests;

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
